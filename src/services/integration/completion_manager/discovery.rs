use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::utils::platform::shells::installed_shell_commands;

use super::CompletionShell;

#[derive(Debug, Clone)]
pub(super) struct CompletionCandidate {
    pub(super) shell: CompletionShell,
    pub(super) path: PathBuf,
    pub(super) priority: u8,
}

pub(super) fn shell_is_available(shell: CompletionShell) -> bool {
    installed_completion_shells().contains(&shell)
}

pub(super) fn installed_completion_shells() -> Vec<CompletionShell> {
    installed_shell_commands()
        .into_iter()
        .filter_map(|shell| CompletionShell::from_command(&shell))
        .collect()
}

pub(super) fn find_completion_files(
    executable_name: &str,
    root: &Path,
) -> Vec<CompletionCandidate> {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| classify_completion_path(executable_name, entry.path()))
        .collect()
}

pub(super) fn choose_one_per_shell(
    mut candidates: Vec<CompletionCandidate>,
) -> Vec<CompletionCandidate> {
    candidates.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| {
                a.path
                    .components()
                    .count()
                    .cmp(&b.path.components().count())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut selected = Vec::new();
    for shell in CompletionShell::ALL {
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| candidate.shell == shell)
            .cloned()
        {
            selected.push(candidate);
        }
    }

    selected
}

pub(super) fn classify_completion_path(
    executable_name: &str,
    path: &Path,
) -> Option<CompletionCandidate> {
    let file_name = path.file_name()?.to_string_lossy();
    if file_name
        .strip_prefix('_')
        .is_some_and(|name| name.eq_ignore_ascii_case(executable_name))
    {
        return Some(CompletionCandidate {
            shell: CompletionShell::Zsh,
            path: path.to_path_buf(),
            priority: 0,
        });
    }

    let extension = path.extension()?.to_string_lossy();
    let shell = CompletionShell::from_extension(&extension)?;
    let lower_file_name = file_name.to_ascii_lowercase();
    let lower_executable = executable_name.to_ascii_lowercase();

    if lower_file_name == format!("{lower_executable}.{extension}") {
        return Some(CompletionCandidate {
            shell,
            path: path.to_path_buf(),
            priority: 0,
        });
    }

    if lower_file_name == format!("completions.{extension}") {
        return Some(CompletionCandidate {
            shell,
            path: path.to_path_buf(),
            priority: 1,
        });
    }

    if path
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().eq_ignore_ascii_case("completions"))
        .unwrap_or(false)
    {
        return Some(CompletionCandidate {
            shell,
            path: path.to_path_buf(),
            priority: 2,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::{CompletionShell, choose_one_per_shell, classify_completion_path};
    use std::path::Path;

    #[test]
    fn classifies_supported_completion_names() {
        assert_eq!(
            classify_completion_path("rg", Path::new("rg.fish"))
                .expect("candidate")
                .shell,
            CompletionShell::Fish
        );

        assert_eq!(
            classify_completion_path("rg", Path::new("completions.bash"))
                .expect("candidate")
                .shell,
            CompletionShell::Bash
        );

        assert_eq!(
            classify_completion_path("rg", Path::new("completions/_rg.zsh"))
                .expect("candidate")
                .shell,
            CompletionShell::Zsh
        );

        assert_eq!(
            classify_completion_path("rg", Path::new("completions/_rg"))
                .expect("extensionless zsh completion")
                .shell,
            CompletionShell::Zsh
        );

        assert!(classify_completion_path("rg", Path::new("completions/_other")).is_none());
        assert!(classify_completion_path("rg", Path::new("README.md")).is_none());
        for name in ["rg.nu", "completions.nu", "completions/rg-completions.nu"] {
            assert_eq!(
                classify_completion_path("rg", Path::new(name))
                    .expect("Nushell completion")
                    .shell,
                CompletionShell::Nushell
            );
        }

        assert!(classify_completion_path("rg", Path::new("unrelated.nu")).is_none());
    }

    #[test]
    fn chooses_best_candidate_per_shell() {
        let candidates = vec![
            classify_completion_path("rg", Path::new("completions/rg.fish")).expect("candidate"),
            classify_completion_path("rg", Path::new("rg.fish")).expect("candidate"),
        ];

        let selected = choose_one_per_shell(candidates);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].path, Path::new("rg.fish"));
    }
}
