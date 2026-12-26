use crate::{
    models::upstream::{InstallType, Package},
    output,
    output::pager,
    output::shorten_upstream_package_path,
    providers::discovery::friendly_name,
    storage::database::PackageDatabase,
    utils::{name_match, static_paths::UpstreamPaths},
};
use anyhow::{Result, anyhow};
use console::{Alignment, Term, measure_text_width, pad_str, truncate_str};

pub fn run(filter: Option<String>, verbose: bool, json: bool, paths: &UpstreamPaths) -> Result<()> {
    let package_database = PackageDatabase::open(&paths.metadata.packages_database_file)?;

    if json {
        return print_list_json(&package_database, filter.as_deref());
    }

    display_package_list(&package_database, filter.as_deref(), verbose)
}

fn print_list_json(storage: &PackageDatabase, filter: Option<&str>) -> Result<()> {
    let packages = storage.list_packages()?;

    let packages = filter_packages_by_name(packages, filter)?;
    println!("{}", serde_json::to_string_pretty(&packages)?);
    Ok(())
}

fn display_package_list(
    storage: &PackageDatabase,
    filter: Option<&str>,
    verbose: bool,
) -> Result<()> {
    let packages = storage.list_packages()?;
    let packages = filter_packages_by_name(packages, filter)?;

    if packages.is_empty() {
        match filter {
            Some(filter) => println!(
                "{}",
                output::warning(format!("No installed packages match '{}'.", filter))
            ),
            None => println!("{}", output::warning("No packages installed.")),
        }

        return Ok(());
    }

    let title = if verbose {
        match filter {
            Some(filter) => format!(
                "Packages matching '{}' ({})  Flags: D=desktop, P=pinned",
                filter,
                packages.len()
            ),
            None => format!("Packages ({})  Flags: D=desktop, P=pinned", packages.len()),
        }
    } else {
        format!("Packages ({})", packages.len())
    };

    let term_width = (Term::stdout().size().1 as usize).max(80);
    let (header, body, column_starts) = format_package_table(&packages, verbose, term_width);
    pager::page_table(&header, &title, &body, verbose, &column_starts)?;

    Ok(())
}

fn filter_packages_by_name(packages: Vec<Package>, filter: Option<&str>) -> Result<Vec<Package>> {
    let Some(filter) = filter else {
        return Ok(packages);
    };

    let candidates: Vec<String> = packages.iter().flat_map(package_query_candidates).collect();
    let matches = name_match::ranked_matches(candidates.iter().map(String::as_str), filter);

    if !matches.is_empty() {
        let mut selected = Vec::new();
        for name in matches {
            let Some(package) = packages.iter().find(|package| {
                package.id == name
                    || friendly_name(
                        &package.provider,
                        &package.repo_slug,
                        package.base_url.as_deref(),
                    )
                    .is_some_and(|friendly| friendly == name)
            }) else {
                continue;
            };

            if !selected
                .iter()
                .any(|selected: &Package| selected.id == package.id)
            {
                selected.push(package.clone());
            }
        }

        return Ok(selected);
    }

    Err(anyhow!("No installed packages match '{}'.", filter))
}

fn package_query_candidates(package: &Package) -> Vec<String> {
    std::iter::once(package.id.clone())
        .chain(friendly_name(
            &package.provider,
            &package.repo_slug,
            package.base_url.as_deref(),
        ))
        .collect()
}

