use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, ensure};
use tokio::{io::AsyncReadExt, process::Command};

use crate::{
    application::cancellation::{self, Cancelled},
    models::upstream::PackageExecutable,
    utils::filesystem::{atomic_ops::write_atomic, path_exists_no_follow},
};

use super::CompletionManager;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

impl CompletionManager<'_> {
    pub(crate) async fn generate_missing<H>(
        &self,
        executable: &PackageExecutable,
        workspace: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<()>
    where
        H: FnMut(&str),
    {
        let mut missing = Vec::new();
        for shell in Self::installed_shells() {
            let destination = self.completion_path(&executable.name, shell);
            if !path_exists_no_follow(&destination)? {
                missing.push((shell, destination));
            }
        }

        if missing.is_empty() {
            return Ok(());
        }

        let path = executable.path.canonicalize()?;
        ensure!(
            path.starts_with(workspace.canonicalize()?),
            "Completion generator is outside the package workspace"
        );

        let Some(help) = command_output(&path, &["--help"]).await? else {
            return Ok(());
        };

        let Some(subcommand) = advertised_completion_command(&help) else {
            return Ok(());
        };

        for (shell, destination) in missing {
            let result = command_output(&path, &[subcommand, shell.label()])
                .await
                .and_then(|output| {
                    if let Some(output) = output {
                        write_atomic(&destination, output.as_bytes())?;
                        message!(message_callback, "Generated {} completion", shell.label());
                    }

                    Ok(())
                });

            if let Err(error) = result {
                if error.is::<Cancelled>() {
                    return Err(error);
                }

                message!(
                    message_callback,
                    "{} completion generation skipped: {error:#}",
                    shell.label()
                );
            }
        }

        Ok(())
    }
}

fn advertised_completion_command(help: &str) -> Option<&'static str> {
    console::strip_ansi_codes(help).lines().find_map(|line| {
        match line.split_whitespace().next()? {
            "completion" => Some("completion"),
            "completions" => Some("completions"),
            _ => None,
        }
    })
}

async fn command_output(executable: &Path, arguments: &[&str]) -> Result<Option<String>> {
    cancellation::check()?;
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(directory) = executable.parent() {
        command.current_dir(directory);
    }

    let mut child = command
        .spawn()
        .context("Failed to run completion generator")?;

    let stdout = child.stdout.take().expect("piped output");
    let mut output = Vec::new();
    let collect = async {
        stdout
            .take((MAX_OUTPUT_BYTES + 1) as u64)
            .read_to_end(&mut output)
            .await
            .context("Failed to read completion output")?;
        ensure!(
            output.len() <= MAX_OUTPUT_BYTES,
            "Completion generator exceeded the output size limit"
        );

        child
            .wait()
            .await
            .context("Failed to wait for completion generator")
    };

    let status = cancellation::current()
        .until_cancelled(tokio::time::timeout(COMMAND_TIMEOUT, collect))
        .await
        .and_then(|result| result.context("Completion generator timed out")?);

    if status.is_err() {
        let _ = child.kill().await;
    }

    if !status?.success() || output.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }

    let output = String::from_utf8(output).context("Completion generator did not return UTF-8")?;
    ensure!(
        !output.contains('\0'),
        "Completion generator returned a NUL byte"
    );

    Ok(Some(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_must_list_a_completion_command() {
        assert_eq!(
            advertised_completion_command(
                "Commands:\n  \x1b[1mcompletion\x1b[0m  Generate shell completions"
            ),
            Some("completion")
        );

        assert_eq!(
            advertised_completion_command(
                "Subcommands:\n  completions  Generate shell completions"
            ),
            Some("completions")
        );

        assert_eq!(
            advertised_completion_command(
                "Shell completions are available online.\n  --completions  Print status"
            ),
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_output_larger_than_the_completion_limit() {
        use std::{fs, os::unix::fs::PermissionsExt};

        let workspace = tempfile::tempdir().unwrap();
        let executable = workspace.path().join("tool");
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nexec head -c {} /dev/zero\n",
                MAX_OUTPUT_BYTES + 1
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let error = command_output(&executable, &["completion", "bash"])
            .await
            .unwrap_err();

        assert!(error.to_string().contains("exceeded the output size limit"));
    }
}
