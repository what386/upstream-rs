# TODO — upstream-cli

@created: 2026-01-31
@modified: 2026-12-10


## Tasks

- [ ] feat: add macOS desktop launcher support (low) #desktop #macos
      @created 2026-09-19 16:51

- [ ] feat: add tracked type with manifests that preserves untracked files #packaging
      @created 2026-09-19 17:12


## Completed

- [x] fix: download DotSlash payloads without forge credentials
      @created 2026-12-10 20:55
      @completed 2026-12-10 20:56

- [x] fix: signature verification skipping digests in manifest
      @created 2026-12-10 20:55
      @completed 2026-12-10 20:56

- [x] fix: tar extraction writing through symlinks
      @created 2026-12-10 20:54
      @completed 2026-12-10 20:56

- [x] BREAKING: remove --purge option for uninstalls
      @created 2026-12-10 21:00
      @completed 2026-12-10 21:00

- [x] fix: scope forge API tokens to their configured origin
      @created 2026-12-10 22:26
      @completed 2026-12-10 22:26

- [x] fix: strip forge credentials from cross-origin download redirects
      @created 2026-12-10 22:26
      @completed 2026-12-10 22:26

- [x] fix: redact tokens in auth set errors and logs
      @created 2026-12-10 22:26
      @completed 2026-12-10 22:26

- [x] fix: return a nonzero status when any auth set assignment fails
      @created 2026-12-10 22:26
      @completed 2026-12-10 22:26

- [x] fix: write auth.toml with owner-only permissions from creation on Unix
      @created 2026-12-10 22:26
      @completed 2026-12-10 22:26

- [x] fix: reject command alias collisions before activating packages
      @created 2026-12-10 23:23
      @completed 2026-12-10 23:23

- [x] fix: reject occupied package destinations without replacing existing binaries
      @created 2026-12-10 23:23
      @completed 2026-12-10 23:23

- [x] fix: roll back only runtime links and files created by failed activations
      @created 2026-12-10 23:23
      @completed 2026-12-10 23:23
