"""Self-check for asc-submit.py and store_release.py: python3 tools/asc-submit-test.py"""

import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import types
from unittest import mock

sys.modules.setdefault("jwt", types.ModuleType("jwt"))
spec = importlib.util.spec_from_file_location("asc_submit", pathlib.Path(__file__).with_name("asc-submit.py"))
asc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(asc)
import store_release  # noqa: E402, already loaded from tools/ by asc-submit.py

template = pathlib.Path(__file__).parent.parent.joinpath(".github/pull_request_template.md").read_text()


def fill(platform, zh, en):
    """The PR template with a bullet per language in `platform`'s What's New section."""
    head, rest = template.split(f"## What's New: {platform}\n")
    rest = rest.replace("### zh-Hant\n\n-", f"### zh-Hant\n\n- {zh}", 1).replace("### en-US\n\n-", f"### en-US\n\n- {en}", 1)
    return f"{head}## What's New: {platform}\n{rest}"


filled = fill("iPhone", "例行任務改用同一個表單", "Routines use one form")
prs = [
    {"body": filled.replace("\n", "\r\n"), "mergeCommit": {"oid": "a"}},
    {"body": filled, "mergeCommit": {"oid": "b"}},  # duplicate bullet is dropped
    {"body": template, "mergeCommit": {"oid": "c"}},  # untouched template adds nothing
    {"body": filled.replace("Routines", "Old"), "mergeCommit": {"oid": "z"}},  # not in this release
    {"body": None, "mergeCommit": None},
    # an empty template followed by a PR footer (shipped as "🤖 ..." in v2.4.3) adds nothing
    {"body": template + "\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n\nhttps://claude.ai/code/x",
     "mergeCommit": {"oid": "c"}},
]
assert store_release.pr_notes(prs, {"a", "b", "c"}, "iPhone") == {
    "zh-Hant": "- 例行任務改用同一個表單", "en-US": "- Routines use one form"}, store_release.pr_notes(prs, {"a", "b", "c"}, "iPhone")
assert store_release.pr_notes(prs, {"c"}, "iPhone") == {}
print("ok")

# A version's WhatsNew.md section, split by locale.
with tempfile.TemporaryDirectory() as tmp:
    notes = pathlib.Path(tmp, "WhatsNew.md")
    notes.write_text("## 2.19.2\n\n### en-US\n\n- Bots react\n\n### zh-Hant\n\n## 2.19.1\n\n### en-US\n\n- Old\n")
    assert store_release.release_notes(notes, "2.19.2") == {"en-US": "- Bots react"}
    assert store_release.release_notes(notes, "2.19.3") == {}
print("ok")

# Notes too long for a store fail the release PR's check, wherever they come from: the version's section or, without
# one, the PRs' bullets. Exactly at the limit is fine.
def too_long(section, prs=()):
    with tempfile.TemporaryDirectory() as tmp:
        notes, listed = pathlib.Path(tmp, "WhatsNew.md"), pathlib.Path(tmp, "prs.json")
        notes.write_text(section)
        listed.write_text(json.dumps(list(prs)))
        with mock.patch.dict(os.environ, PRS=str(listed)), mock.patch.object(store_release, "ROOT", pathlib.Path(tmp)), \
                mock.patch.object(store_release, "NOTES", {"iPhone": notes}), \
                mock.patch.object(store_release, "git", lambda *args: "a"):
            return store_release.too_long("3.0.0", "v2.0.0", "HEAD")


assert too_long(f"## 3.0.0\n### en-US\n{'x' * 4000}\n### zh-Hant\n{'字' * 4000}\n## 2.0.0\n### en-US\n{'x' * 5000}\n") == []
errors = too_long(f"## 3.0.0\n### en-US\n{'x' * 4001}\n### zh-Hant\n{'字' * 4001}\n")
assert [e.split(":")[0] for e in errors] == [
    "iPhone 3.0.0 en-US notes (from WhatsNew.md)", "iPhone 3.0.0 zh-Hant notes (from WhatsNew.md)"], errors
assert "4001 characters, 1 over the store's 4000; shorten it in WhatsNew.md" in errors[0], errors
errors = too_long("", [{"body": fill("iPhone", "短", "x" * 4000), "mergeCommit": {"oid": "a"}}])
assert len(errors) == 1 and "(from PRs): 4002 characters, 2 over the store's 4000; write a shorter `## 3.0.0` section" in errors[0], errors
# Should longer ones reach the upload anyway, they are cut at a whole line.
assert store_release.fit("- a\n" + "x" * 3996, "iPhone", "en-US") == "- a\n" + "x" * 3996
assert store_release.fit("- a\n" + "x" * 3997, "iPhone", "en-US") == "- a"
print("ok")

# The bullets a release branch writes its sections from, and the check that keeps PRs into dev out of those sections.
assert store_release.bullets(prs, {"a", "b", "c"}) == (
    "## iPhone\n### zh-Hant\n- 例行任務改用同一個表單\n\n## iPhone\n### en-US\n- Routines use one form")
