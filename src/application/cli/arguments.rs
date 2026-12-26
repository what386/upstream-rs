use super::shared::{AssetOptions, DesktopOptions, InstallOptions, ProviderOptions, SearchOptions};
use crate::models::common::enums::{Channel, Filetype, TrustMode};
use crate::models::upstream::config::ColorMode;
use crate::routines::build::BuildProfile;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "upstream")]
#[command(infer_subcommands = true)]
#[command(about = "Install and manage apps from upstream releases.")]
#[command(
    long_about = "Install software in your user account from GitHub, GitLab, Gitea, \
    AppImageHub, project download pages, or direct URLs. You can also build packages from \
    source repositories or crates.io."
)]
#[command(after_long_help = "EXAMPLES:\n  \
    upstream install BurntSushi/ripgrep\n  \
    upstream find terminal emulator --limit 20\n  \
    upstream upgrade --check")]
#[command(
    version,
    long_version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("GIT_HASH"), ")")
)]
pub struct Cli {
    /// Assume yes at confirmation prompts
    #[arg(short = 'y', long, global = true, default_value_t = false)]
    pub yes: bool,

    /// Suppress progress and routine messages
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,

    /// Disable the pager
    #[arg(long, global = true, default_value_t = false)]
    pub no_pager: bool,

    /// Control color in command output
    #[arg(long, global = true, value_enum, value_name = "MODE")]
    pub color: Option<ColorMode>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Install a release asset or direct download
    #[command(long_about = "Install a release asset or direct download.\n\n\
        Upstream records the source and asset selection settings for future upgrades.")]
    #[command(after_long_help = "EXAMPLES:\n  \
        upstream install BurntSushi/ripgrep -k binary\n  \
        upstream install sharkdp/bat --tag v0.25.0")]
    #[command(
        mut_arg("kind", |arg| arg.default_value("auto")),
        mut_arg("channel", |arg| arg.default_value("stable"))
    )]
    Install {
        /// Repository identifier or direct download URL
        repo_slug: String,

        #[command(flatten)]
        install_options: InstallOptions,

        /// Follow forge releases whose tags match this glob
        #[arg(long, conflicts_with_all = ["tag", "semver"])]
        tag_pattern: Option<String>,

        /// Trust verification mode for downloaded assets
        #[arg(long = "trust", value_enum, default_value_t = TrustMode::BestEffort)]
        trust_mode: TrustMode,

        /// Preview installation without downloading or installing
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// Build and install a package from source
    #[command(long_about = "Build and install a package from source.\n\n\
        Upstream reuses source checkouts for rebuilds. Upgrades follow the selected branch \
        or release channel.")]
    #[command(after_long_help = "EXAMPLES:\n  \
        upstream build ripgrep -p crates-io --semver 14.1.1\n  \
        upstream build BurntSushi/ripgrep --branch main")]
    Build {
        /// GitHub, GitLab, or Gitea repository, or crates.io package
        repo_slug: String,

        /// Release tag to build (defaults to latest)
        #[arg(short, long, conflicts_with = "branch")]
        tag: Option<String>,

        /// Semantic version to resolve to a release tag
        #[arg(short = 'v', long, conflicts_with_all = ["tag", "branch"])]
        semver: Option<String>,

        /// Source branch to build
        #[arg(short = 'b', long, conflicts_with = "tag")]
        branch: Option<String>,

        #[command(flatten)]
        provider_options: ProviderOptions,

        /// Release channel to track for future builds
        #[arg(short, long, value_enum, default_value_t = Channel::Stable)]
        channel: Channel,

        #[command(flatten)]
        desktop_options: DesktopOptions,

        /// Build profile (auto-detected if omitted)
        #[arg(long, value_enum)]
        build_profile: Option<BuildProfile>,

        /// Preview the build without compiling or installing
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// Remove installed package files and metadata
    #[command(long_about = "Remove installed package files and metadata.\n\n\
        Removes shell and desktop integration. Keeps reusable package caches and application data.")]
    #[command(visible_alias = "uninstall")]
    Remove {
        /// Names of packages to remove
        names: Vec<String>,

        /// Remove metadata even when uninstall cleanup fails
        #[arg(short = 'f', long, default_value_t = false)]
        force: bool,

        /// Preview removal
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// Reinstall packages from their stored source metadata
    #[command(
        long_about = "Reinstall packages from their stored source metadata.\n\n\
        Forge packages use the recorded tag. Source builds use the recorded tag or branch. \
        Direct and scraper packages use the current artifact at their saved source. \
        Install options override stored settings for the replacement."
    )]
    Reinstall {
        /// Installed package names to reinstall
        names: Vec<String>,

        #[command(flatten)]
        install_options: InstallOptions,

        /// Trust verification mode for release-asset reinstalls
        #[arg(long = "trust", value_enum)]
        trust_mode: Option<TrustMode>,

        /// Continue reinstalling after uninstall cleanup errors
        #[arg(short = 'f', long, default_value_t = false)]
        force: bool,

        /// Preview reinstallation
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// Check for or install package updates
    #[command(long_about = "Check for or install package updates.\n\n\
        Omit package names to check all installed packages. Pinned packages are skipped. At \
        the upgrade prompt, enter c to read the release notes before deciding.")]
    #[command(
        after_long_help = "EXAMPLE:\n  upstream upgrade --check && upstream upgrade --cached"
    )]
    Upgrade {
        /// Installed package names to upgrade
        names: Option<Vec<String>>,

        /// Skip a package during a bulk upgrade or check (repeatable)
        #[arg(long = "exclude", value_name = "NAME", conflicts_with = "names")]
        exclude: Vec<String>,

        /// Recheck only packages with cached updates (empty cache selects none)
        #[arg(long, conflicts_with = "names")]
        cached: bool,

        /// Reinstall even when the selected version is already installed
        #[arg(short = 'f', long, default_value_t = false)]
        force: bool,

        /// Check providers and refresh the cache without installing
        #[arg(long, short, default_value_t = false, conflicts_with_all = ["force", "trust_mode", "dry_run"])]
        check: bool,

        /// Print available updates as "name oldver newver" (requires --check)
        #[arg(long, default_value_t = false, requires = "check")]
        machine_readable: bool,

        /// Print JSON (requires --check)
        #[arg(
            short = 'j',
            long,
            default_value_t = false,
            requires = "check",
            conflicts_with = "machine_readable"
        )]
        json: bool,

        /// Trust verification mode for downloaded assets
        #[arg(long = "trust", value_enum)]
        trust_mode: Option<TrustMode>,

        /// Preview upgrades without downloading or installing
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// List cached available updates
    Updates {
        /// Print the cache snapshot as JSON
        #[arg(short = 'j', long, conflicts_with = "notify")]
        json: bool,

        /// Notify only when cached updates are available
        #[arg(long)]
        notify: bool,
    },

    /// List installed packages
    #[command(long_about = "List installed packages.\n\n\
        Filtered results rank exact, substring, and fuzzy matches in that order.")]
    List {
        /// Filter by name or package reference (fuzzy matches included)
        filter: Option<String>,

        /// Show the full table, including repository, update date, and install path
        #[arg(short, long)]
        verbose: bool,

        /// Print full package records as JSON
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,
    },

    /// Show details for one installed package
    #[command(long_about = "Show details for one installed package.\n\n\
        Close matches are suggested when there is no exact match.")]
    Info {
        /// Exact package name or canonical reference
        query: String,

        /// Print raw package metadata as JSON
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,
    },

    /// Show release notes for an installed package
    #[command(long_about = "Show release notes for an installed package.\n\n\
        By default, shows releases newer than the installed version through the latest release \
        on the tracked channel. Uses glow to render Markdown when available.")]
    #[command(after_long_help = "EXAMPLE:\n  upstream changelog nvim --from v0.10.0 --to v0.11.0")]
    Changelog {
        /// Installed package name
        name: String,

        /// Starting release tag, or "current"
        #[arg(long = "from", conflicts_with = "for_tag")]
        from_tag: Option<String>,

        /// Ending release tag, "current", or "latest"
        #[arg(long = "to", conflicts_with = "for_tag")]
        to_tag: Option<String>,

        /// Show release notes for exactly one release tag
        #[arg(long = "for", conflicts_with_all = ["from_tag", "to_tag"])]
        for_tag: Option<String>,
    },

    /// Search cached or fetched package README docs
    #[command(long_about = "Search cached or fetched package README docs.\n\n\
        Opens ranked keyword matches in an interactive picker with a live preview. Without \
        keywords, sections appear in README order. If fetching fails, Upstream uses the cached \
        copy when available. Markdown previews use glow when available.")]
    #[command(
        after_long_help = "EXAMPLES:\n  upstream docs ripgrep usage\n  upstream docs --fetch ripgrep bat"
    )]
    Docs {
        /// Installed package to search
        name: Option<String>,

        /// Use only the cached README
        #[arg(long, default_value_t = false, conflicts_with = "fetch")]
        offline: bool,

        /// Refresh READMEs (all installed packages if no names are given)
        #[arg(long, num_args = 0.., value_name = "NAME")]
        fetch: Option<Vec<String>>,

        /// Search keywords
        #[arg(num_args(0..), value_delimiter = ' ')]
        keywords: Vec<String>,
    },
    /// Inspect releases, choose an asset, and install it
    #[command(long_about = "Inspect releases, choose an asset, and install it.\n\n\
        The interactive picker lists compatible assets from a repository or scraped download \
        page. In auto mode, it shows all installable asset kinds for the current platform.")]
    #[command(
        after_long_help = "EXAMPLE:\n  upstream probe https://ziglang.org/download/ -p scraper --limit 20"
    )]
    #[command(mut_arg("base_url", |arg| arg.requires(clap::builder::Resettable::<clap::Id>::Reset)))]
    Probe {
        /// Repository identifier or download page URL to inspect
        repo_slug: String,

        #[command(flatten)]
        provider_options: ProviderOptions,

        /// Release channel to display and track
        #[arg(short, long, value_enum, default_value_t = Channel::Stable)]
        channel: Channel,

        /// Number of releases to inspect (defaults to one)
        #[arg(short = 'l', long)]
        limit: Option<u32>,

        /// Release tag to inspect
        #[arg(short = 't', long, value_name = "TAG")]
        tag: Option<String>,

        /// Asset kind to show and install
        #[arg(short, long, value_enum, default_value_t = Filetype::Auto)]
        kind: Filetype,

        /// Include assets for other platforms or file types
        #[arg(long, default_value_t = false)]
        include_incompatible: bool,

        /// Print JSON and skip the interactive picker
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,

        #[command(flatten)]
        desktop_options: DesktopOptions,

        /// Trust verification mode for downloaded assets
        #[arg(long = "trust", value_enum, default_value_t = TrustMode::BestEffort)]
        trust_mode: TrustMode,

        /// Choose an asset and preview installation
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// Search provider repositories without installing
    #[command(long_about = "Search provider repositories without installing.\n\n\
        Defaults to GitHub. Use upstream find to select and install a search result \
        interactively.")]
    #[command(
        after_long_help = "EXAMPLE:\n  upstream search editor --language Rust --min-stars 100"
    )]
    Search {
        /// Query words
        #[arg(num_args(0..), value_delimiter = ' ')]
        query_words: Vec<String>,

        #[command(flatten)]
        provider_options: ProviderOptions,

        #[command(flatten)]
        search_options: SearchOptions,

        /// Print repository search results as JSON
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,
    },

    /// Search repositories interactively and install one
    #[command(long_about = "Search repositories interactively and install one.\n\n\
        Defaults to GitHub and uses the provider’s default install method.")]
    Find {
        /// Query words
        #[arg(required = true, num_args(1..), value_delimiter = ' ')]
        query_words: Vec<String>,

        #[command(flatten)]
        provider_options: ProviderOptions,

        #[command(flatten)]
        search_options: SearchOptions,

        #[command(flatten)]
        asset_options: AssetOptions,

        /// Follow releases whose tags match this glob after selecting a repository
        #[arg(long)]
        tag_pattern: Option<String>,

        /// Release channel to track for upgrades
        #[arg(short, long, value_enum, default_value_t = Channel::Stable)]
        channel: Channel,

        #[command(flatten)]
        desktop_options: DesktopOptions,

        /// Trust verification mode for downloaded assets
        #[arg(long = "trust", value_enum)]
        trust_mode: Option<TrustMode>,

        /// Preview installation without downloading or installing
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },

    /// View and edit config.toml
    #[command(long_about = "View and edit config.toml.\n\n\
        Missing keys use built-in defaults. Unknown keys are rejected when the file is loaded. \
        Manage provider tokens with upstream auth.")]
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// View and edit auth.toml
    #[command(long_about = "View and edit auth.toml.\n\n\
        Provider tokens are stored separately from config.toml and excluded from exports. \
        Unknown keys are rejected when the file is loaded.")]
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },

    /// Manage installed package records and launcher entries
    #[command(
        long_about = "Manage installed package records and launcher entries.\n\n\
        Use package settings to change asset selection and trust for future upgrades and \
        reinstalls. Pins and executable aliases are stored per package."
    )]
    #[command(
        after_long_help = "EXAMPLE:\n  upstream package set nvim match_pattern=linux,x86_64 trust_mode=checksum"
    )]
    Package {
        #[command(subcommand)]
        action: PackageAction,
    },

    /// Inspect or remove reusable cached data
    #[command(long_about = "Inspect or remove reusable cached data.\n\n\
        Inspect disk use or clean cached updates, source checkouts, build workspaces, and \
        READMEs. Cache cleanup preserves installed packages.")]
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },

    /// Manage shell PATH hooks
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },

    /// Import config, trust keys, packages, or a profile
    #[command(long_about = "Import config, trust keys, packages, or a profile.\n\n\
        Package imports restore release and source builds from their exported references.")]
    #[command(after_long_help = "EXAMPLE:\n  upstream import profile ./profile.json")]
    Import {
        #[command(subcommand)]
        action: ImportAction,
    },

    /// Export config, trust keys, packages, or a profile
    #[command(long_about = "Export config, trust keys, packages, or a profile.\n\n\
        Exports exclude auth tokens, installed files, and caches.")]
    #[command(after_long_help = "EXAMPLE:\n  upstream export profile ./profile.json")]
    Export {
        #[command(subcommand)]
        action: ExportAction,
    },

    /// Diagnose installation and integration issues
    #[command(long_about = "Diagnose installation and integration issues.\n\n\
        Checks package files, symlinks, shell hooks, completions, desktop entries, and \
        metadata. Repairs can restore hooks, symlinks, and executable permissions, and remove \
        unused config keys.")]
    Doctor {
        /// Package names to check (all installed packages if omitted)
        names: Vec<String>,

        /// Show individual check results
        #[arg(long, default_value_t = false)]
        verbose: bool,

        /// Repair supported issues
        #[arg(long, default_value_t = false)]
        fix: bool,

        /// Print diagnostic report as JSON
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,
    },
}

