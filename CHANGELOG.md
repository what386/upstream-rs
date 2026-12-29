# Changelog — upstream-cli

*Generated on 2026-12-29*

## 2.31.1 — 2026-12-29

### Changes

- fix nushell pipes


## 2.31.0 — 2026-12-26

### Changes

- feat: page LR between columns
- feat: code 130 on interrupt
- feat: --quiet flag
- feat: tui config editor (non-final ui expect changes)


## 2.30.0 — 2026-12-18

### Changes

- cleanup: remove unused functions/files
- cleanup: share logic where possible
- cleanup: remove duplicate temp dir
- fix: improve subprocess handling
- fix: timeout for direct http client
- fix: persist trust mode on install
- feat: ctrl-c cancelable update checks
- feat: allowlist for executable formats
- feat: bound extraction to a reasonable limit
- feat: cancellable builds for go/dotnet
- feat: zsync is now cancellable
- feat: tag glob filtering for monorepos, e.g. 'cli-*'
- feat: allow upstream to run '<pkg> completions <shell>' to generate completions if missing
- feat: support openpgp verification
- feat: add config options for color and pager output


## 2.29.3 — 2026-12-11

### Changes

- fix: check direct and scraper updates using artifact metadata
- fix: extract AppImages without execution and report progress
- perf: extract only AppImage integration files during installation


## 2.29.2 — 2026-12-11

### Changes

- fix: detect existing installs in the Windows installer
- fix: keep Windows installer failures from closing PowerShell
- fix: bundle .NET apphost dependencies
- fix: tolerate missing signature keys in best-effort mode
- fix: derive GitLab asset filenames from URLs
- fix: name Go executables for versioned module paths
- fix: reject installed packages before starting a build
- fix: correct bash and zsh completion cursors and suppress errors
- fix: preserve ANSI escapes in pager clipping
- fix: ignore headings inside fenced code in docs
- fix: use shell completion directories on macOS


## 2.29.1 — 2026-12-11

### Changes

- feat: nerf installers more
- fix: require consent before running repository build scripts
- fix: verify downloaded completions and systemd units
- fix: verify DotSlash payload sizes and digests
- fix: match checksum sidecars to the selected asset
- fix: decompress standalone .xz assets
- fix: prevent installed user units from shadowing distro units
- fix: keep tab completion from migrating the package database
- fix: include more arch markers


## 2.29.0 — 2026-12-11

### Changes

- fix: rank and persist primary executables
- fix: compare prerelease, four-part, and rolling tags
- fix: narrow lock scope and bound lock waits
- fix: allow editing and resetting invalid config
- fix: load zsh completions and honor `ZDOTDIR`
- fix: replace stale package systemd units
- BREAKING: remove `hooks purge`
- docs: trim review roadmaps and simplify recovery plan


## 2.28.3 — 2026-12-11

### Changes

- fix: keep both pattern flag spellings and filter excluded assets
- fix: use package-specific filenames for installed icons
- test: verify bulk upgrades continue after failed update checks
- test: verify a failed upgrade exits nonzero
- test: verify fresh installs create the runtime link directory
- test: verify source upgrades preserve desktop launchers
- test: verify invalid UTF-8 arguments produce a CLI error


## 2.28.2 — 2026-12-11

### Changes

- fix: continue bulk upgrades after individual update checks fail
- fix: return a nonzero status when an upgrade fails
- fix: preserve same-name directory layouts when extracting archives
- fix: initialize command links on a fresh install without hooks init
- fix: preserve desktop launchers when upgrading source-built packages
- fix: reject path-like executable aliases during rename
- fix: report non-UTF-8 arguments without panicking at startup


## 2.28.1 — 2026-12-10

### Changes

- fix: download DotSlash payloads without forge credentials
- fix: signature verification skipping digests in manifest
- fix: tar extraction writing through symlinks
- BREAKING: remove --purge option for uninstalls
- fix: scope forge API tokens to their configured origin
- fix: strip forge credentials from cross-origin download redirects
- fix: redact tokens in auth set errors and logs
- fix: return a nonzero status when any auth set assignment fails
- fix: write auth.toml with owner-only permissions from creation on Unix
- fix: reject command alias collisions before activating packages
- fix: reject occupied package destinations without replacing existing binaries
- fix: roll back only runtime links and files created by failed activations


## 2.28.0 — 2026-12-09

### Changes

- feat: enable infer subcommands
- fix: prefer embedded .exe icon on windows
- feat: add --cached option for upgrade


