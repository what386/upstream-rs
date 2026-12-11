use crate::{
    models::upstream::Package,
    services::{
        artifact::executable_format::{ExecutableFormat, detect},
        integration::desktop_manager::archive_detection,
    },
};
use std::path::Path;

pub(super) fn should_auto_integrate(package: &Package) -> bool {
    // A bundled GUI helper must not turn a console package into a desktop app.
    package
        .primary_executable()
        .is_some_and(|executable| windows_gui_executable(&executable.path))
        || archive_detection::package_has_desktop_data(package)
}

fn windows_gui_executable(path: &Path) -> bool {
    matches!(
        detect(path),
        Ok(Some(ExecutableFormat::Pe { subsystem: 2 }))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        common::enums::{Channel, Filetype, Provider},
        upstream::Package,
    };
    use std::fs;

    fn package(root: &Path) -> Package {
        let mut package = Package::with_defaults(
            "tool".into(),
            "owner/tool".into(),
            Filetype::Archive,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        package.install_path = Some(root.to_path_buf());
        package
    }

    #[test]
    fn pe_detection_handles_gui_console_dll_and_malformed_headers() {
        let root = crate::utils::test_support::temp_root("desktop-detection", "pe");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("tool.exe");
        for magic in [0x10bu16, 0x20bu16] {
            let mut bytes = vec![0u8; 256];
            bytes[..2].copy_from_slice(b"MZ");
            bytes[60..64].copy_from_slice(&128u32.to_le_bytes());
            bytes[128..132].copy_from_slice(b"PE\0\0");
            bytes[148..150].copy_from_slice(&70u16.to_le_bytes());
            bytes[150..152].copy_from_slice(&2u16.to_le_bytes());
            bytes[152..154].copy_from_slice(&magic.to_le_bytes());
            bytes[220..222].copy_from_slice(&2u16.to_le_bytes());
            fs::write(&path, &bytes).unwrap();
            assert!(windows_gui_executable(&path));
            let mut package = package(&path);
            package.filetype = Filetype::Binary;
            package.executables = vec![crate::models::upstream::PackageExecutable {
                name: "tool".into(),
                path: path.clone(),
            }];
            assert!(should_auto_integrate(&package));
            bytes[220] = 3; // console subsystem, even if resources contain an icon
            fs::write(&path, &bytes).unwrap();
            assert!(!windows_gui_executable(&path));
            bytes[220] = 2;
            bytes[151] = 0x20; // DLL
            fs::write(&path, &bytes).unwrap();
            assert!(!windows_gui_executable(&path));
            fs::write(&path, &bytes[..160]).unwrap();
            assert!(!windows_gui_executable(&path));
            bytes[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
            fs::write(&path, &bytes).unwrap();
            assert!(!windows_gui_executable(&path));
        }

        fs::remove_dir_all(root).unwrap();
    }
}
