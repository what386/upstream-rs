use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};

use crate::application::cancellation;
use crate::models::common::{enums::Channel, version::Version};
use crate::providers::provider_manager::ProviderManager;
use crate::routines::build::determine::determine_profile;
use crate::routines::build::downloader::SourceDownloader;
use crate::routines::build::profiles::handlers;
use crate::routines::build::{BuildOutput, BuildRequest, scripts};
use crate::utils::filesystem::create_temp_dir;
use crate::utils::static_paths::UpstreamPaths;

pub struct BuildWorker<'a> {
    provider_manager: &'a ProviderManager,
    paths: &'a UpstreamPaths,
}

impl<'a> BuildWorker<'a> {
    pub fn new(provider_manager: &'a ProviderManager, paths: &'a UpstreamPaths) -> Self {
        Self {
            provider_manager,
            paths,
        }
    }

    pub async fn build<H>(
        &self,
        request: BuildRequest,
        channel: Channel,
        line_callback: &mut Option<H>,
    ) -> Result<BuildOutput>
    where
        H: FnMut(&str),
    {
        cancellation::check()?;
        Self::emit_status(line_callback, "Preparing source checkout ...");
        let downloader = SourceDownloader::new(self.provider_manager, self.paths)?;
        let source = {
            let mut status_callback = line_callback
                .as_mut()
                .map(|callback| callback as &mut dyn FnMut(&str));

            downloader
                .fetch_source(
                    &request.repo_slug,
                    &request.provider,
                    request.base_url.as_deref(),
                    &channel,
                    request.version_tag.as_deref(),
                    request.branch.as_deref(),
                    &mut status_callback,
                )
                .await?
        };

        Self::emit_status(line_callback, "Detecting build profile ...");
        cancellation::check()?;
        let profile_handlers = handlers();
        let profile = determine_profile(
            &source.workspace_path,
            request.requested_profile,
            &profile_handlers,
        )
        .map_err(|err| anyhow!("{} (workspace: '{}')", err, source.workspace_path.display()))?;

        Self::emit_status(
            line_callback,
            format!("Building with {profile:?} profile ..."),
        );
        cancellation::check()?;
        let (build_tx, mut build_rx) = tokio::sync::mpsc::unbounded_channel();
        let workspace_path = source.workspace_path.clone();
        let target_hint = request.target_hint.clone();
        let mut build_handle = tokio::task::spawn_blocking(move || {
            let handlers = handlers();
            let selected = handlers
                .iter()
                .find(|handler| handler.profile() == profile)
                .ok_or_else(|| anyhow!("Unsupported build profile"))?;

            let mut sender_callback = |line: &str| {
                let _ = build_tx.send(line.to_string());
            };

            let mut build_line_callback: Option<&mut dyn FnMut(&str)> = Some(&mut sender_callback);

            selected.run_build(&workspace_path, &target_hint, &mut build_line_callback)
        });

        let artifact = loop {
            if cancellation::is_requested() {
                // A blocking build cannot be stopped by aborting its JoinHandle.
                // Let the cancellable subprocess runner terminate and reap the
                // child, then wait for the blocking closure to finish.
                let _ = (&mut build_handle).await;
                return Err(crate::application::cancellation::Cancelled.into());
            }

            tokio::select! {
                _ = cancellation::cancelled() => {
                    let _ = (&mut build_handle).await;
                    return Err(crate::application::cancellation::Cancelled.into());
                }
                Some(line) = build_rx.recv() => {
                    Self::emit_status(line_callback, line);
                }
                result = &mut build_handle => {
                    while let Ok(line) = build_rx.try_recv() {
                        Self::emit_status(line_callback, line);
                    }
                    break result.context("Build task failed")??;
                }
            }
        };

        cancellation::check()?;
        let build_script_callback = line_callback
            .as_mut()
            .map(|callback| callback as &mut dyn FnMut(&str));

        scripts::run_build_script(
            request.script_action,
            &source.workspace_path,
            build_script_callback,
        )?;

        Self::emit_status(line_callback, "Staging built artifact ...");
        cancellation::check()?;
        let (artifact_dir, persisted_binaries) =
            Self::persist_binaries(&artifact, &self.paths.install.tmp_dir)?;

        let integration =
            crate::storage::system::config::ConfigStorage::new(&self.paths.config.config_file)?
                .get_config()
                .integration;

        if integration.systemd_units
            && let Some(parent) = persisted_binaries.first().and_then(|path| path.parent())
            && let Err(error) = crate::services::integration::UnitManager::stage_from_root(
                &source.workspace_path,
                &parent.join("systemd/user"),
            )
        {
            Self::emit_status(
                line_callback,
                format!("User unit discovery skipped: {error:#}"),
            );
        }

        let version = if source.release.version == Version::new(0, 0, 0, false) {
            Version::from_tag(&source.release.tag).unwrap_or_else(|_| Version::new(0, 0, 0, false))
        } else {
            source.release.version.clone()
        };

        Ok(BuildOutput {
            binaries: persisted_binaries,
            profile,
            release: source.release,
            version,
            branch: source.branch,
            commit: source.commit,
            _artifact_dir: Arc::new(artifact_dir),
        })
    }

    fn emit_status<H>(line_callback: &mut Option<H>, status: impl AsRef<str>)
    where
        H: FnMut(&str),
    {
        if let Some(callback) = line_callback.as_mut() {
            callback(status.as_ref());
        }
    }

    fn persist_binaries(
        binaries: &[PathBuf],
        temp_dir: &Path,
    ) -> Result<(tempfile::TempDir, Vec<PathBuf>)> {
        anyhow::ensure!(!binaries.is_empty(), "Build produced no executable files");
        let directory = create_temp_dir(temp_dir, "upstream-artifact-")?;
        let mut staged = Vec::new();
        for binary in binaries {
            anyhow::ensure!(
                binary.is_file(),
                "Built binary '{}' is not a file",
                binary.display()
            );

            let filename = binary
                .file_name()
                .ok_or_else(|| anyhow!("Built binary has no filename"))?;

            let destination = directory.path().join(filename);
            anyhow::ensure!(
                !destination.exists(),
                "Duplicate built binary: {}",
                filename.to_string_lossy()
            );

            fs::copy(binary, &destination)
                .with_context(|| format!("Failed to stage '{}'", binary.display()))?;
            staged.push(destination);
        }

        Ok((directory, staged))
    }
}

#[cfg(test)]
mod tests {
    use super::BuildWorker;
    use std::fs;

    #[test]
    fn staged_artifacts_are_cleaned_up_on_success_and_failure() {
        let root = tempfile::tempdir().expect("create fixture root");
        let src = root.path().join("tool");
        let staging = root.path().join("staging");
        fs::write(&src, b"binary-data").expect("write source artifact");

        let (directory, persisted) =
            BuildWorker::persist_binaries(std::slice::from_ref(&src), &staging)
                .expect("persist artifact");

        assert_eq!(directory.path().parent(), Some(staging.as_path()));
        assert_eq!(fs::read(&persisted[0]).unwrap(), b"binary-data");

        drop(directory);
        assert!(!persisted[0].exists());

        let missing = root.path().join("missing");
        assert!(BuildWorker::persist_binaries(&[src, missing], &staging).is_err());
        assert_eq!(fs::read_dir(staging).unwrap().count(), 0);
    }
}