impl Commands {
    pub fn requires_lock(&self) -> bool {
        match self {
            Commands::Updates { .. } | Commands::List { .. } => false,
            Commands::Info { .. } => false,
            Commands::Changelog { .. } => false,
            Commands::Docs { .. } => false,
            Commands::Doctor { fix, .. } => *fix,
            Commands::Search { .. } => false,
            Commands::Find { .. } => true,
            Commands::Hooks { action } => !matches!(action, HooksAction::Check),
            Commands::Package { action } => !matches!(action, PackageAction::Get { .. }),
            Commands::Cache { action } => {
                matches!(action, CacheAction::Clean { dry_run: false, .. })
            }
            Commands::Config { action } => !matches!(
                action,
                ConfigAction::Get { .. }
                    | ConfigAction::List
                    | ConfigAction::Edit
                    | ConfigAction::Tui
            ),
            Commands::Auth { action } => !matches!(
                action,
                AuthAction::Get { .. } | AuthAction::List | AuthAction::Edit
            ),
            Commands::Install { .. }
            | Commands::Build { .. }
            | Commands::Remove { .. }
            | Commands::Reinstall { .. }
            | Commands::Upgrade { .. }
            | Commands::Probe { .. }
            | Commands::Import { .. }
            | Commands::Export { .. } => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum CacheKind {
    Updates,
    Build,
    Source,
    Docs,
    All,
}

#[derive(Subcommand)]
pub enum CacheAction {
    /// Show known cache categories and their disk usage
    List {
        /// Print cache information as JSON
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,
    },

    /// Remove known cache categories
    Clean {
        /// Cache categories to remove (all if omitted)
        #[arg(value_enum)]
        categories: Vec<CacheKind>,

        /// Preview cache cleanup
        #[arg(short = 'n', long, default_value_t = false)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum ImportAction {
    /// Replace config.toml from an export
    #[command(long_about = "Replace config.toml from an export.\n\n\
        Validates the file against the current config schema before replacing active settings. \
        Missing keys use built-in defaults.")]
    Config {
        /// Path to an upstream config TOML file
        path: std::path::PathBuf,
    },

    /// Import trusted minisign or cosign public keys
    #[command(long_about = "Import trusted minisign or cosign public keys.\n\n\
        Merges keys into the existing trust store.")]
    Keys {
        /// Path to a minisign or cosign public key file
        path: std::path::PathBuf,
    },

    /// Install packages from an exported package list
    #[command(long_about = "Install packages from an exported package list.\n\n\
        Uses recorded tags or branches by default.")]
    Packages {
        /// Path to an upstream packages export
        path: std::path::PathBuf,

        /// Resolve fresh tags for release and tag-based build packages
        #[arg(long, default_value_t = false)]
        latest: bool,
    },

    /// Import config, keys, and packages from a profile
    #[command(long_about = "Import config, keys, and packages from a profile.\n\n\
        Applies config, merges trust keys, then installs packages from their recorded tags or \
        branches.")]
    Profile {
        /// Path to an upstream profile export
        path: std::path::PathBuf,

        /// Resolve fresh tags for release and tag-based build packages
        #[arg(long, default_value_t = false)]
        latest: bool,
    },
}

#[derive(Subcommand)]
pub enum ExportAction {
    /// Export config.toml
    #[command(long_about = "Export config.toml.\n\n\
        Provider tokens stay in auth.toml.")]
    Config {
        /// Output path for the config export
        path: std::path::PathBuf,
    },

    /// Export trusted minisign and cosign public keys
    #[command(long_about = "Export trusted minisign and cosign public keys.\n\n\
        Restore the exported key file with `upstream import keys`.")]
    Keys {
        /// Output path for the keys export
        path: std::path::PathBuf,
    },

    /// Export installed package references
    #[command(long_about = "Export installed package references.\n\n\
        Records the sources and versions needed to reinstall release and build packages.")]
    Packages {
        /// Output path for the packages export
        path: std::path::PathBuf,
    },

    /// Export config, trust keys, and package references
    #[command(long_about = "Export config, trust keys, and package references.\n\n\
        Excludes auth tokens, installed files, and caches.")]
    Profile {
        /// Output path for the profile export
        path: std::path::PathBuf,
    },
}

#[derive(Subcommand)]
pub enum HooksAction {
    /// Install shell PATH hooks and create required directories
    #[command(
        long_about = "Install shell PATH hooks and create required directories.\n\n\
        Adds Upstream’s managed bin directory to your PATH so installed tools can be run by \
        name."
    )]
    Init,

    /// Check shell PATH hooks and required directories
    #[command(long_about = "Check shell PATH hooks and required directories.\n\n\
        Run `upstream doctor --fix` to repair supported issues.")]
    Check,

    /// Remove shell PATH hooks
    #[command(long_about = "Remove shell PATH hooks.\n\n\
        Keeps installed packages and local data.")]
    Clean,
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Set configuration values
    #[command(long_about = "Set configuration values.\n\n\
        Parses values as TOML literals where possible.")]
    #[command(
        after_long_help = "EXAMPLE:\n  upstream config set download.low_threads=2 download.high_threads=4"
    )]
    Set {
        /// Assignments in key.path=value form
        #[arg(required = true)]
        keys: Vec<String>,
    },

