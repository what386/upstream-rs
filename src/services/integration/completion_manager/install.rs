use anyhow::{Context, Result};
use std::{fs, path::Path};

use crate::{
    models::{common::enums::Provider, provider::Release},
    services::trust::TrustVerifier,
};

use super::{
    CompletionManager, CompletionShell,
    discovery::{
        choose_one_per_shell, classify_completion_path, find_completion_files, shell_is_available,
    },
};

impl CompletionManager<'_> {
    pub(crate) async fn install_from_release_assets<H>(
        &self,
        executable_name: &str,
        release: &Release,
        verifier: &TrustVerifier<'_>,
        provider: &Provider,
        cache_dir: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<usize>
    where
        H: FnMut(&str),
    {
        let mut candidates: Vec<_> = release
            .assets
            .iter()
            .filter_map(|asset| {
                classify_completion_path(executable_name, Path::new(&asset.name))
                    .map(|candidate| (asset, candidate))
            })
            .collect();

        candidates.sort_by(|(asset_a, candidate_a), (asset_b, candidate_b)| {
            candidate_a
                .priority
                .cmp(&candidate_b.priority)
                .then_with(|| asset_a.name.cmp(&asset_b.name))
        });

        let selected_assets: Vec<_> = CompletionShell::ALL
            .into_iter()
            .filter(|shell| shell_is_available(*shell))
            .filter_map(|shell| {
                candidates
                    .iter()
                    .find(|(_asset, candidate)| candidate.shell == shell)
                    .map(|(asset, candidate)| (*asset, candidate.clone()))
            })
            .collect();

        let mut verified = Vec::new();
        for (asset, candidate) in selected_assets {
            let downloaded_path = verifier
                .download_verified_asset(asset, release, provider, cache_dir)
                .await
                .with_context(|| format!("Failed to prepare completion asset '{}'", asset.name))?;

            verified.push((asset, candidate, downloaded_path));
        }

        let installed = verified.len();
        for (asset, candidate, downloaded_path) in verified {
            self.install_completion(executable_name, candidate.shell, &downloaded_path)
                .with_context(|| {
                    format!(
                        "Failed to install '{}' completion from '{}'",
                        candidate.shell.label(),
                        asset.name
                    )
                })?;
            message!(
                message_callback,
                "Installed {} completion from '{}'",
                candidate.shell.label(),
                asset.name
            );
        }

        Ok(installed)
    }

    pub fn install_from_root<H>(
        &self,
        executable_name: &str,
        root: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<usize>
    where
        H: FnMut(&str),
    {
        if !root.exists() {
            return Ok(0);
        }

        let candidates: Vec<_> = choose_one_per_shell(find_completion_files(executable_name, root))
            .into_iter()
            .filter(|candidate| shell_is_available(candidate.shell))
            .collect();

        if candidates.is_empty() {
            return Ok(0);
        }

        self.remove_installed_completion_files(executable_name)?;

        let mut installed = 0_usize;
        for candidate in candidates {
            self.install_completion(executable_name, candidate.shell, &candidate.path)
                .with_context(|| {
                    format!(
                        "Failed to install '{}' completion from '{}'",
                        candidate.shell.label(),
                        candidate.path.display()
                    )
                })?;
            message!(
                message_callback,
                "Installed {} completion from '{}'",
                candidate.shell.label(),
                candidate.path.display()
            );

            installed += 1;
        }

        Ok(installed)
    }

    fn install_completion(
        &self,
        executable_name: &str,
        shell: CompletionShell,
        source: &Path,
    ) -> Result<()> {
        let destination = self.completion_path(executable_name, shell);

        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed to create completion directory '{}'",
                    parent.display()
                )
            })?;
        }

        fs::copy(source, &destination).with_context(|| {
            format!(
                "Failed to copy completion from '{}' to '{}'",
                source.display(),
                destination.display()
            )
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{CompletionManager, CompletionShell};
    use crate::utils::test_support;
    use std::fs;

    #[test]
    fn installs_completions_from_root_to_shell_directories() {
        let root = test_support::temp_root("upstream-completion-manager", "root");
        let paths = test_support::upstream_paths(&root);
        let source_root = root.join("source");
        fs::create_dir_all(source_root.join("completions")).expect("create source");
        fs::write(
            source_root.join("completions/ripgrep.bash"),
            "complete -F _rg rg\n",
        )
        .expect("write bash");
        fs::write(
            source_root.join("completions/ripgrep.fish"),
            "complete -c rg\n",
        )
        .expect("write fish");
        fs::write(
            source_root.join("completions/_ripgrep"),
            "#compdef ripgrep\n",
        )
        .expect("write zsh");
        fs::write(
            source_root.join("completions/ripgrep.nu"),
            "export extern ripgrep []\n",
        )
        .expect("write Nushell");

        let mut no_messages: Option<fn(&str)> = None;
        CompletionManager::new(&paths)
            .install_from_root("ripgrep", &source_root, &mut no_messages)
            .expect("install completions");

        for shell in CompletionManager::installed_shells() {
            match shell {
                CompletionShell::Bash => assert_eq!(
                    fs::read_to_string(paths.integration.bash_completions_dir.join("ripgrep"))
                        .expect("bash installed"),
                    "complete -F _rg rg\n"
                ),
                CompletionShell::Fish => assert_eq!(
                    fs::read_to_string(paths.integration.fish_completions_dir.join("ripgrep.fish"))
                        .expect("fish installed"),
                    "complete -c rg\n"
                ),
                CompletionShell::Zsh => assert_eq!(
                    fs::read_to_string(paths.integration.zsh_completions_dir.join("_ripgrep"))
                        .expect("zsh installed"),
                    "#compdef ripgrep\n"
                ),
                CompletionShell::Nushell => assert_eq!(
                    fs::read_to_string(
                        paths.integration.nushell_completions_dir.join("ripgrep.nu")
                    )
                    .expect("Nushell installed"),
                    "export extern ripgrep []\n"
                ),
            }
        }

        fs::remove_dir_all(root).expect("cleanup");
    }
}
