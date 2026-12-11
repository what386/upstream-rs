pub mod archive_layout;
pub mod compression_handler;
pub mod dotslash_parser;
pub mod executable_candidates;
pub(crate) mod executable_format;
pub mod permission_handler;
pub mod zsync_handler;

#[cfg(target_os = "linux")]
mod appimage_extractor;

#[cfg(target_os = "linux")]
pub use appimage_extractor::AppImageExtractor;

fn is_appledouble_sidecar(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"._")
}
