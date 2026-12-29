---
description: Read when you ask which tier a change gets, or how a flow that couldn't be walked is reported.
---

# Tiers

`tools/after-code-change/plan.mjs` picks the tier from the diff by fixed rules, so no agent argues itself into more or less.

```sh
node tools/after-code-change/plan.mjs                       # this worktree against origin/dev
node tools/after-code-change/plan.mjs --base <ref> --tier standard   # force a tier
node tools/after-code-change/plan.mjs --at-least standard   # raise a lower tier, never lower one
node tools/after-code-change/plan.mjs --dir <worktree>      # another worktree
node tools/after-code-change/plan.mjs --commit <sha>        # replay a past commit: its own diff
```

The diff is the worktree's change since its fork point (`git merge-base <base> HEAD`, committed and uncommitted, plus untracked files), so commits others push to `dev` meanwhile never count.

| Tier | When | Local reviewer's subagents | Walked on this computer |
| --- | --- | --- | --- |
| **light** | Only paths that never run (docs, CI, `.claude/`, `.agents/`, `.githooks/`, lint settings, `web/`; Markdown under `host/src`, `host/crates` or an app's `src/` is code), a version bump alone, or at most 40 changed lines in at most 3 files of one area | none | The changed flows; nothing for paths that never run in an app, `tools/` or the Cloudflare Workers |
| **standard** | Everything else that isn't full | up to 2 | The changed flows |
| **full** | Packaging (`packaging/`, `apps/project.yml`, the desktop's `package.json`, `electron-builder*`, `native/`, `resources/`), the desktop main process and preload, platform code (`host/src/service/`, `host/src/screen/`, `crates/computer/`, `crates/screen-protocol/`, `crates/agent/src/shell.rs`, `apps/screen-*`, `apps/speech-apple/`), or the wire every client speaks (`RULES` in the script lists its files) | up to 4 | The changed flows, on Linux and Windows too for packaging, the main process and platform code (not `apps/speech-apple/`), or when full was asked for; and the packaged app, system permissions and computer use where the change touches them |

"This computer" decides the devices too (the plan's `e2e.phone` and `e2e.desktop`): [which app on which computer](../walking-a-change.md#which-app-on-which-computer).

The tier is the most subagents the local reviewer may start; it decides how many, and none is fine. They only read and report (`claude -p --tools "Read,Grep,Glob"`, since a workflow's agent can't start one any other way), and never run on Fable.

A file of `tools/bump-version.py`'s whose changed lines are all its version line doesn't count: a version bump never makes a change full.

**Keeping it right.** Change `RULES` in the script when a new directory appears whose changes need a different tier. Replay a past commit with `node tools/after-code-change/plan.mjs --commit <sha>` to see what it would have picked.

A flow this computer can't show (one that needs a permission or a device it lacks) is reported as `not_run` with that reason. A failure the change didn't cause is `preexisting` on one piece of evidence: the same symptom in an app built from `dev` that already runs, or in code the change left alone.