    /// Get configuration values
    #[command(long_about = "Get configuration values.\n\n\
        Missing keys are reported individually when requesting multiple keys.")]
    Get {
        /// Keys in dot notation
        #[arg(required = true)]
        keys: Vec<String>,
    },

    /// List current configuration values
    #[command(long_about = "List current configuration values.\n\n\
        Nested keys are displayed in dot notation.")]
    List,

    /// Open config.toml in your default editor
    #[command(long_about = "Open config.toml in your default editor.\n\n\
        Uses EDITOR, then VISUAL, then a platform default. Upstream validates the edited file \
        after the editor exits successfully.")]
    Edit,

    /// Edit settings interactively in the terminal
    Tui,

    /// Reset config.toml to defaults
    #[command(long_about = "Reset config.toml to defaults.\n\n\
        Prompts before replacing configured values.")]
    Reset,
}

#[derive(Subcommand)]
pub enum AuthAction {
    /// Set provider API tokens
    #[command(long_about = "Set provider API tokens.\n\n\
        Accepts multiple assignments in one invocation.")]
    #[command(after_long_help = "EXAMPLE:\n  upstream auth set github.api_token=ghp_xxx")]
    Set {
        /// Assignments in key.path=value form
        #[arg(required = true)]
        keys: Vec<String>,
    },

