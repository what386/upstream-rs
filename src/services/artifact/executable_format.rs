use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutableFormat {
    Elf,
    Pe { subsystem: u16 },
    MachO,
    Script,
}

/// Identify a command by inspecting a bounded header without running the file.
pub(crate) fn detect(path: &Path) -> io::Result<Option<ExecutableFormat>> {
    let mut file = File::open(path)?;
    let mut header = Vec::with_capacity(256);
    file.by_ref().take(256).read_to_end(&mut header)?;

    let format = if header.starts_with(b"\x7fELF") {
        elf_executable(&header).then_some(ExecutableFormat::Elf)
    } else if header.starts_with(b"MZ") {
        pe_executable(&mut file, &header)?
    } else if header.starts_with(b"\xca\xfe\xba\xbe") || header.starts_with(b"\xca\xfe\xba\xbf") {
        universal_executable(&mut file, &header)?.then_some(ExecutableFormat::MachO)
    } else if mach_o_executable(&header) {
        Some(ExecutableFormat::MachO)
    } else {
        has_shebang(&header).then_some(ExecutableFormat::Script)
    };

    Ok(format)
}

fn has_shebang(header: &[u8]) -> bool {
    let Some(line) = header.strip_prefix(b"#!") else {
        return false;
    };

    let line = line
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default()
        .trim_ascii_start();

    let interpreter = line
        .split(u8::is_ascii_whitespace)
        .next()
        .unwrap_or_default();

    interpreter.len() > 1 && interpreter.starts_with(b"/") && !line.contains(&0)
}

fn elf_executable(header: &[u8]) -> bool {
    let Some(class) = header.get(4) else {
        return false;
    };

    let entry = match class {
        1 if header.len() >= 52 => &header[24..28],
        2 if header.len() >= 64 => &header[24..32],
        _ => return false,
    };

    if header[6] != 1 {
        return false;
    }

    let kind = match header[5] {
        1 => u16::from_le_bytes([header[16], header[17]]),
        2 => u16::from_be_bytes([header[16], header[17]]),
        _ => return false,
    };

    // ET_EXEC, or ET_DYN with an entry point for position-independent executables.
    kind == 2 || (kind == 3 && entry.iter().any(|byte| *byte != 0))
}

fn pe_executable(file: &mut File, dos: &[u8]) -> io::Result<Option<ExecutableFormat>> {
    let Some(offset) = dos.get(60..64) else {
        return Ok(None);
    };

    let offset = u64::from(u32::from_le_bytes(offset.try_into().unwrap()));
    if offset < 64 {
        return Ok(None);
    }

    let Some(pe) = read_header_at::<94>(file, offset)? else {
        return Ok(None);
    };

    let optional_size = u64::from(u16::from_le_bytes([pe[20], pe[21]]));
    let flags = u16::from_le_bytes([pe[22], pe[23]]);
    let magic = u16::from_le_bytes([pe[24], pe[25]]);
    if &pe[..4] != b"PE\0\0"
        || flags & 0x0002 == 0 // IMAGE_FILE_EXECUTABLE_IMAGE
        || flags & 0x2000 != 0 // IMAGE_FILE_DLL
        || !matches!(magic, 0x10b | 0x20b)
        || optional_size < 70
        || offset + 24 + optional_size > file.metadata()?.len()
    {
        return Ok(None);
    }

    Ok(Some(ExecutableFormat::Pe {
        subsystem: u16::from_le_bytes([pe[92], pe[93]]),
    }))
}

fn mach_o_executable(header: &[u8]) -> bool {
    if header.len() < 28 {
        return false;
    }

    let file_type = header[12..16].try_into().unwrap();
    let kind = match &header[..4] {
        [0xce, 0xfa, 0xed, 0xfe] => u32::from_le_bytes(file_type),
        [0xfe, 0xed, 0xfa, 0xce] => u32::from_be_bytes(file_type),
        [0xcf, 0xfa, 0xed, 0xfe] if header.len() >= 32 => u32::from_le_bytes(file_type),
        [0xfe, 0xed, 0xfa, 0xcf] if header.len() >= 32 => u32::from_be_bytes(file_type),
        _ => return false,
    };

    kind == 2 // MH_EXECUTE
}

