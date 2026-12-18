use std::path::{Path, PathBuf};

use crate::{
    models::upstream::Package, providers::assets::filenames::filesystem_name,
    utils::static_paths::UpstreamPaths,
};

macro_rules! message {
    ($cb:expr, $($arg:tt)*) => {{
        if let Some(cb) = $cb.as_mut() {
            cb(&format!($($arg)*));
        }
    }};
}

mod discovery;
mod generation;
mod install;
mod lifecycle;

pub use lifecycle::CompletionSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionShell {
    Bash,
    Fish,
    Zsh,
    Nushell,
}

/// Concrete destinations for package completion files.
///
/// This deliberately contains only completion output paths, so a replacement
/// can stage completions without manufacturing an alternate application root.
#[derive(Debug, Clone)]
pub struct CompletionPaths {
    pub bash_dir: PathBuf,
    pub fish_dir: PathBuf,
    pub zsh_dir: PathBuf,
    pub nushell_dir: PathBuf,
}

impl CompletionPaths {
    pub fn from_upstream(paths: &UpstreamPaths) -> Self {
        Self {
            bash_dir: paths.integration.bash_completions_dir.clone(),
            fish_dir: paths.integration.fish_completions_dir.clone(),
            zsh_dir: paths.integration.zsh_completions_dir.clone(),
            nushell_dir: paths.integration.nushell_completions_dir.clone(),
        }
    }

    pub fn under(root: &Path) -> Self {
        Self {
            bash_dir: root.join("bash"),
            fish_dir: root.join("fish"),
            zsh_dir: root.join("zsh"),
            nushell_dir: root.join("nushell"),
        }
    }
}

impl CompletionShell {
    const ALL: [Self; 4] = [Self::Bash, Self::Fish, Self::Zsh, Self::Nushell];

    fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            "zsh" => Some(Self::Zsh),
            "nu" => Some(Self::Nushell),
            _ => None,
        }
    }

    fn from_command(command: &str) -> Option<Self> {
        match command {
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            "zsh" => Some(Self::Zsh),
            "nu" => Some(Self::Nushell),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Zsh => "zsh",
            Self::Nushell => "nushell",
        }
    }
}

pub struct CompletionManager<'a> {
    paths: CompletionPaths,
    _upstream_paths: std::marker::PhantomData<&'a UpstreamPaths>,
}

impl<'a> CompletionManager<'a> {
    #[cfg(target_os = "linux")]
    pub(super) fn is_bundled_completion(executable_name: &str, path: &Path) -> bool {
        discovery::classify_completion_path(executable_name, path)
            .is_some_and(|candidate| discovery::shell_is_available(candidate.shell))
    }

    pub fn new(paths: &'a UpstreamPaths) -> Self {
        Self {
            paths: CompletionPaths::from_upstream(paths),
            _upstream_paths: std::marker::PhantomData,
        }
    }

    pub fn with_paths(paths: CompletionPaths) -> Self {
        Self {
            paths,
            _upstream_paths: std::marker::PhantomData,
        }
    }

    pub fn installed_shells() -> Vec<CompletionShell> {
        discovery::installed_completion_shells()
    }

    pub fn installed_shell_completion_dirs(&self) -> Vec<(&'static str, PathBuf)> {
        Self::installed_shells()
            .into_iter()
            .map(|shell| (shell.label(), self.completion_dir(shell).to_path_buf()))
            .collect()
    }

    fn completion_dir(&self, shell: CompletionShell) -> &Path {
        match shell {
            CompletionShell::Bash => &self.paths.bash_dir,
            CompletionShell::Fish => &self.paths.fish_dir,
            CompletionShell::Zsh => &self.paths.zsh_dir,
            CompletionShell::Nushell => &self.paths.nushell_dir,
        }
    }

    fn completion_path(&self, executable_name: &str, shell: CompletionShell) -> PathBuf {
        let executable_name = filesystem_name(executable_name);
        match shell {
            CompletionShell::Bash => self.completion_dir(shell).join(executable_name),
            CompletionShell::Fish => self
                .completion_dir(shell)
                .join(format!("{executable_name}.fish")),
            CompletionShell::Zsh => self
                .completion_dir(shell)
                .join(format!("_{executable_name}")),
            CompletionShell::Nushell => self
                .completion_dir(shell)
                .join(format!("{executable_name}.nu")),
        }
    }

    pub fn package_completion_paths(&self, executable_name: &str) -> [PathBuf; 4] {
        CompletionShell::ALL.map(|shell| self.completion_path(executable_name, shell))
    }

    pub(crate) fn installed_paths(&self, package: &Package) -> Vec<PathBuf> {
        if package.executables.is_empty() {
            return self
                .package_completion_paths(package.primary_executable_name())
                .into();
        }

        package
            .executables
            .iter()
            .flat_map(|executable| self.package_completion_paths(&executable.name))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::CompletionShell;

    #[test]
    fn maps_supported_shell_command_names() {
        assert_eq!(
            CompletionShell::from_command("bash"),
            Some(CompletionShell::Bash)
        );

        assert_eq!(
            CompletionShell::from_command("fish"),
            Some(CompletionShell::Fish)
        );

        assert_eq!(
            CompletionShell::from_command("nu"),
            Some(CompletionShell::Nushell)
        );
    }
}
