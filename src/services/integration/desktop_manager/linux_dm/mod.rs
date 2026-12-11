mod desktop;
mod detection;

use super::super::{AppImageResources, IconManager};
use crate::{models::common::enums::Filetype, services::artifact::AppImageExtractor};
use crate::{models::upstream::Package, utils::static_paths::UpstreamPaths};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub(super) struct LinuxDesktopHandler {
    extractor: AppImageExtractor,
    pub(super) staged_resources: Option<PathBuf>,
}

impl LinuxDesktopHandler {
    pub(super) fn should_auto_integrate(package: &Package) -> bool {
        detection::should_auto_integrate(package)
    }

    pub(super) fn new(package_id: &str, temp_dir: &Path) -> Result<Self> {
        Ok(Self {
            extractor: AppImageExtractor::new(package_id, temp_dir)
                .context("Failed to initialize AppImage extractor")?,
            staged_resources: None,
        })
    }

    fn appimage_resources<H>(
        &self,
        appimage: &Path,
        executable_name: &str,
        message_callback: &mut Option<H>,
    ) -> Result<PathBuf>
    where
        H: FnMut(&str),
    {
        if let Some(path) = &self.staged_resources {
            return Ok(path.clone());
        }

        let resources = AppImageResources {
            executable_name,
            icon: true,
            completions: false,
            units: false,
        };

        AppImageExtractor::extract_to(
            appimage,
            &self.extractor.integration_root(),
            |image| resources.select(image),
            message_callback,
            None,
        )
    }

    pub(super) async fn add_icon<H>(
        &self,
        paths: &UpstreamPaths,
        package: &Package,
        path: &Path,
        output_dir: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<Option<PathBuf>>
    where
        H: FnMut(&str),
    {
        let resources;
        let path = if package.filetype == Filetype::AppImage {
            resources =
                self.appimage_resources(path, package.primary_executable_name(), message_callback)?;
            resources.as_path()
        } else {
            path
        };

        IconManager::new(paths)
            .add_icon_to(
                package.primary_executable_name(),
                &package.storage_key(),
                path,
                &package.filetype,
                output_dir,
                message_callback,
            )
            .await
    }
}
