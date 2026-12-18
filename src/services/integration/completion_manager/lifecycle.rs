use anyhow::{Context, Result, anyhow};
use std::{fs, path::PathBuf};

use crate::utils::filesystem::path_exists_no_follow;

use super::{CompletionManager, CompletionShell};

#[derive(Debug, Clone, Default)]
pub struct CompletionSnapshot {
    destinations: Vec<PathBuf>,
    files: Vec<(PathBuf, Vec<u8>)>,
}

impl CompletionSnapshot {
    pub fn restore(&self) -> Result<()> {
        for path in &self.destinations {
            if path_exists_no_follow(path)? {
                fs::remove_file(path).with_context(|| {
                    format!(
                        "Failed to remove replacement completion file '{}'",
                        path.display()
                    )
                })?;
            }
        }

        for (path, contents) in &self.files {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "Failed to create completion directory '{}'",
                        parent.display()
                    )
                })?;
            }

            fs::write(path, contents).with_context(|| {
                format!("Failed to restore completion file '{}'", path.display())
            })?;
        }

        Ok(())
    }
}

impl CompletionManager<'_> {
    pub(super) fn remove_installed_completion_files(&self, executable_name: &str) -> Result<usize> {
        let candidates = self.package_completion_paths(executable_name);

        let mut removed = 0_usize;
        for path in candidates {
            if !path_exists_no_follow(&path)? {
                continue;
            }

            fs::remove_file(&path).with_context(|| {
                format!("Failed to remove completion file '{}'", path.display())
            })?;
            removed += 1;
        }

        Ok(removed)
    }

    pub fn snapshot_for_package(&self, executable_name: &str) -> Result<CompletionSnapshot> {
        let candidates = self.package_completion_paths(executable_name);

        let mut files = Vec::new();
        for path in &candidates {
            if !path_exists_no_follow(path)? {
                continue;
            }

            let contents = fs::read(path).with_context(|| {
                format!("Failed to snapshot completion file '{}'", path.display())
            })?;

            files.push((path.clone(), contents));
        }

        Ok(CompletionSnapshot {
            destinations: candidates.into(),
            files,
        })
    }

    pub fn restore_snapshot(&self, snapshot: &CompletionSnapshot) -> Result<()> {
        snapshot.restore()
    }

    pub fn rename_for_package(&self, old_name: &str, new_name: &str) -> Result<bool> {
        let pairs = CompletionShell::ALL.map(|shell| {
            (
                self.completion_path(old_name, shell),
                self.completion_path(new_name, shell),
            )
        });

        for (source, destination) in &pairs {
            if path_exists_no_follow(destination)? {
                return Err(anyhow!(
                    "Refusing to claim existing completion file '{}' while renaming '{}'",
                    destination.display(),
                    source.display()
                ));
            }
        }

        let mut renamed = Vec::new();
        for (source, destination) in &pairs {
            if !path_exists_no_follow(source)? {
                continue;
            }

            if let Err(error) = fs::rename(source, destination) {
                let rollback_error =
                    renamed
                        .iter()
                        .rev()
                        .find_map(|(old_path, new_path): &(PathBuf, PathBuf)| {
                            fs::rename(new_path, old_path).err()
                        });

                return match rollback_error {
                    Some(rollback_error) => Err(anyhow!(
                        "Failed to rename completion '{}' to '{}': {}. Rollback also failed: {}",
                        source.display(),
                        destination.display(),
                        error,
                        rollback_error
                    )),
                    None => Err(error).with_context(|| {
                        format!(
                            "Failed to rename completion '{}' to '{}'",
                            source.display(),
                            destination.display()
                        )
                    }),
                };
            }

            renamed.push((source.clone(), destination.clone()));
        }

        Ok(!renamed.is_empty())
    }

    pub fn remove_for_package<H>(
        &self,
        executable_name: &str,
        message_callback: &mut Option<H>,
    ) -> Result<usize>
    where
        H: FnMut(&str),
    {
        let candidates = self.package_completion_paths(executable_name);

        let mut removed = 0_usize;
        for path in candidates {
            if !path_exists_no_follow(&path)? {
                continue;
            }

            fs::remove_file(&path).with_context(|| {
                format!("Failed to remove completion file '{}'", path.display())
            })?;
            message!(message_callback, "Removed completion: {}", path.display());
            removed += 1;
        }

        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::CompletionManager;
    use crate::utils::test_support;
    use std::fs;

    #[test]
    fn remove_for_package_removes_installed_completion_files() {
        let root = test_support::temp_root("upstream-completion-manager", "remove");
        let paths = test_support::upstream_paths(&root);
        let manager = CompletionManager::new(&paths);

        fs::create_dir_all(&paths.integration.bash_completions_dir).expect("create bash dir");
        fs::create_dir_all(&paths.integration.fish_completions_dir).expect("create fish dir");
        fs::create_dir_all(&paths.integration.zsh_completions_dir).expect("create zsh dir");
        fs::create_dir_all(&paths.integration.nushell_completions_dir).expect("create Nushell dir");
        let nushell = paths.integration.nushell_completions_dir.join("rg.nu");
        fs::write(&nushell, "export extern rg []\n").expect("write Nushell");
        fs::write(
            paths.integration.bash_completions_dir.join("rg"),
            "bash installed\n",
        )
        .expect("write installed bash");
        fs::write(
            paths.integration.fish_completions_dir.join("rg.fish"),
            "fish installed\n",
        )
        .expect("write installed fish");
        fs::write(
            paths.integration.zsh_completions_dir.join("_rg"),
            "zsh installed\n",
        )
        .expect("write installed zsh");

        let mut no_messages: Option<fn(&str)> = None;
        let removed = manager
            .remove_for_package("rg", &mut no_messages)
            .expect("remove completions");

        assert_eq!(removed, 4);
        assert!(!nushell.exists());
        assert!(!paths.integration.bash_completions_dir.join("rg").exists());
        assert!(
            !paths
                .integration
                .fish_completions_dir
                .join("rg.fish")
                .exists()
        );

        assert!(!paths.integration.zsh_completions_dir.join("_rg").exists());

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn completion_snapshot_restores_previous_files_and_removes_replacements() {
        let root = test_support::temp_root("upstream-completion-manager", "snapshot");
        let paths = test_support::upstream_paths(&root);
        let manager = CompletionManager::new(&paths);
        fs::create_dir_all(&paths.integration.bash_completions_dir).expect("create bash dir");
        fs::create_dir_all(&paths.integration.fish_completions_dir).expect("create fish dir");
        let bash = paths.integration.bash_completions_dir.join("tool");
        let fish = paths.integration.fish_completions_dir.join("tool.fish");
        fs::create_dir_all(&paths.integration.nushell_completions_dir).expect("create Nushell dir");
        let nushell = paths.integration.nushell_completions_dir.join("tool.nu");
        fs::write(&bash, "old bash\n").expect("write old bash");
        fs::write(&nushell, "old Nushell\n").expect("write old Nushell");

        let snapshot = manager
            .snapshot_for_package("tool")
            .expect("snapshot completions");

        fs::write(&bash, "new bash\n").expect("replace bash");
        fs::write(&fish, "new fish\n").expect("write replacement-only fish");
        fs::write(&nushell, "new Nushell\n").expect("replace Nushell");

        snapshot.restore().expect("restore snapshot");

        assert_eq!(fs::read_to_string(&bash).expect("read bash"), "old bash\n");
        assert!(!fish.exists());
        assert_eq!(fs::read_to_string(nushell).unwrap(), "old Nushell\n");
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn rename_moves_completion_files_without_overwriting_destination() {
        let root = test_support::temp_root("upstream-completion-manager", "rename");
        let paths = test_support::upstream_paths(&root);
        let manager = CompletionManager::new(&paths);
        fs::create_dir_all(&paths.integration.bash_completions_dir).expect("create bash dir");
        let old = paths.integration.bash_completions_dir.join("old");
        let new = paths.integration.bash_completions_dir.join("new");
        fs::write(&old, "old completion\n").expect("write old");
        fs::create_dir_all(&paths.integration.nushell_completions_dir).expect("create Nushell dir");
        let old_nu = paths.integration.nushell_completions_dir.join("old.nu");
        let new_nu = paths.integration.nushell_completions_dir.join("new.nu");
        fs::write(&old_nu, "Nushell completion\n").unwrap();

        assert!(
            manager
                .rename_for_package("old", "new")
                .expect("rename completion")
        );

        assert!(!old.exists());
        assert!(!old_nu.exists());
        assert_eq!(fs::read_to_string(&new_nu).unwrap(), "Nushell completion\n");
        assert_eq!(
            fs::read_to_string(&new).expect("read renamed"),
            "old completion\n"
        );

        fs::write(&old, "another old\n").expect("write old again");
        let error = manager
            .rename_for_package("old", "new")
            .expect_err("existing destination must not be overwritten");

        assert!(error.to_string().contains("Refusing to claim"));
        assert_eq!(
            fs::read_to_string(&old).expect("old preserved"),
            "another old\n"
        );

        assert_eq!(
            fs::read_to_string(&new).expect("new preserved"),
            "old completion\n"
        );

        fs::remove_dir_all(root).expect("cleanup");
    }
}
