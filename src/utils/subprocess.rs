use std::{
    io::{self, BufRead, BufReader, Read},
    process::{Command, ExitStatus, Output, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use anyhow::{Context, Result};

use crate::application::cancellation::{self, Cancellation};

const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Copy)]
enum OutputMode {
    Lines,
    Chunks,
}

pub(crate) fn run_command_output(command: &mut Command) -> Result<Output> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_command(
        command,
        &cancellation::current(),
        OutputMode::Chunks,
        |stream, bytes| match stream {
            Stream::Stdout => stdout.extend_from_slice(&bytes),
            Stream::Stderr => stderr.extend_from_slice(&bytes),
        },
    )?;

    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

pub fn run_command_with_line_callback(
    command: &mut Command,
    context: &str,
    line_callback: &mut Option<&mut dyn FnMut(&str)>,
) -> Result<ExitStatus> {
    run_command_with_filtered_stderr(command, context, line_callback, |_| true)
}

pub(crate) fn run_command_with_filtered_stderr(
    command: &mut Command,
    context: &str,
    line_callback: &mut Option<&mut dyn FnMut(&str)>,
    keep_stderr: impl Fn(&str) -> bool,
) -> Result<ExitStatus> {
    command.stdin(Stdio::null());
    run_command(
        command,
        &cancellation::current(),
        OutputMode::Lines,
        |stream, bytes| {
            if crate::output::is_quiet() && matches!(stream, Stream::Stderr) {
                let line = String::from_utf8_lossy(&bytes);
                if keep_stderr(&line) {
                    eprint!("{line}");
                }
            }

            if let Some(callback) = line_callback.as_deref_mut() {
                let line = match bytes.strip_suffix(b"\n") {
                    Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
                    None => &bytes,
                };

                callback(&String::from_utf8_lossy(line));
            }
        },
    )
    .with_context(|| context.to_owned())
}

/// Stream output to an async caller without waiting for newline-delimited output.
pub(crate) async fn run_command_with_chunks(
    mut command: Command,
    cancellation: &Cancellation,
    mut on_output: impl FnMut(Stream, &[u8]),
) -> Result<ExitStatus> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let cancellation = cancellation.clone();
    let worker = tokio::task::spawn_blocking(move || {
        run_command(
            &mut command,
            &cancellation,
            OutputMode::Chunks,
            |stream, bytes| {
                let _ = sender.send((stream, bytes));
            },
        )
    });

    while let Some((stream, bytes)) = receiver.recv().await {
        on_output(stream, &bytes);
    }

    worker.await.context("Subprocess task failed")?
}

fn read_stream(
    pipe: impl Read + Send + 'static,
    stream: Stream,
    mode: OutputMode,
    sender: mpsc::Sender<(Stream, io::Result<Vec<u8>>)>,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        loop {
            let mut bytes = Vec::new();
            let read = match mode {
                OutputMode::Lines => reader.read_until(b'\n', &mut bytes),
                OutputMode::Chunks => {
                    bytes.resize(4096, 0);
                    reader.read(&mut bytes)
                }
            };

            let result = match read {
                Ok(0) => break,
                Ok(len) => {
                    bytes.truncate(len);
                    Ok(bytes)
                }
                Err(error) => {
                    let _ = sender.send((stream, Err(error)));
                    break;
                }
            };

            if sender.send((stream, result)).is_err() {
                break;
            }
        }
    });
}

fn run_command(
    command: &mut Command,
    cancellation: &Cancellation,
    mode: OutputMode,
    mut on_output: impl FnMut(Stream, Vec<u8>),
) -> Result<ExitStatus> {
    cancellation.check()?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to execute command")?;

    let (sender, receiver) = mpsc::channel();
    read_stream(
        child.stdout.take().expect("piped stdout"),
        Stream::Stdout,
        mode,
        sender.clone(),
    );
    read_stream(
        child.stderr.take().expect("piped stderr"),
        Stream::Stderr,
        mode,
        sender,
    );

    let result = (|| {
        loop {
            cancellation.check()?;
            match receiver.recv_timeout(POLL_INTERVAL) {
                Ok((stream, bytes)) => {
                    on_output(stream, bytes.context("Failed to read command output")?);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        loop {
            cancellation.check()?;
            if let Some(status) = child.try_wait().context("Failed to wait for command")? {
                return Ok(status);
            }

            thread::sleep(POLL_INTERVAL);
        }
    })();

    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }

    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn capture_drains_both_pipes_and_preserves_status_and_bytes() {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                "head -c 262144 /dev/zero; head -c 262144 /dev/zero >&2; printf 'out'; printf 'err' >&2; exit 7",
            ]);
            let _ = sender.send(run_command_output(&mut command));
        });
        let output = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("child should finish after both pipes are drained")
            .expect("capture child output");

        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout.len(), 262_147);
        assert_eq!(output.stderr.len(), 262_147);
        assert!(output.stdout.ends_with(b"out"));
        assert!(output.stderr.ends_with(b"err"));
    }

    #[test]
    fn runner_can_cancel_a_child_that_closes_its_output_pipes() {
        let cancellation = Cancellation::new();
        let signal = cancellation.clone();
        let interrupter = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            signal.request();
        });

        let mut command = Command::new("sh");
        command.args(["-c", "exec sleep 5 >&- 2>&-"]);
        let error = run_command(&mut command, &cancellation, OutputMode::Lines, |_, _| {})
            .expect_err("interrupted child");

        interrupter.join().expect("request cancellation");
        assert!(error.is::<cancellation::Cancelled>());
    }

    #[tokio::test]
    async fn async_runner_streams_progress_without_newlines_and_cancels() {
        let cancellation = Cancellation::new();
        let mut stderr = Vec::new();
        let mut command = Command::new("sh");
        command.args(["-c", r"printf '\r12.5%%' >&2; exec sleep 5"]);

        let error = tokio::time::timeout(
            Duration::from_secs(3),
            run_command_with_chunks(command, &cancellation, |stream, bytes| {
                if matches!(stream, Stream::Stderr) {
                    stderr.extend_from_slice(bytes);
                    if stderr.ends_with(b"%") {
                        cancellation.request();
                    }
                }
            }),
        )
        .await
        .expect("progress should arrive while the child is running")
        .expect_err("interrupted child");

        assert_eq!(stderr, b"\r12.5%");
        assert!(error.is::<cancellation::Cancelled>());
    }
}