## 2.27.5 — 2026-12-06

### Changes

- fix: ignore appledouble filetypes on install
- fix: error rows shorten properly


## 2.27.4 — 2026-12-06

### Changes

- fix: issues with missing logs
- fix: issue with temp cleanup if zsync fails
- improve error shortening


## 2.27.3 — 2026-12-06

### Changes

- fix: try to filter out install scripts from path


## 2.27.2 — 2026-12-02

### Changes

- feat: find now supports crates-io
- fix: race in appimage extraction


## 2.27.1 — 2026-11-30

### Changes

- fix start menu indexing on windows


## 2.27.0 — 2026-11-22

### Changes

- feat: GH asset api downloads


## 2.26.0 — 2026-11-20

### Changes

- feat: `build` can store multiple output binaries
- feat: crates-io (cargo) provider


## 2.25.0 — 2026-11-19

### Changes

- BREAKING: remove history subcommand
- feat: proper logging/tracing system
- feat: reinstall now shares install's args
- BREAKING: remove legacy version migrations
- feat: customizable desktop launch options


## 2.24.1 — 2026-11-16

### Changes

- fix: recognize compressed appimages and winexes and extract before 'archive' install


## 2.24.0 — 2026-11-14

### Changes

- feat: --desktop flag now accepts true|false argument
- feat: automatic desktop detection


## 2.23.0 — 2026-11-14

### Changes

- feat: native nushell completions
- feat: nushell: structured output in pipes
- feat: .nu completion management
- compact updates --notify line
- rename synchronizing to syncing
- align progress bars for ops like upgrade
- rename 'queued' to 'waiting' in upgrade
- feat: webscraper: add timeouts and ranking improvements
- fix: exec name on windows uses exe metadata
- fix: use known folder api instead of hardcoding to roaming appdata


## 2.22.1 — 2026-11-10

### Changes

- fix: base url resolution applies automatically


## 2.22.0 — 2026-11-10

### Changes

- fix: issue where some text gets overwritten by pb redraws
- feat: allow users to select executables during install when executable bit is missing
- feat: allow packages to be selected via their commands
- feat: allow packages to be selected via url


## 2.21.2 — 2026-11-05

### Changes

- fix: if zsync is missing it silently falls back instead of warning
- fix: table formatting for updates subcommand


## 2.21.1 — 2026-11-05

### Changes

- fix: unit discovery now supports relative execsearchpaths


## 2.21.0 — 2026-11-05

### Changes

- feat: printed tables now alternate colors
- feat: appimagehub provider: search and packaging
- feat: cache available updates and add offline viewing
- feat: optional shell integration to show available updates
- feat: systemd unit integrations


## 2.20.4 — 2026-10-15

### Changes

- fix: icon manager now recognises .png files
- fix: changed name fallback to repo name instead of pkg ID


## 2.20.3 — 2026-09-26

### Changes

- fix: -v install flag no longer takes forever
- fix: pager now opens if content is too wide instead of just height


## 2.20.2 — 2026-09-22

### Changes

- fix missing desktop entry detection, and update helptext
- fix stale symlink detection


## 2.20.1 — 2026-09-21

### Changes

- fix signing issue. will implement proper keyless signing in the future


## 2.20.0 — 2026-09-20

### Changes

- feat: pager output is now horizontally scrollable
- fix: retain AppImage extraction while reading embedded desktop metadata
- BREAKING: remove rollback command as its seemingly not used much
- feat: improve scraper reliability


## 2.19.1 — 2026-09-12

### Changes

- fix: completions now use proper exec name


## 2.19.0 — 2026-09-12

### Changes

- cli: add dynamic completion support


## 2.18.3 — 2026-09-09

### Changes

- fix macOS releases with statically linked liblzma


## 2.18.2 — 2026-09-04

### High Priority

- fix: handle Windows transient replacement cleanup failures `packaging`, `windows`

### Changes

- maintenance: clean stale Windows replacement snapshots with doctor `doctor`, `packaging`


## 2.18.1 — 2026-09-04

### Changes

- fix: desktop entries now declare alias and icon path if available
- fix: icons now use primary alias instead of pkg id


## 2.18.0 — 2026-09-03

### Changes

- multi-executable discovery for archives (excludes dynamic libs)
- named ops now use friendly id (repo name) instead of executable name
- several improvements to build profiles


## 2.17.1 — 2026-08-27

### Changes

