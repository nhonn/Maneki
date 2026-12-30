---
description: Read when a red check looks like a download's fault, you ask why a macOS job didn't run, or before you change a schedule.
---

# CI jobs: on a pull request, and at night

CI builds, lints and packages; it runs no tests ([why](walking-a-change.md)). Which jobs a pull request gets: [pull request loops](pr-loops.md#which-jobs-run).

## Downloads and reruns

A job whose first failed step only downloads or installs, or whose annotations say a download failed, is infrastructure: `tools/pr-gate.py` lists it in `infra_failing`, and that is the one failure a rerun (`gh run rerun --job <job>`, the job `infra_failing` gives) may clear.

Every other red job, a lost runner included, is a real failure: its root cause is fixed, or shown to fail on `dev` too, never rerun to green. A rerun hides an attempt's failures from the pull request's checks, so the gate also lists them in `earlier_failures` with their kind.

A check cancelled because a newer run took its place (a pull request opened, then edited, starts two) holds nothing once the same check has succeeded in that newer run on the same head, or was skipped there and the whole run succeeded (a skipped check alone holds nothing either); any other cancelled check still counts as failed, and a newer success never covers a failure. The exceptions are *PR validation* ([what it checks](issue-pr-review.md)) and *Repository lint* (its lines in the description, [`Manual:`](user-docs.md#the-check) and [`Size:`](after-code-change/splitting.md#when-it-cant-be-split)), `READS_TEXT` in `tools/pr-gate.py`: they read the pull request's title and description, so their newest run on the head is the one that counts, over an older failure too.

## macOS only on release pull requests

macOS runners are scarce (five at once, queues of an hour or more) and [after-code-change](after-code-change.md) already walks a change on a Mac, so a pull request into `dev` runs Linux and Windows jobs only. A release pull request into `main` ([GitHub releases](development/releases.md#github-releases)) runs everything, macOS included, so a macOS build error may show only there. What a pull request into `dev` doesn't run:

- `kit.yml` (the iPhone package's build), `screen-macos.yml` (the macOS screen helper) and `speech-macos.yml` (Apple's [speech](../features/on-device-speech/checking.md)): their `pull_request` trigger names `branches: [main]`.
- `host.yml`: clippy adds `macos-latest` only when the base is `main`. The `build` job (tags and `dev` pushes) is unchanged.
- `rust-cache.yml`: the macOS cache is saved only on `main`, the one release pull requests read.
- `release-desktop.yml`: the `macos` job (signing and notarizing the Mac app) runs on tags, manual runs and release pull requests.

A pull request into `dev` has no macOS checks in its rollup; `tools/pr-gate.py` requires the iPhone's build into `main` (`RELEASE_CHECKS`).

## The nightly run

GitHub starts a schedule only from the default branch, `main`, and runs `main`'s copy of the workflow. So `ui-screenshots-nightly.yml` (19:00 UTC), the same file on both branches, calls `dev`'s workflow on `dev`'s code and draws the [iPhone's pictures](ui-screenshots.md#the-iphone). It grants every permission the called jobs ask for, or GitHub refuses the run at startup. GitHub really starts a schedule three to five hours late.