with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp)
    ios = root / "ios.md"
    with mock.patch.object(store_release, "ROOT", root), \
            mock.patch.object(store_release, "NOTES", {"iPhone": ios}), \
            mock.patch.object(store_release, "git", lambda *args: "<!-- old words -->\n\n## 1.0.0\n### en-US\n- One"):
        ios.write_text("<!-- new words -->\n## 1.0.0\n### en-US\n- One\n")
        assert store_release.written("HEAD^1") == []  # only the comment differs
        ios.write_text("## 1.0.0\n### en-US\n- One\n- Two\n")
        assert store_release.written("HEAD^1") == ["ios.md"]
print("ok")

# The App Store rejects emoji: v2.19.2's ❤️ and 🎉 failed the submission after 2.19.1 was pulled back.
# A bullet that repeats another once they're gone is dropped.
assert asc.app_store_text("- Bots react with a ❤️ or a 🎉") == "- Bots react with a  or a"
assert asc.app_store_text("- 選一個會填入 `/<指令>`; Settings > Workspace") == "- 選一個會填入 `/指令`; Settings > Workspace"
assert asc.app_store_text("- Routines use one form\n- Routines use one form 🚀\n\n- Next") == \
    "- Routines use one form\n\n- Next"
print("ok")

# What ships the iPhone app again, on a history of its own, so the checkout needs no release tags.
# No GIT_* variable of a hook's may point it at the real repository.
for name in [n for n in os.environ if n.startswith("GIT_")]:
    del os.environ[name]
with tempfile.TemporaryDirectory() as tmp:
    def tag(version, files=()):
        for path, text in {"apps/project.yml": f"MARKETING_VERSION: {version[1:]}\n", **dict(files)}.items():
            pathlib.Path(tmp, path).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(tmp, path).write_text(text)
        for args in (["add", "-A"], ["commit", "-qm", version], ["tag", version]):
            subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@invalid", "-c", "commit.gpgsign=false",
                            "-c", "tag.gpgsign=false", *args], cwd=tmp, env=os.environ, check=True)

    subprocess.run(["git", "init", "-q"], cwd=tmp, env=os.environ, check=True)
    compat = "host/src/compat.rs"
    tag("v1.0.0")
    tag("v1.0.1", files={"apps/desktop/a.ts": "1", "host/src/a.rs": "1"})
    tag("v1.0.2", files={"apps/ios/Kit/A.swift": "1"})
    tag("v1.0.3", files={"apps/ios/WhatsNew.md": "## 1.0.3"})
    tag("v1.1.0", files={compat: 'pub const MIN_APP: &str = "1.0.2";\n'})
    here = os.getcwd()
    os.chdir(tmp)
    try:
        assert not asc.ios_changed("v1.0.0", "v1.0.1")  # only the desktop app, the host and the version
        assert asc.ios_changed("v1.0.1", "v1.0.2")
        assert not asc.ios_changed("v1.0.2", "v1.0.3")  # only WhatsNew.md under apps/ios
        # A store version below the host's MIN_APP ships again without changes.
        assert store_release.locked_out("1.0.1", "v1.1.0")
        assert not store_release.locked_out("1.0.2", "v1.1.0")
        assert not store_release.locked_out(None, "v1.1.0")
        assert not store_release.locked_out("0.9.0", "v1.0.3")  # predates MIN_APP
    finally:
        os.chdir(here)
print("ok")

# The base version: skip the run's own version and any never sent or pulled back, keep a rejected one.
def store(*vs):
    return [{"attributes": {"versionString": v, "appVersionState": s}} for v, s in vs]


assert asc.last_sent(store(("2.19.3", "PREPARE_FOR_SUBMISSION"), ("2.19.2", "READY_FOR_DISTRIBUTION")), "2.19.4") == "2.19.2"
assert asc.last_sent(store(("2.19.3", "WAITING_FOR_REVIEW"), ("2.19.2", "READY_FOR_DISTRIBUTION")), "2.19.3") == "2.19.2"
assert asc.last_sent(store(("2.20.0", "REJECTED"), ("2.19.2", "READY_FOR_DISTRIBUTION")), "2.20.1") == "2.20.0"
assert asc.last_sent(store(("2.19.3", "DEVELOPER_REJECTED")), "2.19.4") is None
print("ok")

# Xcode Cloud never heard of v2.20.4's tag (tagged commit abc): main on that commit builds the same source.
def git_with_main_at(sha):
    return lambda cmd, *args: {"rev-list": "abc", "ls-remote": f"{sha}\trefs/heads/main"}[cmd]


refs = {"refs/heads/main": "m", "refs/tags/v2.20.3": "t"}
asc.git = git_with_main_at("abc")
assert asc.archive_ref("v2.20.3", refs) == "refs/tags/v2.20.3"
assert asc.archive_ref("v2.20.4", refs) == "refs/heads/main"
asc.git = git_with_main_at("def")
assert asc.archive_ref("v2.20.4", refs) is None  # main moved on: wait for the tag
asc.git = lambda *args: ""
assert asc.archive_ref("v2.20.4", refs) is None  # tag or main unknown: never guess main
print("ok")