- fix: check --machine-readable/--json no longer reports pinned packages as needing updates


## 2.17.0 — 2026-08-26

### Changes

- BREAKING: remove add subcommand
- fix: signature verification now supports utf16


## 2.16.4 — 2026-08-20

### Changes

- feat: assets with installer or setup are penalized


## 2.16.3 — 2026-08-20

### Changes

- fix: table spacing
- feat: bold prompt questions
- BREAKING: remove --skip-failed flag for imports (now default)


## 2.16.1 — 2026-08-12

### Changes

- fix: issue where old packages.json file would try to deserialize and fail


## 2.16.0 — 2026-08-11

### High Priority

- fix: ctrl-c is respected during downloads

### Changes

- BREAKING: remove macos dmg/.app support
- feat: better upgrade/install service, less prone to issues
- feat: option to disable rollback creation
- feat: change rollback algo to zst for speed
- ui: reinstall now has consistent cli like upgrade/install


## 2.15.5 — 2026-08-06

### Changes

- behavior: centralize and harden Windows PATH registry management `windows`, `path`, `correctness`
- feat: add a Windows repair script for legacy installs `windows`, `repair`
- fix: retry Windows executable renames during package upgrades `windows`, `upgrade`


## 2.15.4 — 2026-08-04

### Changes

- Verify bootstrap downloads with published SHA-256 checksums
- Reject unsupported bootstrap architectures before downloading.
- Support UTF-16 LE/BE checksum manifests.
- Complete the existing registry trust-policy item using commit


## 2.15.3 — 2026-07-30

### Changes

- Harden package replacement transactions `packaging`, `correctness` ([`e53a199`])
- Make package rename transactional `package`, `correctness` ([`892fa74`])
- Centralize new package name resolution `cli`, `ux` ([`78e8044`])
- Reuse package import validation `import`, `cleanup` ([`91148f8`])
- Remove registry binary name guard `registry`, `cleanup` ([`b388371`])


## 2.15.2 — 2026-07-23

### Changes

- fix .desktop name override (prefer existing)
- fix: remove old fetch behavior that required package name for add


## 2.15.0 — 2026-07-22

### Changes

- history subcommand improvements
- behavior: os scoring now adds points
- feat: datetime versioning support
- feat: package registry (access using `add` subcommand)


## 2.14.0 — 2026-07-18

### Changes

- feat: package settings table (only stores trust mode for now)
- feat: history subcommand
- behavior: better logging
- more consistent dry run behavior
- feat: failed items in bulk operations now return nonzero exit code
- CTRL-C support (first is graceful, next kills immediately)


## 2.13.0 — 2026-07-17

### Changes

- move default config dir to .upstream/ (old path still works)
- feat: checksums now have progress callbacks
- feat: ndjson logfile for audit/debugging/history
- feat: import UI update (now more like upgrade)


## 2.12.1 — 2026-07-09

### Changes

- make package name universal key in db
- perf: reduce refetching of package patterns


## 2.12.0 — 2026-07-09

### Changes

- behavior: auth is now stored in its own file seperate from config.toml
- feat: --no-pager flag
- feat: auth subcommand
- BREAKING: verify is no longer a subcommand for 'config' nor 'auth'. foreign keys are rejected on config load
- feat: path files are now generated from package db


## 2.11.0 — 2026-07-06

### Changes

- BREAKING: move 'stateful' directories to state/


## 2.10.4 — 2026-07-02

### Changes

- feat: better filesize estimates
- behavior: upgrade now upserts package on complete instead of flushing at end


## 2.10.1 — 2026-06-29

### Changes

- remove no longer creates rollback artifacts
- make appimages win more on linux
- fix bug where failed upgrades would not rollback successfully
- fix: probe now uses progress bar for downloads
- probe now checks if packagename is taken


## 2.10.0 — 2026-06-27

### Changes

- bug: fix migration issues if db is created early
- feat: zsync support for updates
- feat: config options for check/upgrade concurrency
- feat: asset selection improvements


## 2.9.0 — 2026-06-27

### Changes

- support dotslash json entries (read as metadata, not shell out to dotslash)
- add alias 'uninstall' for 'remove'
- feat: add median size filtering for assets to try and avoid installing weird files
- feat: split list and info. allow substring matching on both
- change default compression level to `low` for rollbacks
- add `--for <tag>` to changelog
- docs: update helptext


## 2.8.1 — 2026-06-26

### Changes

