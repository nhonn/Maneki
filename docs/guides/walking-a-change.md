---
description: Read before you walk a change in the apps, when you ask which app and phone this computer covers, whether a run may show a window, or whether a real coding agent may be used.
---

# Walking a change

The repository has no automated tests: no unit, integration or end-to-end suite, here or in CI. **Decision (2026-12-29, the maintainer): every test, its fixtures and the CI jobs that ran them were removed, and releases ship without one.** What stands between a change and its users is the build, the lint, the reviewers and the walk this page describes, so a change is not done until its changed flows were walked on the real apps.

## Contents

- [What a walk is](#what-a-walk-is)
- [Which app on which computer](#which-app-on-which-computer)
- [The desktop](#the-desktop)
- [The iPhone](#the-iphone)
- [Headless by default](#headless-by-default)
- [What Computer Use covers](#what-computer-use-covers)
- [Agents on this computer](#agents-on-this-computer)
- [What a real agent on a sandbox reaches](#what-a-real-agent-on-a-sandbox-reaches)

## What a walk is

- Stop the old build of that variant, build the new one, and do in the app what a user does: a fix's reproduction, each acceptance criterion of a feature.
- Walk each changed flow once, until it clearly passes or fails, and keep what shows it: a screenshot, or a command with its output ([evidence](after-code-change.md#evidence)).
- A flow the change broke is fixed at its root cause and walked again.
- Report every flow that could not be walked, and why. Never write it down as passed.
- A change that reaches no app (`tools/`, a Worker, the site) is checked by running what it changed.

How much is walked follows the change's [tier](after-code-change/tiers.md).

## Which app on which computer

| Developed on | Phone | Desktop |
| --- | --- | --- |
| macOS | iPhone simulator | macOS app |
| Linux | none | Linux app |
| Windows | none | Windows app |

`tools/after-code-change/plan.mjs` says which (`e2e.phone`, `e2e.desktop`). Platform code, packaging and the desktop's main process are walked on the other systems too where they are at hand: Linux in Lima (`codync-linux`, [worktree sandboxes](dev-app/worktree-sandboxes.md)), Windows in the VM ([Windows testing](windows-testing.md)). A change to the iPhone app made on Linux or Windows can't be built there: say so, and ask for a walk on a Mac.

An outside contributor's code never runs on this computer before the maintainer approves it: [running outside code](security-check/outside-code.md#running-outside-code).

## The desktop

`npm run dev` in `apps/desktop` starts the worktree's sandbox: its own host, data and app ([the development app](dev-app.md)). An agent drives it over the DevTools protocol:

```sh
cd apps/desktop
npm run dev -- --cdp      # no window; prints the DevTools address (the sandbox's port + 10000)
```

- Connect to the printed address with Playwright (`chromium.connectOverCDP`) from a scratch script outside the repository, click through the flow, and take a screenshot of the result.
- A `--cdp` sandbox starts no real agent (`CODYNC_REFUSE_REAL_AGENTS`, `host/crates/agent/src/real_agents.rs`): what it refused is in `refused-real-agents.log` in the sandbox's folder. A flow that needs an agent's answer is walked without `--cdp`, on an agent already installed, with one short message.
- The clock that starts agents unasked is off on a sandbox; `CODYNC_BUILT_IN_SCHEDULES=on` turns it on for a change to it.
- What only the packaged app does (the bundled host's install, Codync Screen, computer use, system permissions) is walked on `npm run dist:mac:dev`.

## The iPhone

`node tools/ios-simulator.mjs start` boots the worktree's own simulator, and `npm run phone-account -- --ios` signs it in ([worktree sandboxes](dev-app/worktree-sandboxes.md)). The iPhone's main screens before and after the change are drawn with `node tools/ui-screenshots/run.mjs ios` ([UI screenshots](ui-screenshots.md#the-iphone)).

## Headless by default

A walk never takes the screen, the Dock, the keyboard or the pointer from whoever uses the computer. Nothing shows a window unless the maintainer asks, in that message, to watch it.

| What | Headless (the default) | Headed, only when asked |
| --- | --- | --- |
| Desktop app | `npm run dev -- --cdp`: `CODYNC_HEADLESS=1`, so no window is shown, there is no Dock icon and the app never comes to the front | `npm run dev -- --cdp --headed` |
| iPhone simulator | `node tools/ios-simulator.mjs start` | The same with `--window` |
| Computer Use | cua-driver in the background | The same |

`apps/desktop/src/main/headless.ts` does it, in development builds only: every window is shown through `present()`, which does nothing in a headless run, `activate()` neither, and `webPreferences()` keeps a page that was never shown drawing at full speed. A new window must be shown through `present()` too, or it would appear in a headless run.

What a headless run can't show: how the chat window itself looks (title bar, vibrancy, placement), the approval island, the pairing window's QR and the windows the tray opens. Check those with Computer Use on the packaged `Codync Dev.app`, or report them as not walked.

## What Computer Use covers

Computer Use (cua-driver, never bringing an app to the front, never two tasks at once) checks only these steps. If it fails, ask the user to reconnect it with `/mcp`.

- **Desktop**: the tray or menu bar icon and its menu; the island's global shortcut; notification banners; macOS privacy prompts; Clerk sign-in in the system browser and its callback; anything that needs the packaged app.
- **iPhone**: system alerts, notification banners, the QR pairing, widgets, Live Activity and the Dynamic Island.

**Only on a real device**: microphone and call audio, and real APNs delivery. Say so in the report.

## Agents on this computer

Never install a coding agent that isn't already on the maintainer's computer without their explicit yes: no global install, no npm, uv or pip install into a scratch folder, no Codync agent install (the Install button), and no ACP registry download of an agent whose CLI isn't there. When a walk needs one, stop and ask, saying what you'd install, where, why and how it is removed afterwards. Agents already installed are used as usual. Never sign their accounts in or out as part of a walk: repeated automated sign-ins can get an account banned. CI runners, throwaway VMs and cloud sandboxes are exempt.

[`tools/conversation-eval`](../../tools/conversation-eval/README.md) and [`tools/memory-eval`](../../tools/memory-eval/README.md) spend a real model's quota and run only when the maintainer asks for them by name.

## What a real agent on a sandbox reaches

A sandbox without `--cdp`, like every development host on data of its own, starts the agents installed on this computer on their real logins. It leaves the agent's own MCP servers out (its config files', its plugins', its account's connectors), each by the agent's own switch for one run (`host/crates/agent/src/own_servers.rs`):

| Agent | Its own servers on a sandbox |
|---|---|
| Claude Code, Codex | none |
| OpenCode, Kilo | none of the ones in their config files; one that OpenCode gets from an organization's config stays |
| oh-my-pi | none, unless its own `mcp.acpServers` names some |
| GitHub Copilot | a plugin's; its built-in and configured ones are left out |
| Grok | the ones in its own `config.toml`; those it takes from Claude Code's and Cursor's files are left out |
| Mistral Vibe | the ones in its own `config.toml`; its account's connectors are left out |
| Cursor, Antigravity, Hermes Agent, pi | all: none has a switch that keeps the ones Codync sends |

Only Claude Code, Codex and GitHub Copilot were checked in a session on the real CLI ([how](../features/codync-agent.md#the-agents-own-mcp-servers)). Count on any other agent, and a bot on a custom command, to have all of theirs, so a walk that needs a real agent at work takes Claude Code or Codex.

On every agent some things stay the user's: the command-line tools they are signed in to (`gh`, `gcloud`), their skills and the files in their home folder. The host also starts agents for checks that give them nothing to do (a sign-in's state, a model list, usage limits, the *MCP servers* card); `CODYNC_AGENT_CHECKS=off` stops all of these but a model list an app asks for, and `CODYNC_USER_MCP_SERVERS=on` keeps an agent's own servers, for a change about them.
