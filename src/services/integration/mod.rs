#[cfg(target_os = "linux")]
mod appimage_resources;
mod completion_manager;
mod desktop_manager;
mod icon_manager;
mod launcher_manager;
mod shell_manager;
mod symlink_manager;
mod unit_manager;

#[cfg(target_os = "linux")]
pub(crate) use appimage_resources::AppImageResources;
pub use completion_manager::CompletionPaths;
pub use completion_manager::{CompletionManager, CompletionShell, CompletionSnapshot};
pub use desktop_manager::{DesktopManager, DesktopSnapshot};
pub use icon_manager::IconManager;
pub use launcher_manager::LauncherManager;
pub use shell_manager::ShellManager;
#[cfg(unix)]
pub use shell_manager::{nushell_paths_file_contains_path, render_nushell_paths_file};
pub use symlink_manager::SymlinkManager;
pub use unit_manager::UnitManager;