- bug: fix issue where version tags like 'rust-v1.2.3' would be reconstructed as 'v1.2.3'. now uses a template system.
- behavior: remove completion file caching
- behavior: doctor fix no longer shows normal doctor path


## 2.8.0 — 2026-06-25

### Changes

- behavior: throttle upgrade pb to 100ms (has parity with install)
- feat: improve import/export cli and behavior
- script: make install script aware of existing .upstream directory


## 2.7.0 — 2026-06-24

### Changes

- feat: new package op 'add-entry'/'rm-entry' to (re)generate or remove desktop integrations
- bug: make cmake artifact discovery check common output dirs and fallback to name matching to avoid shenanigans


## 2.6.0 — 2026-06-22

### Changes

- BREAKING: rollback is now names-only. transactions are no longer recorded. CLI shape reverted.
- BREAKING: remove 'metadata' storage and pin reason
- BREAKING: make migrate a flag in doctor instead of its own subcommand
- feat: improve list <package> UI
- feat: add install type and commit hash to list
- internal: move packages.json into a SQL db


## 2.5.0 — 2026-06-22

### Changes

- Clarify provider rate-limit errors `cli`, `errors`
- Compact upgrade check error output `cli`, `output`
- Fix single-package remove spinner text `cli`, `remove`
- feat: doctor now checks if api token is working
- docs: steps for setting up api keys
- feat: rollback prune now has a total progress callback
- feat: `docs` subcommand to parse READMEs for users
- feat: run README markdown output through glow when available


## 2.4.1 — 2026-06-21

### Changes

- Fix probe auto filetype discovery to show all compatible installable asset kinds `probe`, `filetype`, `bug`


## 2.4.0 — 2026-06-21

### High Priority

- Implement interactive probe asset selection and install flow `probe`, `installer`
- Persist probe-generated match and exclude patterns for selected assets `probe`, `patterns`
- Move provider asset matching into table-based pattern matcher `providers`, `patterns`


## 2.3.0 — 2026-06-19

### Changes

- BREAKING: move trusted keys out of config and into metadata/trust.json
- feat: migration manifest storage (does nothing for now) `migration`, `storage`
- fix: hooks check colors render properly `hooks`, `output`


## 2.2.0 — 2026-06-18

### Changes

- feat: upgrade confirm option to press `c` in prompt to see changelog from installed to latest `upgrade`, `changelog`, `ux`
- feat: latest and current special case tags for changelog subcommand `changelog`, `cli`
- feat: parallel ranged downloads for large assets `downloads`, `performance`
- feat: computed changelog release pagination stops at installed version `changelog`, `providers`, `performance`
- feat: configurable parallel download worker thresholds `downloads`, `config`, `performance`
- docs: document changelog endpoint keywords and download thresholds `docs`, `changelog`, `downloads`


## 2.1.0 — 2026-06-14

### Changes

- feat: make rollback have subcommands
- fix stale wording in helptext


## 2.0.0 — 2026-06-14

### Changes

- feat: upstream find subcommand (interactive search)
- BREAKING: swap positions of repo and name in install-like commands
- feat: package name is now inferrable for git sources (uses repo name)
- BREAKING: refactor upstream paths
- feat: rollback artifact compression
- feat: support to store multiple rollback artifacts
- feat: rollback with no args now undoes the last operation
- feat: build command now caches git repos to take advantage of partial rebuilds
- feat: upgrade/install history


## 1.19.0 — 2026-06-13

### High Priority

- breaking: REMOVE support for legacy package file format `breaking`, `storage`, `cleanup`

### Changes

- nushell support `feature`, `shell`, `nushell`
- fix install script coloring on windows `bug`, `installer`, `windows`
- update shell detection behavior to use /etc/shells `feature`, `shell`, `integration`
- feat: json mode for update checks `feature`, `json`, `upgrade`
- feat: json mode for probe / search `feature`, `json`, `probe`, `search`
- harden https scraper `bug`, `scraper`, `http`
- fix custom domains for gitlab + gitea autodetection `bug`, `discovery`, `gitlab`, `gitea`


## 1.18.4 — 2026-06-11

### High Priority

- Make desktop-entry install failures roll back installed files and links `bug`, `install`, `desktop`, `transactions`
- Make desktop restoration failures during upgrade roll back consistently `bug`, `upgrade`, `desktop`, `rollback`

### Changes

- remove secret redaction in config list
- Remove build --build-output override `build`, `cli`
- Fix README command and installer script drift `docs`, `cli`, `installer`
- dynamic table sizing based on package names


