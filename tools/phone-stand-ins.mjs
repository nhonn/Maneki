// A computer to test the phone tools and the Maestro runner on (sandbox-phones-test.mjs, maestro-run-test.mjs): a home
// folder of its own and a stand-in for `xcrun` that keeps its devices in a file, so the tests run on Linux too and never
// ask the real one.
import { spawn, spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { after } from 'node:test'

export const root = resolve(import.meta.dirname, '..')
export const skip = process.platform === 'win32' && 'the stand-ins are scripts'
const homes = []
after(() => homes.forEach((home) => rmSync(home, { recursive: true })))

/** Puts a new file in `file`'s place: one written over is empty for a moment, which a stand-in reading it then dies on. */
function replaceFile(file, text) {
  const next = `${file}.${process.pid}`
  writeFileSync(next, text)
  renameSync(next, file)
}

/** What the stand-ins share: `devices` is the file's list ({ name, serial, on }), `log` notes a change made to one. */
const STAND_IN = `#!${process.execPath}
const { appendFileSync, existsSync, readFileSync, renameSync, writeFileSync } = require('node:fs')
const { spawn, spawnSync } = require('node:child_process')
const args = process.argv.slice(2)
const file = process.env.HOME + '/' + KIND + '.json'
const devices = JSON.parse(readFileSync(file, 'utf8'))
${replaceFile}
const save = (list) => replaceFile(file, JSON.stringify(list))
const log = (what) => appendFileSync(process.env.HOME + '/' + KIND + '.log', what + '\\n')
const fail = (why) => { console.error(why); process.exit(2) }
// The app, opened with this token: it leaves what came of its sign-in in its data.
const openApp = (token, folder) => {
  log('token ' + token)
  // sleep-ok: how long that sign-in takes, which phone-account has to wait out.
  spawn('/bin/sh', ['-c', 'sleep 1; printf %s "$SAYS" > ' + folder + '/dev-sign-in-outcome'], { cwd: process.env.HOME, detached: true, stdio: 'ignore' }).unref()
}
`

const XCRUN = STAND_IN.replaceAll('KIND', "'ios'") + `
const [, command] = args
const device = devices.find((d) => d.serial === args[2])
if (args.join(' ') === '--find simctl') console.log('/simctl')
else if (command === process.env.FAIL) fail('simctl ' + command + ' broke')
else if (command === 'list') console.log(JSON.stringify({ devices: { 'iOS-27-0': devices.map(({ name, serial, on }) => ({ name, udid: serial, state: on ? 'Booted' : 'Shutdown' })) } }))
else if (command === 'create') { log('made ' + args[2]); save([...devices, { name: args[2], serial: 'UDID-NEW', on: false }]); console.error('No runtime specified'); console.log('UDID-NEW') }
else if (command === 'bootstatus') { console.log('Monitoring boot status'); device.on = true; save(devices) }
else if (command === 'shutdown') { if (!device.on) fail('Unable to shutdown device in current state: Shutdown'); log('stopped ' + args[2]); device.on = false; save(devices) }
else if (command === 'delete') save(devices.filter((d) => d !== device))
else if (command === 'get_app_container') console.log(process.env.HOME)
else if (command === 'launch') openApp(process.env.SIMCTL_CHILD_CODYNC_DEV_SIGN_IN_TICKET, 'tmp')
else if (command === 'terminate') fail('found nothing to terminate')
else if (command === 'keychain') log('emptied the Keychain of ' + args[2])
else if (command === 'spawn' && args[4] === 'read') fail('The domain/default pair does not exist')
else if (command === 'spawn') log(args.slice(4).join(' ') + ' on ' + args[2])
else fail('unexpected: ' + args.join(' '))
`

const OPEN = STAND_IN.replaceAll('KIND', "'ios'") + "log('opened ' + args.join(' '))\n"

/** A computer of its own: its home, the stand-ins, and these simulators. */
export function computer({ ios = [], xcrun = true } = {}) {
  const home = realpathSync(mkdtempSync(join(tmpdir(), 'sandbox-phones-')))
  homes.push(home)
  mkdirSync(join(home, 'bin'))
  const script = (path, text) => writeFileSync(join(home, path), text, { mode: 0o755 })
  if (xcrun) script('bin/xcrun', XCRUN)
  script('bin/open', OPEN)
  for (const nothingListens of ['lsof', 'ss']) script(`bin/${nothingListens}`, '#!/bin/sh\nexit 1\n')
  const setDevices = (kind, devices) => replaceFile(join(home, `${kind}.json`), JSON.stringify(devices))
  setDevices('ios', ios)
  // Nothing but the stand-ins and /bin: the computer's own xcrun is never asked.
  const env = { HOME: home, PATH: `${home}/bin:/bin` }
  const node = (args, extra) => {
    const { status, stdout, stderr } = spawnSync(process.execPath, args, { env: { ...env, ...extra }, encoding: 'utf8', timeout: 60_000 })
    return { status, stdout, stderr }
  }
  return {
    home,
    /** Gives the computer these devices of a kind (`ios`), also while a run asks for them. */
    setDevices,
    on: (kind) => JSON.parse(readFileSync(join(home, `${kind}.json`), 'utf8')).filter((d) => d.on).map((d) => d.name),
    log: (kind) => readFileSync(join(home, `${kind}.log`), 'utf8').trim().split('\n'),
    node,
    run: (script, args, extra) => node([join(root, script), ...args], extra),
    /** The same beside others: its process, and `ended`, which resolves to what `run` returns. */
    start(script, args, extra) {
      const child = spawn(process.execPath, [join(root, script), ...args], { env: { ...env, ...extra } })
      const said = { stdout: '', stderr: '' }
      for (const out of ['stdout', 'stderr']) child[out].on('data', (chunk) => { said[out] += chunk })
      return { child, said, ended: new Promise((done) => child.once('close', (status) => done({ status, ...said }))) }
    },
  }
}

export const sandbox = (home, name, worktree, record = {}) => {
  const folder = join(home, `.codync-dev-${name}`)
  mkdirSync(folder)
  writeFileSync(join(folder, 'sandbox.json'), JSON.stringify({ worktree, port: 19390, ...record }))
  writeFileSync(join(folder, 'token'), 'token')
  // As `npm run dev -- --cdp` leaves it: its host refuses the computer's real agents.
  writeFileSync(join(folder, 'refused-real-agents.log'), '')
}
