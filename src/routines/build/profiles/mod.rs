use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::routines::build::BuildProfile;

pub use crate::routines::subprocess::run_command_with_line_callback;

pub mod cmake;
pub mod dotnet;
pub mod go;
pub mod rust;
pub mod zig;

pub fn handlers() -> [Box<dyn BuildProfileHandler>; 5] {
    [
        Box::new(rust::RustProfile),
        Box::new(dotnet::DotnetProfile),
        Box::new(go::GoProfile),
        Box::new(zig::ZigProfile),
        Box::new(cmake::CmakeProfile),
    ]
}

pub trait BuildProfileHandler {
    fn profile(&self) -> BuildProfile;
    fn detect(&self, workspace: &Path) -> bool;
    fn run_build(
        &self,
        workspace: &Path,
        package_name: &str,
        line_callback: &mut Option<&mut dyn FnMut(&str)>,
    ) -> Result<Vec<PathBuf>>;
}

pub fn emit_line_callback(line_callback: &mut Option<&mut dyn FnMut(&str)>, line: impl AsRef<str>) {
    if let Some(callback) = line_callback.as_deref_mut() {
        callback(line.as_ref());
    }
}