## 1.18.1 — 2026-06-09

### Changes

- support 7zip format


## 1.18.0 — 2026-06-09

### Changes

- add autorun of build/install scripts as fallback
- Implement pager for long command outputs


## 1.17.1 — 2026-05-29

### Changes

- refactor output formatter
- make list show package count in top element


## 1.17.0 — 2026-05-29

### Changes

- make rollback a continous callback instead of multiple printlines
- fix prompting for nonexistant packages in rollback
- force flag for uninstall
- remove set-key, get-key, metadata from package subcommand
- near-complete CLI update to modernize output


## 1.16.3 — 2026-05-28

### Changes

- bug: fix test failures on windows


## 1.16.2 — 2026-05-28

### Changes

- feat: fix asset detection for weird nested archives (e.g. broot)


## 1.16.1 — 2026-05-27

### Changes

- feat: disk space free/used estimates
- feat: confirmations for destructive actions


## 1.16.0 — 2026-05-27

### Changes

- changelog subcommand
- feat: install detected autocompletion scripts to shells
- remove 'rate limit' key from cfg


## 1.15.2 — 2026-05-14

### Changes

- bug: sometimes harmless relative paths would be rejected in decompression 'e.g: ../README.md'


## 1.15.1 — 2026-05-11

### Changes

- behavior: make icon matching more consistent


## 1.15.0 — 2026-05-09

### Changes

- feat: `search` subcommand that can search providers for keywords


## 1.14.2 — 2026-05-09

### Changes

- bug: fix checksum signatures applying to binaries
- bug: fix cosign not actually applying checksums to blobs (??)
- feat: update fish paths.sh line


## 1.14.1 — 2026-05-06

### Changes

- feat: package rollbacks for upgrade/reinstall/remove
- bug: fix rollback 'stealing' deletion from remove and throwing an error


## 1.14.0 — 2026-05-06

### Changes

- feat: package rollbacks for upgrade/reinstall/remove


## 1.13.1 — 2026-05-06

### Changes

- behavior/bug: Archives can now contain symlinks/hardlinks


## 1.13.0 — 2026-05-04

### Changes

- feat: dry run for install ops
- feat: dry run for upgrade/reinstall ops
- feat: dry run for remove op


## 1.12.0 — 2026-05-01

### High Priority

- feat: doctor --fix repairs symlink/PATH/executable metadata `feature`, `doctor`, `ux`
- behavior: versioned packages.json with legacy-array compatibility `behavior`, `storage`, `compat`
- feat: package pin --reason with sidecar metadata file `feature`, `package`, `metadata`

### Changes

- feat: arbitrarily nested executable detection, e.g: 'root/projectname/x86_64/program' ([`169ba1d`])
- behavior: remove interactive confirmation from import command ([`193cae2`])
- feat: list --json outputs package metadata (single/all) `feature`, `list`, `cli`
- behavior: start versioning package file


## 1.11.1 — 2026-05-01

### Changes

- feat: include commit hash in long --version
- feat: atomic writes for packages.json
- feat: atomic writes for config.toml
- feat: atomic writes for shell integration


## 1.11.0 — 2026-04-30

### Changes

- feat: replace --ignore-checksums with --trust policy modes and wire signature checks `feature`, `security`, `cli`
- feat: add trusted minisign key helpers in config model/storage `feature`, `security`
- feat: extend import with keys/manifest/snapshot autodetection plus --as and --yes `feature`, `cli`
- feat: switch manifest import to metadata-only with conflict skip/warn behavior `feature`, `cli`


## 1.10.0 — 2026-04-29

### Changes

- feat: track branch build updates by commit hash in upgrade/check `feature`, `cli`
- feat: make build --tag and --branch mutually exclusive `feature`, `cli`
- feat: add --branch option to build command `feature`, `cli`


## 1.9.0 — 2026-04-29

### Changes

- feat: add more profiles for `build` feature


## 1.8.0 — 2026-04-28

### Changes

- feat: add `reinstall` command
- feat: add `build` command that builds packages from source code


## 1.7.0 — 2026-04-28

### Changes

- bug: fix potential orphaned entries in PATHS file
- feat: rename `init` to `hooks`. Add subcommands to hooks: init, clean, purge, check
- feat: improve wording in help text


## 1.6.2 — 2026-04-24

### Changes

- bug: fix builds/warnings on windows


