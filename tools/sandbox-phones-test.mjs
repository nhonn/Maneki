// A sandbox's test phone: its tool, stop-port.mjs, maestro-run.mjs and phone-account.mjs
// against stand-ins (phone-stand-ins.mjs): node tools/sandbox-phones-test.mjs
import assert from 'node:assert/strict'
import { mkdirSync, writeFileSync } from 'node:fs'
import { basename, dirname, join } from 'node:path'
import { test } from 'node:test'
import { computer, root, sandbox, skip } from './phone-stand-ins.mjs'
import { phones } from './sandbox-phones.mjs'

for (const [kind, { script, prefix }] of Object.entries(phones)) {
  const serial = { ios: 'UDID-NEW' }[kind]

  test(`${kind}: start makes the sandbox's phone once and prints its serial alone, and stop keeps it`, { skip }, () => {
    const device = `${prefix}fix-x`
    const mac = computer()
    const say = (command) => {
      const { status, stdout, stderr } = mac.run(script, [command, 'fix-x'])
      assert.equal(status, 0, stderr)
      return stdout
    }
    assert.equal(say('serial'), '\n')
    assert.equal(say('start'), `${serial}\n`)
    assert.equal(say('start'), `${serial}\n`)
    assert.equal(say('serial'), `${serial}\n`)
    assert.equal(say('stop'), `stopped ${device}\n`)
    assert.equal(say('stop'), `${device} isn't running\n`)
    assert.equal(say('serial'), '\n')
    assert.equal(say('start'), `${serial}\n`)
    assert.deepEqual(mac.log(kind), [`made ${device}`, `stopped ${serial}`])
    assert.equal(say('delete'), `deleted ${device}\n`)
    assert.equal(say('delete'), `no ${device}\n`)
    assert.deepEqual(mac.on(kind), [])
  })

  test(`${kind}: start --window shows the phone`, { skip }, () => {
    const mac = computer()
    const { status, stdout, stderr } = mac.run(script, ['start', 'fix-x', '--window'])
    assert.deepEqual([status, stdout], [0, `${serial}\n`], stderr)
    assert.ok(mac.log(kind).includes({ ios: 'opened devices://device/open?id=UDID-NEW' }[kind]))
  })

  test(`${kind}: the default sandbox is the worktree's`, { skip }, () => {
    const mac = computer()
    assert.equal(mac.run(script, ['stop']).stdout, `${prefix}${basename(root)} isn't running\n`)
    assert.match(mac.run(script, []).stderr, new RegExp(`Usage: node ${script} start\\|serial\\|stop\\|delete`))
  })

  test(`${kind}: a device that isn't a sandbox's is never touched`, { skip }, async () => {
    const own = { ios: ['iPhone 17', 'Codync-icons', 'Codync Pages E2E'] }[kind]
    for (const device of [...own, `${prefix}x/../../other`, `${prefix}..`, `${prefix}a\\b`, prefix]) {
      for (const action of ['start', 'stop', 'remove']) {
        await assert.rejects(async () => phones[kind][action](device), /isn't a worktree/, `${action} ${device}`)
      }
    }
  })
}

const a = { ios: { name: 'Codync a', serial: 'UDID-A', on: true } }
/** Beside sandbox a's phone: sandbox b's, and someone's own. */
const running = {
  ios: [{ name: 'iPhone 17', serial: 'UDID-OWN', on: true }, { name: 'Codync b', serial: 'UDID-B', on: true }, a.ios],
}
const others = ['iPhone 17', 'Codync b']
const stop = (mac, extra) => mac.run('tools/stop-port.mjs', ['--sandbox', '--dir', dirname(mac.home), '--name', 'a'], extra)

test('stopping a sandbox stops its phone and no other, and again is safe', { skip }, () => {
  const mac = computer(running)
  sandbox(mac.home, 'a', dirname(mac.home))
  const first = stop(mac)
  assert.equal(first.status, 0, first.stderr)
  assert.equal(first.stdout, 'Stopped iPhone simulator Codync a\n')
  assert.deepEqual(mac.on('ios'), others)
  assert.deepEqual(stop(mac), { status: 0, stdout: '', stderr: '' })
  assert.deepEqual(mac.log('ios'), ['stopped UDID-A'])
})

test("a sandbox whose name no phone can have stops without a word about phones", { skip }, () => {
  const mac = computer(running)
  sandbox(mac.home, 'a..b', dirname(mac.home))
  assert.deepEqual(mac.run('tools/stop-port.mjs', ['--sandbox', '--dir', dirname(mac.home), '--name', 'a..b']), { status: 0, stdout: '', stderr: '' })
})

test("another worktree's sandbox of that name keeps its phone", { skip }, () => {
  const mac = computer(running)
  sandbox(mac.home, 'a', '/another/worktree')
  assert.equal(stop(mac).stdout, 'No matching sandbox in this worktree.\n')
  assert.equal(mac.on('ios').length, 3)
})

for (const [why, extra, left] of [
  ['simctl can\'t list', { FAIL: 'list' }, /simctl list broke/],
  ['the simulator won\'t shut down', { FAIL: 'shutdown' }, /simctl shutdown broke/],
]) {
  test(`a phone that doesn't stop fails the stop: ${why}`, { skip }, () => {
    const mac = computer(running)
    sandbox(mac.home, 'a', dirname(mac.home))
    const { status, stderr } = stop(mac, extra)
    assert.notEqual(status, 0)
    assert.match(stderr, left)
    assert.deepEqual(mac.on('ios'), running.ios.map((d) => d.name))
  })
}

test('a computer without simulators says so, and still stops the sandbox', { skip }, () => {
  const linux = computer({ xcrun: false })
  for (const command of ['start', 'serial', 'stop', 'delete']) {
    const { status, stdout, stderr } = linux.run('tools/ios-simulator.mjs', [command, 'a'])
    assert.deepEqual([status, stdout], [1, ''], command)
    assert.match(stderr, process.platform === 'darwin' ? /needs Xcode/ : /needs a Mac/)
  }
  sandbox(linux.home, 'a', dirname(linux.home))
  assert.deepEqual(stop(linux), { status: 0, stdout: '', stderr: '' })
})

/** Clerk, for the helper's own requests: the sandbox's account exists, and its next token is `ticket-1`. */
const CLERK = `data:text/javascript,globalThis.fetch = async (url) => Response.json(url.endsWith('/sign_in_tokens') ? { token: 'ticket-1' } : [{ id: 'user_1' }])`

for (const [kind, data] of Object.entries({ ios: 'tmp' })) {
  const signIn = (says) => {
    const mac = computer(running)
    sandbox(mac.home, 'a', root)
    // What an earlier sign-in left.
    mkdirSync(join(mac.home, data))
    writeFileSync(join(mac.home, data, 'dev-sign-in-outcome'), 'earlier@example.com')
    const result = mac.node(['--import', CLERK, join(root, 'apps/desktop/tools/phone-account.mjs'), `--${kind}`, '--name', 'a'], { CODYNC_CLERK_SECRET_KEY: 'sk_test_x', SAYS: says })
    return { ...result, log: mac.log(kind) }
  }

  test(`${kind}: signing the sandbox's phone in ends once its app is in the account`, { skip }, () => {
    const { status, stdout, stderr, log } = signIn('sandbox-a+clerk_test@example.com')
    assert.equal(status, 0, stderr)
    assert.equal(stdout, `Signed the ${phones[kind].kind} ${a[kind].serial} into sandbox-a+clerk_test@example.com (sandbox a).\n`)
    assert.deepEqual(log, ['token ticket-1'])
  })

  test(`${kind}: a phone whose app didn't get into the account fails with what the app says`, { skip }, () => {
    for (const says of ["Couldn't sign in to the test account: the ticket expired", 'someone@example.com']) {
      const { status, stdout, stderr } = signIn(says)
      assert.deepEqual([status, stdout], [1, ''])
      assert.ok(stderr.includes(`isn't in sandbox-a+clerk_test@example.com. Its app says: ${says}\n`), stderr)
    }
  })
}

test('npm run dev names a running phone and its serial, else the command that starts it', { skip }, () => {
  const mac = computer({ ios: [a.ios, { name: 'Codync off', serial: 'UDID-OFF', on: false }] })
  const hints = (name, extra) => {
    const code = `import { phoneHint, phonesHere } from '${join(root, 'tools/sandbox-phones.mjs')}'; for (const p of phonesHere()) console.log(phoneHint(p, '${name}'))`
    return mac.node(['--input-type=module', '-e', code], extra).stdout.trim().split('\n')
  }
  assert.deepEqual(hints('a'), ['"Codync a" UDID-A'])
  assert.deepEqual(hints('new'), ['node tools/ios-simulator.mjs start new  (makes "Codync new" first)'])
  assert.equal(hints('off')[0], 'node tools/ios-simulator.mjs start off')
  assert.match(hints('a', { FAIL: 'list' })[0], /^node tools\/ios-simulator.mjs start a {2}\(.*simctl list broke/)
})

test("the Maestro runner finds the sandbox's phone, or says how to start it", { skip }, () => {
  const name = basename(root)
  const mac = computer({ ios: [{ ...a.ios, name: `Codync ${name}` }] })
  sandbox(mac.home, name, root)
  const devices = (...args) => mac.run('tools/maestro-run.mjs', ['--tags', 'smoke', '--dry-run', ...args])
  assert.match(devices().stdout, /--device UDID-A test/)
  assert.match(devices('--phones', 'ios').stdout, /--device UDID-A test/)
  assert.match(devices('--phones', 'windows').stderr, /No phone windows: --phones takes ios\./)
  assert.match(devices('--phones', '').stderr, /No phone to run on/)
  mac.setDevices('ios', [])
  assert.match(devices('--phones', 'ios').stderr, new RegExp(`No running iPhone simulator "Codync ${name}": \`node tools/ios-simulator.mjs start ${name}\` boots it`))
  // In CI too: another simulator that runs is never taken for it.
  mac.setDevices('ios', [{ name: 'test', serial: 'UDID-TEST', on: true }])
  assert.match(mac.run('tools/maestro-run.mjs', ['--tags', 'smoke', '--dry-run'], { CI: 'true' }).stderr, /No running iPhone simulator/)
})

test("the Maestro runner tests a named sandbox of this worktree's on that sandbox's phone, and no other worktree's", { skip }, () => {
  const mac = computer(running)
  sandbox(mac.home, 'a', root, { port: 19391 })
  sandbox(mac.home, 'b', '/another/worktree')
  const named = (name, phones) => mac.run('tools/maestro-run.mjs', ['--tags', 'smoke', '--dry-run', '--name', name, '--phones', phones])
  assert.match(named('a', 'ios').stdout, /--device UDID-A test .*HOST_PORT=19391/)
  assert.match(named('b', 'ios').stderr, /The sandbox b belongs to \/another\/worktree/)
})
