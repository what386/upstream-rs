#[cfg(target_os = "linux")]
mod appimage;
pub mod desktop_entry;
pub mod dotslash;

#[cfg(target_os = "linux")]
pub(crate) use appimage::{AppImage, AppImageIndex, AppImageNode};
pub use desktop_entry::DesktopEntry;