## 1.6.1 — 2026-04-24

### Changes

- bug: fix pid implementation on windows+macos
- feat: lockfiles now only care about pid (not time)


## 1.6.0 — 2026-04-21

### Changes

- feat: `package remove` for forcing package deletions
- feat: `doctor` checks for orphaned installed directories/files ([`408163a`])


## 1.5.5 — 2026-04-20

### Changes

- feat: Readd Zstandard support ([`972f514`])


## 1.5.4 — 2026-04-17

### Changes

- bug: fix build error on macos


## 1.5.3 — 2026-04-17

### Changes

- behavior: config reads no longer autocreates config file


## 1.5.2 — 2026-04-10

### High Priority

- Fix snapshot import to avoid destructive pre-delete and guarantee rollback `bug`, `data-loss`
- Harden archive extraction against path traversal/zip-slip writes `bug`, `security`, `data-loss`

### Changes

- Fix lock stale-recovery policy so active long-running operations are never stolen `bug`, `reliability`
- Replace runtime unwrap panic paths with actionable errors `bug`, `reliability`
- Use per-package provider base_url in upgrade/import paths `bug`, `reliability`

### Minor Changes

- Make filename marker parsing Unicode-safe (no byte/char index mismatch) `bug`, `reliability`


## 1.5.0 — 2026-04-05

### Changes

- let read-only operations ignore lockfile
- Instead of failing, lockfiles block until lock is aquired


## 1.4.6 — 2026-04-01

### Changes

- fix issue where 'matrix' formats for checksums would fail to parse


## 1.4.5 — 2026-02-26

### High Priority

- Improve doctor to detect dangling symlinks and report broken symlink targets explicitly `bug`, `cli`, `ux`
- Fix release automation to commit changelog before tagging and harden notes extraction `bug`, `release`, `ci`

### Changes

- Revert publish script tag normalization and use provided version argument directly `bug`, `release`


## 1.4.4 — 2026-02-25

### High Priority

- Fix symlink recreation during upgrade rollback when previous link is dangling `bug`, `cli`


## 1.4.3 — 2026-02-24

### Changes

- Improve cross-platform handling for Windows installers and macOS app bundles `feature`, `platform`, `investigating`
- Improve cross-platform handling for Windows installers and macOS app bundles `feature`, `platform`, `investigating`


## 1.4.1 — 2026-02-23

### High Priority

- Add --ignore-checksums flag for install and upgrade to skip checksum verification `feature`, `cli`, `security`


## 1.4.0 — 2026-02-21

### High Priority

- Add lockfile to prevent concurrent mutating operations `bug`, `reliability`, `ops`
- Add package rename command `feature`, `cli`
- Add import --skip-failed mode `feature`, `reliability`

### Changes

- Refactor lock storage to acquire from Commands at dispatch start `refactor`, `reliability`
- Move CLI command label Display impls into application/cli/labels.rs `refactor`, `cli`
- Add init --check mode `feature`, `cli`
- Add non-intrusive unit tests for CLI flags, metadata rename, init checks, import detection, and package storage `test`, `reliability`


## 1.3.2 — 2026-02-21

### High Priority

- Fix cross-device (EXDEV) install moves from /tmp to ~/.upstream `bug`, `platform`


## 1.2.1 — 2026-02-14

### High Priority

- Add verify and doctor commands for install integrity and system diagnostics `feature`, `ops`

### Changes

- Add conditional HTTP checks with ETag/Last-Modified to speed update scans `feature`, `http`, `performance`
- Generate and ship shell completions with synchronized CLI docs `feature`, `docs`


## 1.0.4 — 2026-02-07

### High Priority

- Fix GitHub latest-release JSON parsing when fields are null `bug`


## 1.0.3 — 2026-02-06

### Changes

- fallback for missing icon? maybe include a default icon when lookup fails `feature`


## 1.0.2 — 2026-02-06

### High Priority

- fix archives not respecting the name argument


## 1.0.0 — 2026-02-03

### High Priority

- extract appimages for icons `feature`, `bugfix` ([`d5a89fc`])

### Minor Changes

- fix resolved filetype callback to use proper display function `bugfix` ([`eb8e608`])
- add appimage embedded .desktop file extraction `feature` ([`0cc8ded`])


## 0.9.0 — 2026-02-03

### Changes

- add export/import for packages `feature` ([`51c4cb0`])

### Minor Changes

- consider removing dead functions `cleanup` ([`7669a1a`])


