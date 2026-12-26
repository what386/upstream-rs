use super::shared::{AssetOptions, DesktopOptions, InstallOptions, ProviderOptions, SearchOptions};
use anyhow::Result;

use crate::application::cli::arguments::{
    AuthAction, CacheAction, Cli, Commands, ConfigAction, ExportAction, HooksAction, ImportAction,
    PackageAction,
};
use crate::application::commands;
use crate::models::{
    common::enums::{Channel, Filetype},
    upstream::config::AppConfig,
};
use crate::output;
use crate::storage::system::lock::LockStorage;
use crate::utils::static_paths::UpstreamPaths;

impl Cli {
    pub async fn run(self, paths: &UpstreamPaths, app_config: &AppConfig) -> Result<()> {
        output::set_assume_yes(self.yes);
        output::set_quiet(self.quiet);
        output::set_no_pager(self.no_pager || !app_config.output.pager);
        output::set_color(self.color.unwrap_or(app_config.output.color));

        let command = self.command;
        let operation = command.to_string();
        let requires_lock = command.requires_lock();
        let _lock = if requires_lock {
            Some(LockStorage::acquire(paths, &operation)?)
        } else {
            None
        };

        #[cfg(windows)]
        if requires_lock
            && let Err(error) =
                crate::services::packaging::PackageActivator::cleanup_transient_snapshots(paths)
        {
            eprintln!(
                "{}",
                output::warning(format!(
                    "Could not remove a previous replacement snapshot: {error:#}. Run `upstream doctor --fix` after the conflicting process exits."
                ))
            );
        }

        Self::dispatch_command(command, paths, app_config).await
    }
}

