---
description: Read when tools/check-pins.py warns or fails, or before you upgrade a security scanner or another tool we download by version.
---
# Pins Dependabot can't read

`tools/check-pins.py` covers the pins no manifest of Dependabot's holds: the [Swift packages in
apps/project.yml](../dependency-updates.md#swift-packages-in-appsprojectyml) and the [command-line tools we
download](#command-line-tools-we-download). For each it looks up the highest GitHub release that is no draft, no
prerelease and no suffixed tag (`-beta`), compared as numbers (WebRTC's `159.0.0`), once it is 7 days old (the same
cooldown as Dependabot's; a younger one is listed as a note with the day it's offered). A newer one is a warning
annotation on the pin's line; a network error or GitHub's rate limit is a warning too, never a failure. GitHub's
GraphQL API wants a token: CI passes the workflow's `GITHUB_TOKEN`; locally `GH_TOKEN=$(gh auth token)`.

The weekly routine that processes Dependabot's pull requests also runs
`GH_TOKEN=$(gh auth token) python3 tools/check-pins.py`, and for each warning upgrades that package or tool itself, as a
change of our own from a worktree of `origin/dev`, as its section says: the release notes read as in steps 1
and 2 of [each pull request's steps](../dependency-updates.md#processing-a-dependabot-pull-request), then steps 5 and 6.

## Command-line tools we download

Tools the workflows and scripts fetch by version, which no manifest names. `tools/check-pins.py` finds each version
where it is pinned (its `TOOLS`; one it can't find fails the check, so a tool that moves doesn't go unwatched):

| Tool | Pinned in | What it is for |
| --- | --- | --- |
| gitleaks, actionlint, osv-scanner | `.github/workflows/security.yml`: the version in the download's address, the checksum in the list under it | The security scan |
| semgrep, zizmor | The same step: `pipx install <tool>==<version>`, no checksum | The security scan |
| Codex CLI | `.github/workflows/issue-triage.yml`: `codex-version`, no checksum | Sorting new issues |

To upgrade one:

1. Read the release notes of every version in between, as in steps 1 and 2 of [those steps](../dependency-updates.md#processing-a-dependabot-pull-request).
2. Change the version and its checksum together. The checksum is the one GitHub has for the file:
   `gh api repos/<owner>/<repo>/releases/tags/<tag> --jq '.assets[] | "\(.name) \(.digest)"'`.
3. Run what uses it. The security scan runs on the pull request itself.

Not checked, so looked at by hand: the **Claude Code** in
`claude-review.yml` that only asks whether an account can sign in, and the **computer-use driver** the desktop app ships
(`packaging/cua-driver/driver.json`).
