pub mod pager;

use indicatif::ProgressDrawTarget;
use std::{
    fmt::Display,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) mod editor;
mod markdown;
mod other;
mod prompt;
mod search_table;
mod status;
mod style;
mod table;

pub use markdown::MarkdownRenderer;
pub use pager::set_no_pager;
pub use prompt::{
    assume_yes, confirm_or_cancel, progress_for_prompts, prompt_text, prompt_text_with_suffix,
    select_executable_candidate, select_from_list, select_from_table,
    select_from_table_with_preview, set_assume_yes,
};
pub(crate) use prompt::{confirm_explicitly, require_confirmation_terminal};
pub use search_table::{SearchTable, SearchTableRow};
pub use status::error_summary_with_limit;
pub(crate) use status::format_status_line;
pub use status::{
    Status, error_summary, status_cell, status_label, status_line, status_line_text,
    status_line_text_with_width, status_subject_width, summary_line,
};
pub use style::{
    action_note, divider, kv, labeled_progress_bar, list_row, meta, progress_bar, section,
    set_color, status_marker, success, title, truncate_end, truncate_middle, warning,
};
pub use table::{
    SizeImpactRow, TransactionRow, TransactionTableLayout, print_disk_impact,
    print_disk_impact_with_size_rows, print_transaction_table, print_transaction_table_compact,
    print_transaction_table_with_totals,
};

pub use other::{progress_name_width, shorten_upstream_package_path};

static QUIET: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_quiet(value: bool) {
    QUIET.store(value, Ordering::Relaxed);
}

pub(crate) fn is_quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}

pub(crate) fn println(message: impl Display) {
    if !is_quiet() {
        println!("{message}");
    }
}

pub(crate) fn show_confirmation_details() -> bool {
    !is_quiet() || !assume_yes()
}

pub(crate) fn progress_target(target: ProgressDrawTarget) -> ProgressDrawTarget {
    if is_quiet() {
        ProgressDrawTarget::hidden()
    } else {
        target
    }
}