    /// Get provider API tokens
    #[command(long_about = "Get provider API tokens.\n\n\
        Missing keys are reported individually when requesting multiple keys.")]
    Get {
        /// Keys in dot notation
        #[arg(required = true)]
        keys: Vec<String>,
    },

    /// List current provider API tokens
    #[command(long_about = "List current provider API tokens.\n\n\
        Keys are displayed in dot notation.")]
    List,

    /// Open auth.toml in your default editor
    #[command(long_about = "Open auth.toml in your default editor.\n\n\
        Uses EDITOR, then VISUAL, then a platform default. Upstream validates the edited file \
        after the editor exits successfully.")]
    Edit,

    /// Reset auth.toml to defaults
    #[command(long_about = "Reset auth.toml to defaults.\n\n\
        Prompts before clearing all configured provider tokens.")]
    Reset,
}

const PACKAGE_SETTINGS_HELP: &str = "Settings:\n  match_pattern           Prefer assets matching comma-separated patterns\n  exclude_pattern         Exclude assets matching comma-separated patterns\n  trust_mode              Verification mode: best-effort, checksum, signature, all, none\n  desktop_launch_options  Desktop launch command containing {}";

#[derive(Subcommand)]
pub enum PackageAction {
    /// Set package settings
    #[command(after_help = PACKAGE_SETTINGS_HELP)]
    Set {
        /// Installed package name
        name: String,

        /// Settings in key=value form
        #[arg(required = true)]
        settings: Vec<String>,
    },

