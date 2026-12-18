pub mod concurrency;
pub mod download;
pub mod integration;
pub mod logging;
pub mod output;

use serde::{Deserialize, Serialize};

pub use {
    concurrency::ConcurrencyConfig,
    download::DownloadConfig,
    integration::IntegrationConfig,
    logging::LoggingConfig,
    logging::LoggingLevel,
    output::{ColorMode, OutputConfig},
};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub download: DownloadConfig,
    pub concurrency: ConcurrencyConfig,
    pub logging: LoggingConfig,
    pub integration: IntegrationConfig,
    pub output: OutputConfig,
}