fn universal_executable(file: &mut File, header: &[u8]) -> io::Result<bool> {
    let (entry_size, offset, size) = if header[3] == 0xbf && header.len() >= 40 {
        (
            32,
            u64::from_be_bytes(header[16..24].try_into().unwrap()),
            u64::from_be_bytes(header[24..32].try_into().unwrap()),
        )
    } else if header[3] == 0xbe && header.len() >= 28 {
        (
            20,
            u64::from(u32::from_be_bytes(header[16..20].try_into().unwrap())),
            u64::from(u32::from_be_bytes(header[20..24].try_into().unwrap())),
        )
    } else {
        return Ok(false);
    };

    let count = u64::from(u32::from_be_bytes(header[4..8].try_into().unwrap()));
    // Verify a real Mach-O slice so other formats with CAFEBABE magic fail.
    if count == 0 || offset < 8 + count * entry_size || size < 32 {
        return Ok(false);
    }

    let file_len = file.metadata()?.len();
    if offset.checked_add(size).is_none_or(|end| end > file_len) {
        return Ok(false);
    }

    Ok(read_header_at::<32>(file, offset)?.is_some_and(|slice| mach_o_executable(&slice)))
}

fn read_header_at<const N: usize>(file: &mut File, offset: u64) -> io::Result<Option<[u8; N]>> {
    let mut header = [0; N];
    file.seek(SeekFrom::Start(offset))?;
    match file.read_exact(&mut header) {
        Ok(()) => Ok(Some(header)),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_support::pe_executable_header;
    use std::fs;

    #[test]
    fn recognizes_the_running_test_executable() {
        let path = std::env::current_exe().unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(detect(&path).unwrap(), Some(ExecutableFormat::Elf));

        #[cfg(target_os = "macos")]
        assert_eq!(detect(&path).unwrap(), Some(ExecutableFormat::MachO));

        #[cfg(windows)]
        assert!(matches!(
            detect(&path),
            Ok(Some(ExecutableFormat::Pe { .. }))
        ));
    }

    #[test]
    fn recognizes_scripts_and_rejects_unrecognized_payloads() {
        let root = tempfile::tempdir().unwrap();
        for (index, (bytes, expected)) in [
            (
                &b"#!\t/usr/bin/env python3\n"[..],
                Some(ExecutableFormat::Script),
            ),
            (&b"#!/\n"[..], None),
            (&b"<html>Not found</html>"[..], None),
            (&b"{\"error\": \"Not found\"}"[..], None),
            (&b"MZ"[..], None),
            (&b"\x7fELF"[..], None),
        ]
        .into_iter()
        .enumerate()
        {
            let file = root.path().join(format!("{index}.exe"));
            fs::write(&file, bytes).unwrap();
            assert_eq!(detect(&file).unwrap(), expected, "{bytes:?}");
        }
    }

    #[test]
    fn pe_executable_requires_an_executable_image_and_rejects_dlls() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("command.exe");
        let mut header = pe_executable_header();
        fs::write(&path, header).unwrap();
        assert_eq!(
            detect(&path).unwrap(),
            Some(ExecutableFormat::Pe { subsystem: 3 })
        );

        header[87] = 0x20;
        fs::write(&path, header).unwrap();
        assert_eq!(detect(&path).unwrap(), None);
    }

    #[test]
    fn universal_mach_o_requires_an_executable_slice_within_the_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("command");
        let mut bytes = [0_u8; 96];
        bytes[..4].copy_from_slice(b"\xca\xfe\xba\xbe");
        bytes[4..8].copy_from_slice(&1_u32.to_be_bytes());
        bytes[16..20].copy_from_slice(&64_u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&32_u32.to_be_bytes());
        bytes[64..68].copy_from_slice(b"\xcf\xfa\xed\xfe");
        bytes[76..80].copy_from_slice(&2_u32.to_le_bytes());
        fs::write(&path, bytes).unwrap();
        assert_eq!(detect(&path).unwrap(), Some(ExecutableFormat::MachO));

        fs::write(&path, &bytes[..80]).unwrap();
        assert_eq!(detect(&path).unwrap(), None);
        bytes[76] = 6; // MH_DYLIB
        fs::write(&path, bytes).unwrap();
        assert_eq!(detect(&path).unwrap(), None);
    }
}