    /// Show package settings
    #[command(after_help = PACKAGE_SETTINGS_HELP)]
    Get {
        /// Installed package name
        name: String,

        /// Settings to show (all if omitted)
        #[arg(value_enum, hide_possible_values = true)]
        keys: Vec<PackageSettingKey>,

        /// Print settings as JSON
        #[arg(short = 'j', long, default_value_t = false)]
        json: bool,
    },

    /// Clear package settings
    Unset {
        /// Installed package name
        name: String,

        /// Settings to clear
        #[arg(required = true, value_enum)]
        keys: Vec<PackageSettingKey>,
    },

    /// Pin a package to skip it during upgrades
    #[command(long_about = "Pin a package to skip it during upgrades.\n\n\
        The pin applies to bulk upgrades and upgrades that name the package.")]
    Pin {
        /// Installed package name
        name: String,
    },

    /// Unpin a package to allow upgrades
    #[command(long_about = "Unpin a package to allow upgrades.\n\n\
        The next upgrade uses the package’s existing release channel or source branch.")]
    Unpin {
        /// Installed package name
        name: String,
    },

    /// Rename an installed executable alias
    #[command(long_about = "Rename an installed executable alias.\n\n\
        Changes the local command name while preserving the package’s identity.")]
    #[command(after_long_help = "EXAMPLE:\n  upstream package rename nvim neovim")]
    Rename {
        /// Existing package alias
        old_name: String,

        /// New package alias
        new_name: String,
    },

    /// Add a desktop launcher entry for an installed package
    #[command(
        long_about = "Add a desktop launcher entry for an installed package.\n\n\
        Uses embedded desktop metadata and icons when available. Upstream can extract \
        AppImages to locate their launcher files."
    )]
    AddEntry {
        /// Installed package name
        name: String,
    },

    /// Remove an upstream-managed desktop launcher entry
    #[command(long_about = "Remove an upstream-managed desktop launcher entry.\n\n\
        Removes launcher icon metadata and keeps the package installed.")]
    RmEntry {
        /// Installed package name
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, clap::ValueEnum)]
pub enum PackageSettingKey {
    #[value(name = "desktop_launch_options", alias = "desktop-launch-options")]
    DesktopLaunchOptions,
    #[value(name = "match_pattern", alias = "match-pattern")]
    MatchPattern,
    #[value(name = "exclude_pattern", alias = "exclude-pattern")]
    ExcludePattern,
    #[value(name = "trust_mode", alias = "trust-mode")]
    TrustMode,
}
