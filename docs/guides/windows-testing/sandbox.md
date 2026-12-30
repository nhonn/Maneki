---
description: Read before you try `codync-sandbox` or a sandboxed plan thread in the Windows VM.
---

# The Codync sandbox on Windows

## What it runs on

`codync-sandbox`'s Windows backend (MXC) runs only on Windows 11 24H2/25H2 with the August 2026 update or later; the
VM (26H2, build 26300.9974 on 2026-12-13) has it. Start what you try with `schtasks /it`, not over SSH: SSH runs in
session 0, where PowerShell and x64 programs (under Prism) can't start in the container.
What was measured: [Codync sandbox, Windows](../../features/codync-sandbox.md#windows).

## A sandboxed plan thread

The VM has no internet, so its agents can't reach a model: run aimock on the Mac instead, listening on `0.0.0.0` (the
VM reaches the Mac at `192.168.64.1`), answering the first request with a `PowerShell` call
that writes a file (on Windows, Claude Code's shell tool is `PowerShell`, not `Bash`) and the next with `save_plan`. Then:

1. Swap in [the host under test](../windows-testing.md#testing-an-unreleased-host), but start it from a `.cmd` file that first sets `ANTHROPIC_BASE_URL` (the Mac's
   aimock), `ANTHROPIC_API_KEY=aimock` and `CLAUDE_CODE_MAX_RETRIES=0`, through `schtasks /it`: the sandbox runs only
   in the signed-in session.
2. Make a bot on `claude` in `bypassPermissions` (in Auto mode Claude's own classifier refuses the write before the
   sandbox sees it, and it can't reach a model to decide), give it a project folder outside `~\.codync`
   (`updateBot` with `projects`), and `send` it `/plan …`.
3. The tool result should read "Access to the path … is denied" with the file unchanged, and `save_plan` should answer
   `{"version":1}`. Reading `~\.codync\token` or a file in `~\.ssh` from that `PowerShell` call should fail.

Undo the swap afterwards and delete the scheduled tasks.
