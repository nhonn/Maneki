---
description: Read when you ask what a pull request into `dev` goes through until it merges, which jobs run, and who decides each step.
---

# Pull request loops

How a pull request into `dev` goes from open to merged: reviews round after round, one push a round, until no real finding is left, then the walk again when the fixes changed code, the docs, and the merge. This page is the model. The [after-code-change](after-code-change.md) workflow, its [Codex skill](../../.agents/skills/after-code-change/SKILL.md), the merge gate (`tools/pr-gate.py`) and the CI workflows implement it as written here. A release pull request into `main` also runs the macOS jobs ([GitHub releases](development/releases.md#github-releases)).

```mermaid
flowchart TD
    open([Pull request opened or pushed]) --> reviewers
    subgraph inner [Review, any number of rounds]
        reviewers["Greptile reads the head, Claude and Codex the opening one;<br/>CI builds and lints"] --> wait["Wait until every check and reviewer<br/>has reported on this head"]
        wait --> found{"Real finding or<br/>red check open?"}
        found -- yes --> fix["Fix all of them, push once"]
        fix --> reviewers
    end
    found -- no --> walk["Walk the changed flows again<br/>(when the review fixes changed code), docs"]
    walk -- "a commit from either" --> reviewers
    walk -- "nothing new" --> merge([Merge, pinned to that head])
```

## Contents

- [The review loop](#the-review-loop)
- [Which jobs run](#which-jobs-run)
- [Claude reviews once, when the pull request opens](#claude-reviews-once-when-the-pull-request-opens)
- [Who decides each step](#who-decides-each-step)

## The review loop

Any number of rounds, no cap. Each round:

1. **The reviewers read the head**: Greptile each one, Claude and Codex the one the pull request opened with ([the reviewers](after-code-change/reviewers.md#the-reviewers); [why Claude reads it once](#claude-reviews-once-when-the-pull-request-opens)), and CI builds and lints it ([which jobs run](#which-jobs-run)).
2. **Wait until all of them are in** on this head: `python3 tools/pr-gate.py <n> --watch --approve-ci <sha>` settles only then. One call waits 4 minutes at most, shorter than a step's prompt cache lives, and is run again as its line says ([waiting for CI](clean-code/waiting.md#waiting-for-ci)); a build here is waited for the same way, with `tools/run-long.py`.
3. **Fix every real finding and red check together, then push once** ([one push a round](#one-push-a-round)), each finding answered in its thread.

It ends when no reviewer has an open real finding and every check is green. Then the changed flows are walked again, when the review fixes changed code, and the docs are brought up to date; a commit from either is a new head and goes through the loop, which settles at once when nothing in it is new. It stops unmerged only on a finding that needs the user, a real one the writer can't fix, or rounds that change nothing on the same commit.

**Old heads never count**: the gate reads only the pull request's head, and the merge is pinned to the head the gate passed.

### One push a round

Every push to a pull request cancels its CI runs still in progress and starts Greptile again, so a fix pushed before every check is in throws those runs away: pull request #1352 lost three runs of about 21 minutes that way. Wait until every check and reviewer has reported, then push the round's fixes together.

## Which jobs run

On a pull request into `dev`, on every push, each only when it touches the job's paths:

| Job | What it does |
|---|---|
| `Repository lint`, `Repository checks`, `Security scan`, `PR validation` | The repository's own rules, media and store notes, the scanners, the description |
| `Release desktop` | Desktop typecheck, lint, interface catalogs and builds |
| `UI screenshots` | The desktop's main screens before and after; a difference fails nothing ([how](ui-screenshots.md)) |
| `codync-cloud` | The Workers' typecheck and dry-run builds |
| `codync-host` | Formatting and clippy on Linux, clippy on Windows |
| `Linux screen helper` | The Linux screen helper's lint and build |
| Greptile | Every push |
| Codex, `Claude review` | The opening only |

No job runs a test ([why](walking-a-change.md)). What only a release pull request runs: [macOS only on release pull requests](ci-jobs.md#macos-only-on-release-pull-requests).

## Claude reviews once, when the pull request opens

**Decision (2026-12-25, the maintainer): Claude reviews a pull request once, when it opens, as Codex does: and no later push.** There is no exception while Greptile is out of credits. It replaces the decision of 2026-12-24 (at the opening and once more before the merge).

**Why.** From 12-17 to 12-24 Claude posted 696 reviews on 266 pull requests. The 266 opening ones gave 39 findings that were then fixed (25 P1, 13 P2, 1 pre-existing); the 430 later ones, which posted P1s only, gave 10. That is about 2% of the later reviews.

| Event | What happens |
|---|---|
| Opened, or a draft marked ready | Claude reviews the whole diff |
| Opened as a light change | No review. If a later push makes it more than light, that push gets the one review, of the whole diff |
| A push, reopened, marked ready again, after its review | Nothing: a job of a few seconds that finds the pull request reviewed |
| The review couldn't be made (no usable token, or its run failed) | The pull request gets the comment `Claude did not review …`, nothing is held, and [the local reviewer](after-code-change/reviewers.md#the-local-reviewer) reads the change. A push doesn't try again; running that run again, or closing and reopening the pull request, does |
| The answer couldn't be posted (it was empty or held something shaped like a credential, or GitHub refused the post) | Only the red `post` job says so, and it holds the merge: there is no comment, so the local reviewer isn't started. The next push tries the review again, and may repeat a thread that was already posted (they are matched per commit) |

One run per pull request at a time, so a push made while the review runs waits for it and then finds it posted.

**The trade-off.** Code pushed after the opening is read by Greptile, on each push, and by no other cloud reviewer. While Greptile is [out of credits](clean-code/pull-requests.md#when-greptile-is-out-of-credits), no cloud reviewer reads it at all: only [the local reviewer](after-code-change/reviewers.md#the-local-reviewer) does, once, and only when the pull request touches a sensitive path, a bot opened it or Claude's review couldn't be made. What is pushed after that read merges on the build, the lint and the walk alone. The cost is known: 4 of the 10 findings above, all P1, came after Greptile ran out on 12-20.

## Who decides each step

Each step is decided by a script or a CI job reading the head's state, never by an agent's judgment:

| Step | Decided by |
|---|---|
| The reviews are settled, and the pull request may merge | `tools/pr-gate.py` (`decide()`, exit 0): every check passed on the head, Greptile scored that head at its `min_score` or higher (or is [out of credits](clean-code/pull-requests.md#when-greptile-is-out-of-credits) where the gate allows that), Codex reported, it opens into `dev` and did when its checks started (`base_problem`), every reviewer's finding answered and its thread resolved, no conflict, a valid title |
| Claude reviews the pull request or not | `.github/workflows/claude-review.yml`: its *See whether this pull request had its review* step, from what it said there before, then the [tier](after-code-change/tiers.md) |
| The merge | `tools/pr-gate.py` exit 0 on the head, then `gh pr merge --match-head-commit <sha>` |

The gate is `tools/pr-gate.py`: the repository's ruleset requires no status check (it blocks force pushes and deleting `dev` and `main`).