impl Cli {
    async fn dispatch_command(
        command: Commands,
        paths: &UpstreamPaths,
        app_config: &AppConfig,
    ) -> Result<()> {
        match command {
            Commands::Updates { json, notify } => commands::updates::run(json, notify, paths),
            Commands::Hooks { action } => match action {
                HooksAction::Init => commands::hooks::run_hooks_init(paths),
                HooksAction::Check => commands::hooks::run_hooks_check(paths),
                HooksAction::Clean => commands::hooks::run_hooks_clean(paths),
            },
            Commands::Install {
                repo_slug,
                tag_pattern,
                install_options:
                    InstallOptions {
                        tag,
                        semver,
                        channel,
                        asset_options:
                            AssetOptions {
                                kind,
                                match_pattern,
                                exclude_pattern,
                            },
                        provider_options: ProviderOptions { provider, base_url },
                        desktop_options: DesktopOptions { desktop },
                    },
                trust_mode,
                dry_run,
            } => {
                commands::install::run(
                    repo_slug,
                    kind.unwrap_or(Filetype::Auto),
                    tag,
                    semver,
                    tag_pattern,
                    provider,
                    base_url,
                    channel.unwrap_or(Channel::Stable),
                    match_pattern,
                    exclude_pattern,
                    desktop,
                    trust_mode,
                    dry_run,
                    paths,
                    app_config,
                )
                .await
            }
            Commands::Build {
                repo_slug,
                tag,
                semver,
                branch,
                provider_options: ProviderOptions { provider, base_url },
                channel,
                desktop_options: DesktopOptions { desktop },
                build_profile,
                dry_run,
            } => {
                commands::build::run(
                    repo_slug,
                    tag,
                    semver,
                    branch,
                    provider,
                    base_url,
                    channel,
                    desktop,
                    build_profile,
                    dry_run,
                    paths,
                    app_config,
                )
                .await
            }

            Commands::Remove {
                names,
                force,
                dry_run,
            } => commands::remove::run(names, force, dry_run, paths),

            Commands::Reinstall {
                names,
                install_options,
                trust_mode,
                force,
                dry_run,
            } => {
                commands::reinstall::run(
                    names,
                    install_options,
                    trust_mode,
                    force,
                    dry_run,
                    paths,
                    app_config,
                )
                .await
            }

            Commands::Upgrade {
                names,
                exclude,
                cached,
                force,
                check,
                machine_readable,
                json,
                trust_mode,
                dry_run,
            } => {
                commands::upgrade::run(
                    names,
                    exclude,
                    cached,
                    force,
                    check,
                    machine_readable,
                    json,
                    trust_mode,
                    dry_run,
                    paths,
                    app_config,
                )
                .await
            }

            Commands::List {
                filter,
                verbose,
                json,
            } => commands::list::run(filter, verbose, json, paths),

            Commands::Info { query, json } => commands::info::run(query, json, paths),

            Commands::Changelog {
                name,
                from_tag,
                to_tag,
                for_tag,
            } => commands::changelog::run(name, from_tag, to_tag, for_tag, paths, app_config).await,

            Commands::Docs {
                name,
                offline,
                fetch,
                keywords,
            } => commands::docs::run(name, keywords, offline, fetch, paths, app_config).await,

            Commands::Probe {
                repo_slug,
                provider_options: ProviderOptions { provider, base_url },
                channel,
                limit,
                tag,
                kind,
                include_incompatible,
                json,
                desktop_options: DesktopOptions { desktop },
                trust_mode,
                dry_run,
            } => {
                commands::probe::run(
                    repo_slug,
                    provider,
                    base_url,
                    channel,
                    limit,
                    tag,
                    kind,
                    include_incompatible,
                    json,
                    desktop,
                    trust_mode,
                    dry_run,
                    paths,
                    app_config,
                )
                .await
            }
            Commands::Search {
                query_words,
                provider_options: ProviderOptions { provider, base_url },
                search_options:
                    SearchOptions {
                        limit,
                        language,
                        topic,
                        min_stars,
                        max_stars,
                        pushed_after,
                        include_forks,
                        include_archived,
                    },
                json,
            } => {
                commands::search::run(
                    query_words,
                    provider,
                    base_url,
                    limit,
                    language,
                    topic,
                    min_stars,
                    max_stars,
                    pushed_after,
                    include_forks,
                    include_archived,
                    json,
                    paths,
                    app_config,
                )
                .await
            }
            Commands::Find {
                query_words,
                tag_pattern,
                provider_options: ProviderOptions { provider, base_url },
                search_options:
                    SearchOptions {
                        limit,
                        language,
                        topic,
                        min_stars,
                        max_stars,
                        pushed_after,
                        include_forks,
                        include_archived,
                    },
                channel,
                desktop_options: DesktopOptions { desktop },
                trust_mode,
                dry_run,
                asset_options:
                    AssetOptions {
                        kind,
                        match_pattern,
                        exclude_pattern,
                    },
            } => {
                commands::find::run(
                    query_words,
                    provider,
                    base_url,
                    limit,
                    language,
                    topic,
                    min_stars,
                    max_stars,
                    pushed_after,
                    include_forks,
                    include_archived,
                    kind,
                    channel,
                    tag_pattern,
                    match_pattern,
                    exclude_pattern,
                    desktop,
                    trust_mode,
                    dry_run,
                    paths,
                    app_config,
                )
                .await
            }

            Commands::Config { action } => match action {
                ConfigAction::Set { keys } => commands::config::run_set(keys, paths),
                ConfigAction::Get { keys } => commands::config::run_get(keys, paths),
                ConfigAction::List => commands::config::run_list(paths),
                ConfigAction::Edit => commands::config::run_edit(paths),
                ConfigAction::Tui => commands::config::run_tui(paths),
                ConfigAction::Reset => commands::config::run_reset(paths),
            },

            Commands::Auth { action } => match action {
                AuthAction::Set { keys } => commands::auth::run_set(keys, paths),
                AuthAction::Get { keys } => commands::auth::run_get(keys, paths),
                AuthAction::List => commands::auth::run_list(paths),
                AuthAction::Edit => commands::auth::run_edit(paths),
                AuthAction::Reset => commands::auth::run_reset(paths),
            },

            Commands::Package { action } => match action {
                PackageAction::Set { name, settings } => {
                    commands::package::run_set(name, settings, paths)
                }
                PackageAction::Get { name, keys, json } => {
                    commands::package::run_get(name, keys, json, paths)
                }
                PackageAction::Unset { name, keys } => {
                    commands::package::run_unset(name, keys, paths)
                }
                PackageAction::Pin { name } => commands::package::run_pin(name, paths),
                PackageAction::Unpin { name } => commands::package::run_unpin(name, paths),
                PackageAction::Rename { old_name, new_name } => {
                    commands::package::run_rename(old_name, new_name, paths)
                }
                PackageAction::AddEntry { name } => {
                    commands::package::run_add_entry(name, paths).await
                }
                PackageAction::RmEntry { name } => {
                    commands::package::run_rm_entry(name, paths).await
                }
            },

            Commands::Cache { action } => match action {
                CacheAction::List { json } => commands::cache::run_list(json, paths),
                CacheAction::Clean {
                    categories,
                    dry_run,
                } => commands::cache::run_clean(categories, dry_run, paths),
            },

            Commands::Export { action } => match action {
                ExportAction::Config { path } => commands::export::run_export_config(path, paths),
                ExportAction::Keys { path } => commands::export::run_export_keys(path, paths),
                ExportAction::Packages { path } => {
                    commands::export::run_export_packages(path, paths)
                }
                ExportAction::Profile { path } => commands::export::run_export_profile(path, paths),
            },
            Commands::Import { action } => match action {
                ImportAction::Config { path } => commands::import::run_import_config(path, paths),
                ImportAction::Keys { path } => {
                    commands::import::run_import_keys(path, paths, app_config)
                }
                ImportAction::Packages { path, latest } => {
                    commands::import::run_import_packages(path, latest, paths, app_config).await
                }
                ImportAction::Profile { path, latest } => {
                    commands::import::run_import_profile(path, latest, paths).await
                }
            },
            Commands::Doctor {
                names,
                verbose,
                fix,
                json,
            } => commands::doctor::run(names, verbose, fix, json, paths).await,
        }
    }
}
