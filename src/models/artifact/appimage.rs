use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use backhand::{FilesystemReader, InnerNode, Node, SquashfsFileReader};

use crate::application::cancellation;

pub(crate) type AppImageNode = Node<SquashfsFileReader>;

pub(crate) struct AppImage {
    filesystem: FilesystemReader<'static>,
}

impl AppImage {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut input = BufReader::new(File::open(path)?);
        let offset = squashfs_offset(&mut input)?;
        let filesystem = FilesystemReader::from_reader_with_offset(input, offset)
            .context("Could not read the embedded SquashFS filesystem")?;

        Ok(Self { filesystem })
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &AppImageNode> {
        self.filesystem.files()
    }

    pub(crate) fn read_file<'a>(&'a self, file: &'a SquashfsFileReader) -> Result<impl Read + 'a> {
        Ok(self.filesystem.file(file).reader_checked()?)
    }

    pub(crate) fn index(&self) -> AppImageIndex<'_> {
        AppImageIndex(
            self.files()
                .map(|node| (node.fullpath.as_path(), node))
                .collect(),
        )
    }
}

pub(crate) struct AppImageIndex<'a>(HashMap<&'a Path, &'a AppImageNode>);

impl<'a> AppImageIndex<'a> {
    pub(crate) fn resolve_file(&self, path: &Path) -> Option<&'a AppImageNode> {
        let mut path = path.to_path_buf();
        // Resolve links within the image, including intermediate directory links.
        'links: for _ in 0..32 {
            let mut resolved = PathBuf::from("/");
            let mut components = path.components();
            while let Some(component) = components.next() {
                match component {
                    Component::RootDir | Component::CurDir => {}
                    Component::Normal(part) => {
                        resolved.push(part);
                        if let Some(node) = self.0.get(resolved.as_path())
                            && let InnerNode::Symlink(link) = &node.inner
                        {
                            if link.link.is_absolute() {
                                return None;
                            }

                            resolved.pop();
                            path = resolved.join(&link.link).join(components.as_path());
                            continue 'links;
                        }
                    }
                    Component::ParentDir if resolved != Path::new("/") => {
                        resolved.pop();
                    }
                    _ => return None,
                }
            }

            return self
                .0
                .get(resolved.as_path())
                .copied()
                .filter(|node| matches!(node.inner, InnerNode::File(_)));
        }

        None
    }
}

fn squashfs_offset(input: &mut (impl Read + Seek)) -> Result<u64> {
    let file_size = input.seek(SeekFrom::End(0))?;
    input.rewind()?;

    let mut header = [0_u8; 64];
    input
        .read_exact(&mut header[..16])
        .context("Truncated ELF header")?;
    ensure!(
        &header[..4] == b"\x7fELF",
        "AppImage does not start with an ELF header"
    );

    if &header[8..11] == b"AI\x01" {
        bail!("Type 1 AppImages use ISO 9660 and cannot be extracted by the SquashFS reader");
    }

    ensure!(
        &header[8..11] == b"AI\x02",
        "Missing Type 2 AppImage signature"
    );

    let big_endian = match header[5] {
        1 => false,
        2 => true,
        _ => bail!("Invalid AppImage ELF byte order"),
    };

    let (header_size, section_table, entry_size, count, section_size, file_offset, file_length) =
        match header[4] {
            1 => (52, 32..36, 46..48, 48..50, 40, 16..20, 20..24),
            2 => (64, 40..48, 58..60, 60..62, 64, 24..32, 32..40),
            _ => bail!("Invalid AppImage ELF class"),
        };

    input.read_exact(&mut header[16..header_size])?;
    let read_int = |bytes: &[u8]| {
        if big_endian {
            bytes
                .iter()
                .fold(0_u64, |value, &byte| value << 8 | u64::from(byte))
        } else {
            bytes
                .iter()
                .rev()
                .fold(0_u64, |value, &byte| value << 8 | u64::from(byte))
        }
    };

    let table_start = read_int(&header[section_table]);
    let entry_size = read_int(&header[entry_size]);
    ensure!(
        table_start >= header_size as u64 && entry_size == section_size,
        "Invalid ELF section table"
    );

    let mut count = read_int(&header[count]);
    let mut section = [0_u8; 64];
    if count == 0 {
        // ELF extended numbering stores the section count in section zero.
        input.seek(SeekFrom::Start(table_start))?;
        input.read_exact(&mut section[..entry_size as usize])?;
        count = read_int(&section[file_length.clone()]);
    }

    // The Type 2 runtime appends SquashFS after the section table and file-backed sections.
    let mut end = entry_size
        .checked_mul(count)
        .and_then(|size| table_start.checked_add(size))
        .filter(|&end| count > 0 && end < file_size)
        .context("ELF section table lies outside the AppImage")?;

    input.seek(SeekFrom::Start(table_start))?;
    for _ in 0..count {
        cancellation::check()?;
        input.read_exact(&mut section[..entry_size as usize])?;
        // SHT_NULL and SHT_NOBITS do not occupy bytes in the ELF file.
        if matches!(read_int(&section[4..8]), 0 | 8) {
            continue;
        }

        let section_end = read_int(&section[file_offset.clone()])
            .checked_add(read_int(&section[file_length.clone()]))
            .filter(|&end| end < file_size)
            .context("ELF section lies outside the AppImage")?;

        end = end.max(section_end);
    }

    input.seek(SeekFrom::Start(end))?;
    let mut magic = [0_u8; 4];
    input
        .read_exact(&mut magic)
        .context("Truncated AppImage payload")?;
    ensure!(
        &magic == b"hsqs",
        "AppImage has no SquashFS payload at the end of its ELF runtime"
    );

    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::squashfs_offset;

    #[test]
    fn elf32_payload_can_follow_a_section_after_the_section_table() {
        let mut image = [0_u8; 180];
        image[..11].copy_from_slice(b"\x7fELF\x01\x02\x01\x00AI\x02");
        image[32..36].copy_from_slice(&52_u32.to_be_bytes());
        image[46..48].copy_from_slice(&40_u16.to_be_bytes());
        image[48..50].copy_from_slice(&2_u16.to_be_bytes());
        image[96..100].copy_from_slice(&1_u32.to_be_bytes());
        image[108..112].copy_from_slice(&132_u32.to_be_bytes());
        image[112..116].copy_from_slice(&44_u32.to_be_bytes());
        image[176..].copy_from_slice(b"hsqs");
        assert_eq!(
            squashfs_offset(&mut std::io::Cursor::new(image)).unwrap(),
            176
        );
    }
}
