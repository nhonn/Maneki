---
description: Read when you ask what CI runs on a pull request and why.
---

# Pre-commit checks, and what CI runs

## Pre-commit checks

There are no git hooks and no Claude Code hooks: nothing runs on a commit or a push. CI runs clippy, lint and builds on the pull request, and [no tests](../walking-a-change.md). Locally, build and lint only what you're changing. Each part has its workflow in `.github/workflows/`, picked by the paths the PR touches:

- `host.yml` (formatting, clippy), `release-desktop.yml` (desktop typecheck and lint, the [interface catalogs'](../localization.md#what-is-checked) among them, and the installers), `cloud.yml` (cloud, relay, private-relay, discord), `screen-linux.yml`. `host.yml` and `release-desktop.yml` also run for changes to the interface catalogs (`apps/ios/Kit/Sources/CodyncKit/Resources/Languages/`) and What's new announcements (`apps/ios/Kit/Sources/CodyncUI/Resources/Announcements/`).
- On every PR: `repo-lint.yml`, `repo-checks.yml` (media outside the asset folders, the user manual, and on a PR into `main` the [length of the store notes](phone-releases.md#store-notes)) and `security.yml` (the [security scanners](../security-check.md#tools) on what the PR adds).
- Only on the release PR into `main`: `kit.yml` (SwiftLint, the [package plugin check](../dependency-updates.md#package-plugins) and the iPhone package's build), which `tools/pr-gate.py` requires there, `screen-macos.yml` and `speech-macos.yml` ([macOS only on release PRs](../ci-jobs.md#macos-only-on-release-pull-requests)).

The desktop installers are built only when a PR touches what they're made from (`src/main`, `src/preload`, `src/shared`, build config, tools, resources, dependencies, `apps/shared/Config`, `apps/screen-macos`, `packaging/`) or targets `main`; every desktop PR still typechecks and lints.

Pull requests only restore the Rust cache: `rust-cache.yml` saves it on `dev` when `host/Cargo.lock`, a `Cargo.toml` or the toolchain changes, so every PR into `dev` starts from `dev`'s dependencies instead of filling the repository's 10 GB cache limit with its own copy (rust-cache saves nothing while its key exists; after GitHub evicts a cache unread for 7 days, `gh workflow run rust-cache.yml --ref dev` saves it again). A release PR into `main` can't read `dev`'s: it reads the one saved on `main`. Superseded runs of the same PR are cancelled.

CI doesn't use sccache. Measured against rust-cache restored from `dev` (PR #759, December 2026), sccache on
the GitHub Actions cache (`SCCACHE_GHA_ENABLED`, `RUSTC_WRAPPER=sccache`) was slower on every build of the re-run
after one fill run, which the cache service's write rate limit had left about half filled: the host tests' clippy
and test build 490 s against 178 s on Ubuntu and 627 s against 412 s on Windows, the desktop e2e host 626 s
against 351 s on macOS, at 45–58% hit rates (31–72% with rust-cache as well). `codync-host` and its integration
tests are binaries, which sccache never caches, so it could only stand in for the dependencies rust-cache already
restores in one download; each crate is its own cache entry instead (about 850–1,850 compiles per job, hundreds of
writes per job refused by the rate limit, about 2,500 entries left after two runs in the repository's 10 GB), and
setting `RUSTC_WRAPPER` changes rust-cache's key, so the two don't combine without saving `dev`'s caches with
sccache on too. CI sets no wrapper, so a local sccache (`RUSTC_WRAPPER` in your own shell or
`~/.cargo/config.toml`) is untouched by it; locally sccache serves the third-party crates as is, and the workspace
crates compile incrementally and miss it, which turning off costs more than it saves.
