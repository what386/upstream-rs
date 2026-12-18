pub mod auth;
pub mod build;
pub mod cache;
pub mod changelog;
pub mod config;
pub mod docs;
pub mod doctor;
pub mod export;
pub mod find;
pub mod hooks;
pub mod import;
pub mod info;
pub mod install;
pub mod list;
pub mod package;
pub mod probe;
pub mod reinstall;
pub mod remove;
pub mod search;
pub mod updates;
pub mod upgrade;

fn format_settings(settings: std::collections::HashMap<String, String>) -> String {
    use std::fmt::Write;

    let mut entries: Vec<_> = settings.into_iter().collect();
    entries.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));

    let mut output = String::new();
    for (key, value) in entries {
        let _ = writeln!(output, "  {key} = {value}");
    }

    output
}
