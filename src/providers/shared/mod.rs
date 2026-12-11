pub mod download_handler;
pub mod forge_client;
pub mod http_status;

pub(crate) const USER_AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));
