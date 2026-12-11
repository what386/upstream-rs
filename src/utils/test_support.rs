use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::utils::static_paths::{
    AppDirs, ConfigPaths, GeneratedPaths, InstallPaths, IntegrationPaths, MetadataPaths,
    StatePaths, UpstreamPaths,
};

pub fn temp_root(prefix: &str, name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    std::env::temp_dir().join(format!("{prefix}-{name}-{nanos}"))
}

pub fn pe_executable_header() -> [u8; 158] {
    let mut header = [0; 158];
    header[..2].copy_from_slice(b"MZ");
    header[60..64].copy_from_slice(&64_u32.to_le_bytes());
    header[64..68].copy_from_slice(b"PE\0\0");
    header[84..86].copy_from_slice(&70_u16.to_le_bytes());
    header[86..88].copy_from_slice(&2_u16.to_le_bytes());
    header[88..90].copy_from_slice(&0x20b_u16.to_le_bytes());
    header[156..158].copy_from_slice(&3_u16.to_le_bytes());
    header
}

pub fn upstream_paths(root: &Path) -> UpstreamPaths {
    let dirs = AppDirs {
        user_dir: root.to_path_buf(),
        config_dir: root.join("config"),
        data_dir: root.join("data"),
        generated_dir: root.join("data/generated"),
        state_dir: root.join("data/state"),
        packages_dir: root.join("data/packages"),
        cache_dir: root.join("data/cache"),
        metadata_dir: root.join("data/metadata"),
    };

    UpstreamPaths {
        config: ConfigPaths {
            config_file: dirs.config_dir.join("config.toml"),
        },
        metadata: MetadataPaths {
            auth_file: dirs.metadata_dir.join("auth.toml"),
            packages_file: dirs.metadata_dir.join("packages.json"),
            packages_database_file: dirs.metadata_dir.join("packages.db"),
            trust_file: dirs.metadata_dir.join("trust.json"),
        },
        generated: GeneratedPaths {
            paths_file: dirs.generated_dir.join("paths.sh"),
            paths_nu_file: dirs.generated_dir.join("paths.nu"),
        },
        install: InstallPaths {
            appimages_dir: dirs.packages_dir.join("appimages"),
            binaries_dir: dirs.packages_dir.join("binaries"),
            archives_dir: dirs.packages_dir.join("archives"),
            tmp_dir: dirs.data_dir.join("tmp"),
        },
        state: StatePaths::new(&dirs),
        integration: IntegrationPaths::from_xdg_dirs(
            &dirs.user_dir.join(".local/share"),
            &dirs.user_dir.join(".config"),
        ),
        dirs,
    }
}
