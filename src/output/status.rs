use console::{StyledObject, style};
use std::fmt;

const STATUS_CELL_WIDTH: usize = 7;
const STATUS_SUBJECT_MARGIN: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
    Plan,
    Skip,
}

pub fn status_label(status: Status) -> StyledObject<&'static str> {
    style_status(status_label_text(status), status)
}

pub fn status_cell(status: Status) -> StyledObject<String> {
    style_status(
        format!("{:<STATUS_CELL_WIDTH$}", status_label_text(status)),
        status,
    )
}

pub fn status_line(status: Status, subject: impl fmt::Display, detail: impl fmt::Display) {
    let line = status_line_text(status, subject, detail);
    if status == Status::Ok {
        super::println(line);
    } else {
        println!("{line}");
    }
}

pub fn status_line_text(
    status: Status,
    subject: impl fmt::Display,
    detail: impl fmt::Display,
) -> String {
    let subject = subject.to_string();
    let detail = detail.to_string();
    status_line_text_with_width(
        status,
        &subject,
        detail,
        status_subject_width([subject.as_str()]),
    )
}

pub fn status_line_text_with_width(
    status: Status,
    subject: impl fmt::Display,
    detail: impl fmt::Display,
    subject_width: usize,
) -> String {
    let subject = subject.to_string();
    let detail = detail.to_string();
    match status {
        Status::Ok => tracing::info!(subject = %subject, message = %detail),
        Status::Warn => tracing::warn!(subject = %subject, message = %detail),
        Status::Fail => tracing::error!(subject = %subject, message = %detail),
        Status::Plan | Status::Skip => {
            tracing::debug!(subject = %subject, ?status, message = %detail)
        }
    }

    format_status_line(status, &subject, &detail, subject_width)
}

pub(crate) fn format_status_line(
    status: Status,
    subject: &str,
    detail: &str,
    subject_width: usize,
) -> String {
    format!(
        "{} {:<subject_width$} {}",
        status_cell(status),
        subject,
        detail
    )
}

pub fn status_subject_width<'a>(subjects: impl IntoIterator<Item = &'a str>) -> usize {
    subjects
        .into_iter()
        .map(|subject| subject.chars().count())
        .max()
        .unwrap_or(0)
        + STATUS_SUBJECT_MARGIN
}

pub fn summary_line(status: Status, detail: impl fmt::Display) {
    println!("{} {}", status_cell(status), detail);
}

const ERROR_SUMMARY_CONTEXT_BUDGET: usize = 160;

pub fn error_summary(err: &anyhow::Error) -> String {
    error_summary_with_limit(err, ERROR_SUMMARY_CONTEXT_BUDGET)
}

/// Summarize an error for one terminal row. The budget controls whether to
/// include context. Always keep the full first nonempty line of the cause.
pub fn error_summary_with_limit(err: &anyhow::Error, context_budget: usize) -> String {
    const SEPARATOR: &str = " — ";

    let mut messages = err.chain().rev().filter_map(|cause| {
        cause
            .to_string()
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned)
    });

    let Some(root) = messages.next() else {
        return "Unknown error".to_owned();
    };

    if let Some(parent) = messages.find(|message| message != &root)
        && root.chars().count() + SEPARATOR.chars().count() + parent.chars().count()
            <= context_budget
    {
        return format!("{root}{SEPARATOR}{parent}");
    }

    root
}

fn status_label_text(status: Status) -> &'static str {
    match status {
        Status::Ok => "[ok]",
        Status::Warn => "[warn]",
        Status::Fail => "[fail]",
        Status::Plan => "[plan]",
        Status::Skip => "[skip]",
    }
}

fn style_status<T: fmt::Display>(text: T, status: Status) -> StyledObject<T> {
    match status {
        Status::Ok => style(text).green(),
        Status::Warn => style(text).yellow(),
        Status::Fail => style(text).red(),
        Status::Plan => style(text).yellow(),
        Status::Skip => style(text).dim(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Status, error_summary, status_line_text, status_line_text_with_width, status_subject_width,
    };

    #[test]
    fn error_summary_returns_single_layer_error() {
        let err = anyhow::anyhow!("plain failure");

        assert_eq!(error_summary(&err), "plain failure");
    }

    #[test]
    fn status_line_uses_compact_subject_spacing() {
        assert_eq!(
            console::strip_ansi_codes(&status_line_text(Status::Ok, "gh", "upgraded to 2.94.0"))
                .to_string(),
            "[ok]    gh    upgraded to 2.94.0"
        );
    }

    #[test]
    fn status_line_can_align_to_batch_subject_width() {
        let width = status_subject_width(["gh", "ripgrep"]);

        assert_eq!(
            console::strip_ansi_codes(&status_line_text_with_width(
                Status::Ok,
                "gh",
                "upgraded",
                width
            ))
            .to_string(),
            "[ok]    gh         upgraded"
        );

        assert_eq!(
            console::strip_ansi_codes(&status_line_text_with_width(
                Status::Ok,
                "ripgrep",
                "upgraded",
                width
            ))
            .to_string(),
            "[ok]    ripgrep    upgraded"
        );
    }

    #[test]
    fn error_summary_puts_root_cause_before_parent() {
        let err = anyhow::anyhow!("os error 5")
            .context("file does not exist")
            .context("Failed to install archive");

        assert_eq!(error_summary(&err), "os error 5 — file does not exist");
    }

    #[test]
    fn error_summary_omits_outer_wrappers() {
        let err = anyhow::anyhow!("Access is denied. (os error 5)")
            .context("Failed to move extracted directory")
            .context("Failed to install archive")
            .context("Failed to perform installation for 'just'");

        assert_eq!(
            error_summary(&err),
            "Access is denied. (os error 5) — Failed to move extracted directory"
        );
    }

    #[test]
    fn error_summary_omits_parent_if_it_cannot_fit_whole() {
        let err = anyhow::anyhow!("Access is denied. (os error 5)")
            .context("Failed to move extracted directory from a very long source path")
            .context("Failed to install archive");

        let formatted = super::error_summary_with_limit(&err, 52);

        assert_eq!(formatted, "Access is denied. (os error 5)");
    }

    #[test]
    fn error_summary_keeps_long_root_intact() {
        let err =
            anyhow::anyhow!("Server rejected the request with HTTP 503").context("Download failed");

        let formatted = super::error_summary_with_limit(&err, 12);

        assert_eq!(formatted, "Server rejected the request with HTTP 503");
    }

    #[test]
    fn error_summary_keeps_one_line_and_skips_duplicate_context() {
        let err = anyhow::anyhow!("\nInvalid archive header\nParser diagnostics")
            .context("Invalid archive header")
            .context("Could not extract the release\nArchive metadata");

        assert_eq!(
            error_summary(&err),
            "Invalid archive header — Could not extract the release"
        );
    }
}
