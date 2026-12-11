use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::routines::{
    build::{
        BuildProfile,
        profiles::{BuildProfileHandler, emit_line_callback, run_command_with_line_callback},
    },
    subprocess::run_command_output,
};

pub struct GoProfile;

impl GoProfile {
    fn command_name(target: &str) -> &str {
        let Some((parent, name)) = target.rsplit_once('/') else {
            return target;
        };

        // Follow Go's default executable naming for major-version suffixes.
        if let Some(version) = name.strip_prefix('v')
            && !version.is_empty()
            && !version.starts_with('0')
            && version != "1"
            && version.bytes().all(|byte| byte.is_ascii_digit())
        {
            return parent.rsplit('/').next().unwrap_or(parent);
        }

        name
    }

    fn find_project_dir(workspace: &Path) -> Option<PathBuf> {
        if workspace.join("go.mod").is_file() {
            Some(workspace.to_path_buf())
        } else {
            None
        }
    }

    fn command_target(project_dir: &Path, preferred_name: &str) -> Result<String> {
        let output = run_command_output(
            Command::new("go")
                .arg("list")
                .arg("-buildvcs=false")
                .arg("-f")
                .arg("{{if eq .Name \"main\"}}{{.ImportPath}}{{end}}")
                .arg("./...")
                .current_dir(project_dir)
                .stdin(Stdio::null()),
        )
        .context("Failed to inspect Go packages. Is Go installed?")?;

        if !output.status.success() {
            bail!(
                "Go package inspection failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }

        let mut commands: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();

        commands.sort_unstable();
        commands.dedup();

        match commands.as_slice() {
            [command] => Ok(command.clone()),
            commands => commands
                .iter()
                .find(|command| Self::command_name(command) == preferred_name)
                .cloned()
                .ok_or_else(|| {
                    anyhow!(
                        "Go module has multiple main packages ({}); none matches '{}'",
                        commands.join(", "),
                        preferred_name
                    )
                }),
        }
    }

    fn artifact_is_executable(artifact: &Path) -> Result<bool> {
        let metadata = std::fs::metadata(artifact).context(format!(
            "Failed to read Go artifact metadata '{}'",
            artifact.display()
        ))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Ok(metadata.permissions().mode() & 0o111 != 0)
        }

        #[cfg(not(unix))]
        {
            Ok(metadata.is_file())
        }
    }
}

impl BuildProfileHandler for GoProfile {
    fn profile(&self) -> BuildProfile {
        BuildProfile::Go
    }

    fn detect(&self, workspace: &Path) -> bool {
        Self::find_project_dir(workspace).is_some()
    }

    fn run_build(
        &self,
        workspace: &Path,
        package_name: &str,
        line_callback: &mut Option<&mut dyn FnMut(&str)>,
    ) -> Result<Vec<PathBuf>> {
        let project_dir = Self::find_project_dir(workspace).ok_or_else(|| {
            anyhow!(
                "Could not find go.mod in repository root '{}'.",
                workspace.display()
            )
        })?;

        let target = Self::command_target(&project_dir, package_name)?;
        let name = Self::command_name(&target);
        #[cfg(windows)]
        let name = format!("{name}.exe");

        let artifact = project_dir.join(".upstream-build").join(name);

        if let Some(parent) = artifact.parent() {
            std::fs::create_dir_all(parent).context(format!(
                "Failed to create go output directory '{}'",
                parent.display()
            ))?;
        }

        let context = format!("Failed to run 'go build -o <artifact> {target}'. Is Go installed?");
        emit_line_callback(
            line_callback,
            format!("Running go build -o <artifact> {target} ..."),
        );

        let status = run_command_with_line_callback(
            Command::new("go")
                .arg("build")
                .arg("-buildvcs=false")
                .arg("-o")
                .arg(&artifact)
                .arg(&target)
                .current_dir(&project_dir),
            &context,
            line_callback,
        )?;

        if !status.success() {
            bail!(
                "Go build failed for '{}' using target '{}'",
                package_name,
                target
            );
        }

        if !artifact.exists() {
            return Err(anyhow!(
                "Go build succeeded but artifact was not found at '{}'",
                artifact.display()
            ));
        }

        if !Self::artifact_is_executable(&artifact)? {
            return Err(anyhow!(
                "Go build output '{}' is not executable; '{}' appears to be a library package, not a command. Use --build-profile go with a package name that matches ./cmd/<name> or build a main package.",
                artifact.display(),
                target
            ));
        }

        Ok(vec![artifact])
    }
}
