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
use console::Term;
use std::fmt::Write;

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

    let (table_header, table_body) = format_package_table(&packages, verbose);
    pager::page_table(&table_header, &title, &table_body, verbose)?;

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
            .map(|p| p.id.chars().count())
            .max()
            .unwrap_or(4);

        let max_commands = packages
            .iter()
            .map(|package| package_commands(package).chars().count())
            .max()
            .unwrap_or(8);

        let max_repo = packages
            .iter()
            .map(|p| p.repo_slug.chars().count())
            .max()
            .unwrap_or(4);

        let max_kind = packages
            .iter()
            .map(|p| package_kind_label(p).chars().count())
            .max()
            .unwrap_or("Kind".len());

        let max_ref = packages
            .iter()
            .map(|p| package_ref_label(p).chars().count())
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

fn format_package_table(packages: &[Package], verbose: bool) -> (String, String) {
    let terminal_cols = Term::stdout().size().1 as usize;
    let term_width = terminal_cols.max(80);
    let widths = ColumnWidths::from_packages(packages, term_width);
    let mut header = String::new();
    let mut body = String::new();

    write_table_header(&mut header, &widths, verbose);

    for package in packages {
        write_package_row(&mut body, package, &widths, verbose);
    }

    body.push('\n');
    (header, body)
}

fn write_table_header(out: &mut String, widths: &ColumnWidths, verbose: bool) {
    if !verbose {
        write_compact_row(out, widths, "ID", "Commands", "Kind", "Ref", "Flags");
        return;
    }

    writeln!(
        out,
        "{:<id$} {:<commands$} {:<repo$} {:<kind$} {:<reference$} {:<chan$} {:<prov$} {:<flags$} {:<updated$} {:<path$}",
        "ID",
        "Commands",
        "Repo",
        "Kind",
        "Ref",
        "Channel",
        "Provider",
        "Flags",
        "Updated",
        "Install Path",
        id = widths.id,
        commands = widths.commands,
        repo = widths.repo,
        kind = widths.kind,
        reference = widths.reference,
        chan = widths.channel,
        prov = widths.provider,
        flags = widths.flags,
        updated = widths.updated,
        path = widths.path
    )
    .expect("write table header");
}

fn write_compact_row(
    out: &mut String,
    widths: &ColumnWidths,
    id: &str,
    commands: &str,
    kind: &str,
    reference: &str,
    flags: &str,
) {
    writeln!(
        out,
        "{id:<id_width$} {commands:<commands_width$} {kind:<kind_width$} {reference:<ref_width$} {flags}",
        id_width = widths.id,
        commands_width = widths.commands,
        kind_width = widths.kind,
        ref_width = widths.reference,
    )
    .expect("write compact table row");
}

fn write_package_row(out: &mut String, package: &Package, widths: &ColumnWidths, verbose: bool) {
    let desktop_indicator = if package.icon_path.is_some() {
        "D"
    } else {
        "-"
    };

    let pin_indicator = if package.is_pinned { "P" } else { "-" };
    let flags = format!("{desktop_indicator}{pin_indicator}");
    let id = output::truncate_end(&package.id, widths.id);
    let commands = output::truncate_end(&package_commands(package), widths.commands);
    let reference = output::truncate_end(&package_ref_label(package), widths.reference);

    if !verbose {
        write_compact_row(
            out,
            widths,
            &id,
            &commands,
            package_kind_label(package),
            &reference,
            &flags,
        );
        return;
    }

    let install_path = format_path(package.install_path.as_ref(), "-");
    let last_updated = package.last_upgraded.strftime("%Y-%m-%d").to_string();
    writeln!(
        out,
        "{:<id$} {:<commands$} {:<repo$} {:<kind$} {:<reference$} {:<chan$} {:<prov$} {:<flags$} {:<updated$} {:<path$}",
        id,
        commands,
        output::truncate_end(&package.repo_slug, widths.repo),
        package_kind_label(package),
        reference,
        output::truncate_end(&package.channel.to_string(), widths.channel),
        output::truncate_end(&package.provider.to_string(), widths.provider),
        flags,
        last_updated,
        install_path,
        id = widths.id,
        commands = widths.commands,
        repo = widths.repo,
        kind = widths.kind,
        reference = widths.reference,
        chan = widths.channel,
        prov = widths.provider,
        flags = widths.flags,
        updated = widths.updated,
        path = widths.path
    )
    .expect("write package row");
}

#[cfg(test)]
mod tests {
    use super::filter_packages_by_name;
    use crate::models::common::enums::{Channel, Filetype, Provider};
    use crate::models::upstream::{Package, PackageExecutable};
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