fn package_commands(package: &Package) -> String {
    package
        .executables
        .iter()
        .map(|executable| executable.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn shorten_home_path(path: &str) -> String {
    if let Some(home) = dirs::home_dir()
        && let Some(home_str) = home.to_str()
        && path.starts_with(home_str)
    {
        return path.replacen(home_str, "~", 1);
    }

    path.to_string()
}

fn format_path(path: Option<&std::path::PathBuf>, default: &str) -> String {
    path.map(|p| {
        shorten_upstream_package_path(p)
            .unwrap_or_else(|| shorten_home_path(&p.display().to_string()))
    })
    .unwrap_or_else(|| default.to_string())
}

fn short_commit(commit: &str) -> String {
    commit.chars().take(7).collect()
}

fn package_kind_label(package: &Package) -> &'static str {
    match package.install_type {
        InstallType::Release => "release",
        InstallType::Build => "build",
    }
}

fn package_ref_label(package: &Package) -> String {
    match package.install_type {
        InstallType::Release => package.version.to_string(),
        InstallType::Build => {
            let label = package
                .build_branch
                .as_deref()
                .map(str::to_string)
                .unwrap_or_else(|| package.version.to_string());

            match package.build_commit.as_deref() {
                Some(commit) if !commit.is_empty() => format!("{label}@{}", short_commit(commit)),
                _ => label,
            }
        }
    }
}

struct ColumnWidths {
    id: usize,
    commands: usize,
    repo: usize,
    kind: usize,
    reference: usize,
    channel: usize,
    provider: usize,
    flags: usize,
    updated: usize,
    path: usize,
}

impl ColumnWidths {
    fn from_packages(packages: &[Package], term_width: usize) -> Self {
        let max_id = packages
            .iter()
            .map(|p| measure_text_width(&p.id))
            .max()
            .unwrap_or(4);

        let max_commands = packages
            .iter()
            .map(|package| measure_text_width(&package_commands(package)))
            .max()
            .unwrap_or(8);

        let max_repo = packages
            .iter()
            .map(|p| measure_text_width(&p.repo_slug))
            .max()
            .unwrap_or(4);

        let max_kind = packages
            .iter()
            .map(|p| package_kind_label(p).chars().count())
            .max()
            .unwrap_or("Kind".len());

        let max_ref = packages
            .iter()
            .map(|p| measure_text_width(&package_ref_label(p)))
            .max()
            .unwrap_or("Ref".len());

        let max_channel = packages
            .iter()
            .map(|p| p.channel.to_string().chars().count())
            .max()
            .unwrap_or(7);

        let max_provider = packages
            .iter()
            .map(|p| p.provider.to_string().chars().count())
            .max()
            .unwrap_or(8);

        let mut widths = Self {
            id: max_id.clamp("ID".len(), 32),
            commands: max_commands.clamp("Commands".len(), 24),
            repo: max_repo.clamp("Repo".len(), 28),
            kind: max_kind.clamp("Kind".len(), "release".len()),
            reference: max_ref.clamp("Ref".len(), 18),
            channel: max_channel.clamp("Channel".len(), 10),
            provider: max_provider.clamp("Provider".len(), 10),
            flags: "Flags".len(),
            updated: "Updated".len().max(10),
            path: 30,
        };

        let non_path_width = widths.id
            + widths.commands
            + widths.repo
            + widths.kind
            + widths.reference
            + widths.channel
            + widths.provider
            + widths.flags
            + widths.updated
            + 8; // spaces between columns

        let min_path = 16;
        let max_path = 56;

        widths.path = if term_width > non_path_width + min_path {
            (term_width - non_path_width).clamp(min_path, max_path)
        } else {
            min_path
        };

        if widths.path < "Install Path".len() {
            widths.path = "Install Path".len();
        }

        widths
    }
}

fn format_package_table(
    packages: &[Package],
    verbose: bool,
    term_width: usize,
) -> (String, String, Vec<usize>) {
    let widths = ColumnWidths::from_packages(packages, term_width);
    let compact = [
        ("ID", widths.id),
        ("Commands", widths.commands),
        ("Kind", widths.kind),
        ("Ref", widths.reference),
        ("Flags", 0),
    ];

    let detailed = [
        ("ID", widths.id),
        ("Commands", widths.commands),
        ("Repo", widths.repo),
        ("Kind", widths.kind),
        ("Ref", widths.reference),
        ("Channel", widths.channel),
        ("Provider", widths.provider),
        ("Flags", widths.flags),
        ("Updated", widths.updated),
        ("Install Path", widths.path),
    ];

    let columns: &[(&str, usize)] = if verbose { &detailed } else { &compact };
    let column_starts = columns
        .iter()
        .scan(0, |start, &(_, width)| {
            let offset = *start;
            *start += width + 1;
            Some(offset)
        })
        .collect();

    let mut header = String::new();
    write_table_row(
        &mut header,
        columns,
        columns.iter().map(|&(heading, _)| heading),
    );

    let mut body = String::new();
    for package in packages {
        write_package_row(&mut body, package, columns, verbose);
    }

    body.push('\n');
    (header, body, column_starts)
}

fn write_table_row<'a>(
    out: &mut String,
    columns: &[(&str, usize)],
    cells: impl IntoIterator<Item = &'a str>,
) {
    for (index, (cell, &(_, width))) in cells.into_iter().zip(columns).enumerate() {
        if index > 0 {
            out.push(' ');
        }

        if index + 1 == columns.len() {
            // The last cell can extend beyond its assigned width.
            out.push_str(&pad_str(cell, width, Alignment::Left, None));
        } else {
            let cell = truncate_str(cell, width, "...");
            out.push_str(&pad_str(&cell, width, Alignment::Left, None));
        }
    }

    out.push('\n');
}

