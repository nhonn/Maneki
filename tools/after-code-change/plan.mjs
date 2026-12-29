#!/usr/bin/env node
// Picks the after-code-change tier and what a change's walk covers, from its diff alone: no agent judgement.
// Rules: docs/guides/after-code-change.md. Usage:
//   node tools/after-code-change/plan.mjs [--base origin/dev] [--tier light|standard|full] [--at-least <tier>] [--dir <worktree>]
//   --commit <sha> replays a past commit: its own diff.
import { execFileSync } from 'node:child_process'
import { readFileSync, realpathSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const TIERS = ['light', 'standard', 'full']
// How many subagents the reviewer may start, at most.
const SUBAGENTS = { light: 0, standard: 2, full: 4 }
// A light code change: at most this many changed lines over at most this many files, in one area.
export const LIGHT_LINES = 40
export const LIGHT_FILES = 3
// The most changed lines of code (added + deleted) one pull request holds: docs/guides/after-code-change/splitting.md.
export const SIZE_LIMIT = 1500

// What a path is, first match wins. `full` names why it needs the full tier; `platforms: 'all'` adds Linux and Windows.
// `inert` paths never count toward the tier; `walk` ones reach an app, so their flows are walked there.
export const RULES = [
  // Paths that never run in an app: their own checks (site build, CI) are enough. Markdown compiled into a program is code.
  { area: 'docs', test: /^(?!host\/(src|crates)\/|apps\/[^/]+\/src\/)(docs\/.*|.*\.md|LICENSE.*)$/, inert: true },
  { area: 'ci', test: /^\.github\//, inert: true },
  { area: 'agent-config', test: /^(\.claude|\.agents|\.githooks)\//, inert: true },
  { area: 'web', test: /^web\//, inert: true },
  // Programs of their own: no app to walk, but a large change still counts as standard.
  { area: 'tools', test: /^tools\// },
  { area: 'workers', test: /^(relay|private-relay|discord)\// },
  // Lint settings: the lint run is their check.
  { area: 'lint', test: /((eslint|stylelint)\.config\.[cm]?js|\.swiftlint\.yml|detekt[^/]*\.yml|clippy\.toml)$/, inert: true },
  // The full tier: packaging, the desktop main process, platform code and the wire every client speaks.
  { area: 'packaging', test: /^(packaging\/|apps\/project\.yml|apps\/desktop\/(electron-builder[^/]*|package(-lock)?\.json|native\/|resources\/))/, full: 'packaging', platforms: 'all', walk: true },
  { area: 'desktop-main', test: /^apps\/desktop\/src\/(main|preload)\//, full: 'desktop main process', platforms: 'all', walk: true },
  { area: 'platform', test: /^(host\/src\/service\/|host\/crates\/agent\/src\/shell\.rs|apps\/screen-(macos|linux)|host\/(src\/screen|crates\/(computer|screen-protocol))\/)/, full: 'platform code', platforms: 'all', walk: true },
  // Apple's speech recognition, for the iPhone app and the Mac's speech helper.
  { area: 'platform', test: /^apps\/speech-apple\//, full: 'platform code', walk: true },
  {
    area: 'wire',
    test: /^(host\/src\/(compat\.rs|api\/events\.rs|api\/mod\.rs|hub\/sync\.rs|remote\/(channel|relay|crypto|identity|push))|apps\/desktop\/src\/(shared\/ipc\.ts|renderer\/client\/)|apps\/ios\/Kit\/Sources\/CodyncKit\/Client\/)/,
    full: 'protocol / wire',
    walk: true,
  },
  // The standard tier.
  { area: 'desktop', test: /^apps\/desktop\/(src\/renderer\/demo|screenshots|tools)\// },
  { area: 'desktop', test: /^apps\/desktop\//, walk: true },
  { area: 'host', test: /^host\//, walk: true },
  { area: 'cloud', test: /^cloud\//, walk: true },
  { area: 'phones', test: /^apps\/(ios|ios-screenshots|shared)\//, walk: true },
]
// Files a tool writes or a translator fills: nobody reads their diff line by line.
const GENERATED = /(^|\/)(package-lock\.json|Cargo\.lock|Package\.resolved|gradle\.lockfile|bun\.lock|project\.pbxproj)$|\/Languages\/|\/values[^/]*\/strings[^/]*\.xml$|^web\/public\/demo\/|^docs\/reference\/fixtures\/|\.svg$/i
// The user manual, which the `docs` rule leaves to `web`.
const MANUAL = /\.mdx$/
const OTHER = { area: 'other', walk: true }

export const classify = (path) => {
  const rule = RULES.find((r) => r.test.test(path)) ?? OTHER
  return { platforms: 'this', walk: false, ...rule, test: undefined }
}

/**
 * How much code a change makes a reviewer read, against SIZE_LIMIT. Docs don't count, so leaving them out never makes a
 * change fit; nor do generated files, translations and a version bump.
 */
export const sizeOf = (files) => {
  const unread = (path) => GENERATED.test(path) || MANUAL.test(path) || classify(path).area === 'docs'
  const code = files.filter((f) => !f.versionOnly && !unread(f.path))
  const lines = code.reduce((n, f) => n + f.lines, 0)
  const largest = code.toSorted((a, b) => b.lines - a.lines).slice(0, 5).map((f) => `${f.path} (${f.lines})`)
  return { lines, limit: SIZE_LIMIT, over: lines > SIZE_LIMIT, largest }
}

/** The tier from what changed, raised or forced by the caller. `asked` is the tier the caller forced or raised to. */
const pickTier = (runtime, changed, { force, atLeast }) => {
  const reasons = []
  const areas = [...new Set(runtime.map((k) => k.area))]
  const lines = runtime.reduce((n, k) => n + k.lines, 0)
  const fullBy = [...new Set(runtime.filter((k) => k.full).map((k) => k.full))]
  let tier
  if (fullBy.length) {
    tier = 'full'
    reasons.push(`full: ${fullBy.join(', ')} (${runtime.filter((k) => k.full).map((k) => k.path).slice(0, 5).join(', ')})`)
  } else if (!runtime.length) {
    tier = 'light'
    reasons.push(changed.length ? 'light: only docs, CI, agent config or the site changed' : 'light: nothing but a version bump changed')
  } else if (areas.length <= 1 && runtime.length <= LIGHT_FILES && lines <= LIGHT_LINES) {
    tier = 'light'
    reasons.push(`light: ${lines} changed lines in ${runtime.length} file(s), one area (${areas[0]})`)
  } else {
    tier = 'standard'
    reasons.push(`standard: ${lines} changed lines in ${runtime.length} file(s), areas ${areas.join(', ')}`)
  }
  const raised = atLeast && TIERS.indexOf(atLeast) > TIERS.indexOf(tier) ? atLeast : null
  const asked = force ?? (atLeast && TIERS.indexOf(atLeast) >= TIERS.indexOf(tier) ? atLeast : null)
  const wanted = force ?? raised
  if (wanted && wanted !== tier) {
    reasons.push(`forced to ${wanted} (the plan picked ${tier})`)
    tier = wanted
  }
  return { tier, asked, reasons, areas, lines }
}

/** The phone a computer on `os` (a `process.platform`) walks: the iPhone simulator, only on a Mac. */
export const localPhone = (os) => (os === 'darwin' ? 'ios' : 'none')

/** The desktop app a computer on `os` walks: its own. */
export const localDesktop = (os) => ({ darwin: 'macos', win32: 'windows' })[os] ?? 'linux'

/** The plan for a set of changed files, [{path, lines, versionOnly}]. */
export const plan = ({ files, force, atLeast, os = process.platform }) => {
  const changed = files.filter((f) => !f.versionOnly)
  const kinds = changed.map((f) => ({ ...f, ...classify(f.path) }))
  const runtime = kinds.filter((k) => !k.inert)
  const { tier, asked, reasons, areas, lines } = pickTier(runtime, changed, { force, atLeast })
  // Linux and Windows too for platform code, packaging and the main process, or when someone asked for the full tier.
  const platforms = tier === 'full' && (asked === 'full' || runtime.some((k) => k.platforms === 'all')) ? 'all' : 'this'
  return {
    tier,
    reasons,
    areas,
    lines,
    files: changed.map((f) => f.path),
    // Whether anything but docs (and a version bump) changed: if not, the workflow has nothing to walk or review.
    code: kinds.some((k) => k.area !== 'docs'),
    size: sizeOf(files),
    subagents: SUBAGENTS[tier],
    e2e: {
      // A caller that asks for more than light gets a walk of the flows its change names, whatever its paths say.
      walk: (asked !== null && asked !== 'light') || runtime.some((k) => k.walk),
      platforms,
      // The phone and desktop this computer walks (docs/guides/walking-a-change.md#which-app-on-which-computer): a Mac the
      // iPhone simulator and the macOS app, Linux and Windows their own app alone.
      phone: localPhone(os),
      desktop: localDesktop(os),
    },
  }
}

// ---- Reading the worktree ----

// A git hook sets GIT_DIR, GIT_INDEX_FILE and the like, and they beat `-C`: a git call meant for `dir` would then run
// against the hook's repository instead (a scratch `git init` once turned the shared checkout bare). Drop them.
export const gitEnv = Object.fromEntries(
  Object.entries(process.env).filter(([k]) => !/^GIT_(DIR|WORK_TREE|INDEX_FILE|COMMON_DIR|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|PREFIX|NAMESPACE|CEILING_DIRECTORIES)$/.test(k)),
)
const git = (dir, ...a) => execFileSync('git', ['-C', dir, ...a], { encoding: 'utf8', maxBuffer: 64 << 20, env: gitEnv })

// The lines tools/bump-version.py writes (its SPOTS), by file: a change made only of these is a version bump.
const VERSION_LINES = {
  'apps/project.yml': /^\s*MARKETING_VERSION: [\d.]+$/,
  'apps/Codync.xcodeproj/project.pbxproj': /^\s*MARKETING_VERSION = [\d.]+;$/,
  'host/Cargo.toml': /^version = "[\d.]+"$/,
  'host/Cargo.lock': /^version = "[\d.]+"$/,
  'apps/desktop/package.json': /^ {2}"version": "[\d.]+",$/,
  'apps/desktop/package-lock.json': /^\s*"version": "[\d.]+",$/,
}

/** Whether a unified diff (`-U0`) of `path` changes only its version lines. */
export const versionOnly = (path, diff) => {
  const pattern = VERSION_LINES[path]
  if (!pattern) return false
  const body = diff.split('\n').filter((l) => /^[+-]/.test(l) && !/^(\+\+\+|---) /.test(l))
  return body.length > 0 && body.every((l) => pattern.test(l.slice(1)))
}

/** Where a worktree's change starts: the merge base with `base`, so commits added to `base` since don't count. */
export const forkPoint = (dir, base) => git(dir, 'merge-base', base, 'HEAD').trim()

/**
 * Changed files with their changed line counts: since `from` (committed and uncommitted, plus untracked files), or,
 * with `commit`, that commit alone.
 */
export const changedFiles = (dir, from, commit) => {
  const range = commit ? [`${commit}^`, commit] : [from]
  const out = new Map()
  for (const line of git(dir, 'diff', '--numstat', ...range).split('\n').filter(Boolean)) {
    const [add, del, ...rest] = line.split('\t')
    const path = rest.join('\t').replace(/^(.*)\{.* => (.*)\}(.*)$/, '$1$2$3').replace(/^.* => /, '')
    out.set(path, { path, lines: (Number(add) || 0) + (Number(del) || 0) })
  }
  const untracked = commit ? '' : git(dir, 'ls-files', '--others', '--exclude-standard')
  for (const path of untracked.split('\n').filter(Boolean)) {
    let lines = 1
    try {
      lines = readFileSync(join(dir, path), 'utf8').split('\n').length
    } catch {
      // Unreadable (a socket, a broken link): count it as one line.
    }
    out.set(path, { path, lines })
  }
  // A version bump touches packaging files on version lines only: not a packaging change.
  for (const f of out.values()) {
    if (VERSION_LINES[f.path]) f.versionOnly = versionOnly(f.path, git(dir, 'diff', '-U0', ...range, '--', f.path))
  }
  return [...out.values()]
}

const FLAGS = ['base', 'tier', 'at-least', 'dir', 'commit']

const cli = () => {
  const args = process.argv.slice(2)
  for (let i = 0; i < args.length; i += 2) {
    if (!FLAGS.includes(args[i]?.replace(/^--/, '')) || !args[i].startsWith('--') || args[i + 1] === undefined) {
      throw new Error(`unknown or incomplete option ${args[i]}: takes ${FLAGS.map((f) => `--${f} <value>`).join(', ')}`)
    }
  }
  const opt = (name) => {
    const i = args.indexOf(`--${name}`)
    return i >= 0 ? args[i + 1] : undefined
  }
  const dir = resolve(opt('dir') ?? git(process.cwd(), 'rev-parse', '--show-toplevel').trim())
  const base = opt('base') ?? 'origin/dev'
  const force = opt('tier')
  const atLeast = opt('at-least')
  for (const t of [force, atLeast]) if (t && !TIERS.includes(t)) throw new Error(`--tier and --at-least take one of ${TIERS.join(', ')}`)
  const commit = opt('commit')
  const from = commit ? `${commit}^` : forkPoint(dir, base)
  const files = changedFiles(dir, from, commit)
  console.log(JSON.stringify({ base: from, ...plan({ files, force, atLeast }) }, null, 2))
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) cli()