fn write_package_row(
    out: &mut String,
    package: &Package,
    columns: &[(&str, usize)],
    verbose: bool,
) {
    let desktop_indicator = if package.icon_path.is_some() {
        "D"
    } else {
        "-"
    };

    let pin_indicator = if package.is_pinned { "P" } else { "-" };
    let flags = format!("{desktop_indicator}{pin_indicator}");
    let commands = package_commands(package);
    let kind = package_kind_label(package);
    let reference = package_ref_label(package);

    if verbose {
        write_table_row(
            out,
            columns,
            [
                package.id.as_str(),
                &commands,
                &package.repo_slug,
                kind,
                &reference,
                &package.channel.to_string(),
                &package.provider.to_string(),
                &flags,
                &package.last_upgraded.strftime("%Y-%m-%d").to_string(),
                &format_path(package.install_path.as_ref(), "-"),
            ],
        );
    } else {
        write_table_row(
            out,
            columns,
            [package.id.as_str(), &commands, kind, &reference, &flags],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{filter_packages_by_name, format_package_table};
    use crate::models::common::enums::{Channel, Filetype, Provider};
    use crate::models::upstream::{Package, PackageExecutable};
    use console::measure_text_width;
    use std::path::PathBuf;

    fn package(name: &str) -> Package {
        Package::with_defaults(
            name.to_string(),
            format!("owner/{name}"),
            Filetype::Archive,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        )
    }

    #[test]
    fn table_column_starts_match_headings_and_rows_with_wide_text() {
        let mut package = package("世界");
        package.executables.push(PackageExecutable {
            path: PathBuf::from("/packages/tool/bin/tool"),
            name: "tool".to_string(),
        });

        for verbose in [false, true] {
            let (header, body, starts) =
                format_package_table(std::slice::from_ref(&package), verbose, 80);

            let command_offset = starts[1];
            assert_eq!(header.find("Commands"), Some(command_offset));
            let command_byte = body.find("tool").expect("command cell");
            assert_eq!(measure_text_width(&body[..command_byte]), command_offset);
            assert_eq!(starts.len(), if verbose { 10 } else { 5 });
        }
    }

    #[test]
    fn only_verbose_tables_show_install_details() {
        let mut package = package("tool");
        package.install_path = Some(PathBuf::from("/list-only-location/tool"));

        let packages = [package];
        let (compact_header, compact, _) = format_package_table(&packages, false, 80);
        assert!(compact_header.contains("Kind"));
        assert!(compact.contains("release"));
        assert!(!compact_header.contains("Updated"));
        assert!(!compact_header.contains("Install Path"));
        assert!(!compact.contains("list-only-location"));

        let (verbose_header, verbose, _) = format_package_table(&packages, true, 80);
        assert!(verbose_header.contains("Updated"));
        assert!(verbose_header.contains("Install Path"));
        assert!(verbose.contains("list-only-location"));
    }

    #[test]
    fn package_list_filter_keeps_substring_matches() {
        let packages = vec![package("codex"), package("ripgrep"), package("vscode")];
        let filtered = filter_packages_by_name(packages, Some("code")).expect("substring matches");
        let names = filtered
            .iter()
            .map(|package| package.id.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["codex", "vscode"]);
    }

    #[test]
    fn package_list_filter_includes_fuzzy_matches() {
        let packages = vec![package("ripgrep"), package("bat")];
        let filtered = filter_packages_by_name(packages, Some("ripgerp")).expect("fuzzy match");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "ripgrep");
    }

    #[test]
    fn package_list_filter_ranks_substrings_before_fuzzy_matches() {
        let packages = vec![package("cope"), package("vscode"), package("codex")];
        let filtered = filter_packages_by_name(packages, Some("code")).expect("ranked matches");
        let names = filtered
            .iter()
            .map(|package| package.id.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["codex", "vscode", "cope"]);
    }

    #[test]
    fn package_list_filter_does_not_match_executable_aliases() {
        let mut package = package("github:owner/other");
        package.executables.push(PackageExecutable {
            path: PathBuf::from("/packages/tool/bin/tool"),
            name: "tool".to_string(),
        });

        assert!(filter_packages_by_name(vec![package], Some("tool")).is_err());
    }
}
