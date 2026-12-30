import { sha256 } from '@noble/hashes/sha2.js'
import { b64url, concat, unb64url, utf8 } from '@shared/bytes'
import { deviceHello, FrameCodec, pairCheckCode } from '@shared/channel/crypto'
import type { Socket } from '@shared/channel/relay-channel'
import { cloudRequest, openRelay } from './cloud'
import { pairScheme } from './config'
import { deviceKey } from './device-key'

// Pairing with a computer from its link, short code or QR code (docs/reference/remote-relay.md §4.1), over the Codync
// relay only: a browser reaches no other address. The computer asks its user when it's in no account yet.

/** Longer than the computer's own question stays open. */
const ANSWER_MS = 150_000
const NAME_LENGTH = 40

export interface PairingLink {
  computerId: string
  name: string
  /** The computer's Ed25519 key (b64url), which `computerId` is made of. */
  signKey: string
  code: string
}

export class PairingError extends Error {
  /** `refused`: the computer said no. */
  readonly refused: boolean

  constructor(message: string, refused = false) {
    super(message)
    this.refused = refused
  }
}

const bytes = (text: string | null, length: number) => {
  try {
    const raw = unb64url(text ?? '')
    return raw.length === length ? raw : null
  } catch {
    return null
  }
}

/** A name from outside as one short line, so it can't push the question's own words away. */
function shownName(name: string, computerId: string) {
  const line = name.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\s]+/gu, ' ').trim()
  return line.length > NAME_LENGTH ? `${line.slice(0, NAME_LENGTH)}…` : line || computerId
}

export function parsePairing(text: string): PairingLink {
  let url: URL
  try {
    url = new URL(text.trim())
  } catch {
    throw new PairingError("That isn't a Codync pairing code.")
  }
  if (url.protocol !== `${pairScheme}:` || url.host !== 'pair') throw new PairingError("That isn't a Codync pairing code.")
  const q = url.searchParams
  if (q.get('v') !== '4') throw new PairingError('Update Codync on your computer, then show a new pairing code.')
  const signKey = bytes(q.get('sk'), 32)
  const code = bytes(q.get('code'), 16)
  const computerId = q.get('id') ?? ''
  if (!signKey || !code || b64url(sha256(signKey).subarray(0, 16)) !== computerId) {
    throw new PairingError('This pairing code is damaged. Show a new one on your computer.')
  }
  return { computerId, name: shownName(q.get('name') ?? '', computerId), signKey: b64url(signKey), code: b64url(code) }
}

/** A short code (`QRTX-4821`, its dash and case optional) as the cloud keeps it; null for anything else. */
const shortCode = (text: string) => {
  const match = /^\s*([a-z]{4})[- ]?(\d{4})\s*$/i.exec(text)
  return match ? `${match[1]!.toUpperCase()}-${match[2]}` : null
}

/** What was pasted or typed, as a checked pairing link. */
export async function readPairing(text: string): Promise<PairingLink> {
  const short = shortCode(text)
  if (!short) return parsePairing(text)
  const found = await cloudRequest('GET', `v1/pairing-codes/${short}`)
  if (!found.ok) {
    throw new PairingError(found.error.status === 404 ? 'No computer shows this code now. Show a new one.' : (found.error.message ?? "Couldn't look up this code."))
  }
  return parsePairing(String(found.value.link))
}

/** The six digits the computer shows while it asks whether to let this browser in. */
export const checkCode = async (userId: string, link: PairingLink) =>
  pairCheckCode(unb64url((await deviceKey(userId)).publicKey), unb64url(link.signKey))

/** The cloud's answer, or its failure as this pairing's. */
async function cloud(path: string, body: unknown, signed: boolean) {
  const res = await cloudRequest('POST', path, body, signed)
  if (!res.ok) throw new PairingError(res.error.message ?? "Couldn't reach your Codync account.")
  return res.value
}

/** Pairs this browser with the link's computer, and puts the computer in the account when its user agrees. The browser
 * must be registered with the account already. */
export async function pair(userId: string, link: PairingLink, browserName: string): Promise<{ name: string }> {
  const [{ certificate }, claim] = await Promise.all([cloud('v1/devices/certificate', {}, true), cloud('v1/claims', {}, false)])
  const offer = b64url(sha256(concat(utf8('codync/offer/v1'), unb64url(link.code))).subarray(0, 16))
  const id = await deviceKey(userId)
  // Before the socket opens, so nothing it says goes by unheard.
  const hello = await deviceHello({ pub: unb64url(id.publicKey), sign: id.sign }, unb64url(link.signKey))
  const body = { code: link.code, name: browserName, platform: 'web', certificate, claim: { claimId: claim.claimId, nonce: claim.nonce } }
  const answer = await exchange(await openRelay(userId, link.computerId, `&pair=${offer}`), hello, body)
  if (answer.claim) await cloud(`v1/claims/${String(claim.claimId)}/complete`, answer.claim, false)
  return { name: typeof answer.name === 'string' ? answer.name : link.name }
}

type Answer = { name?: unknown; claim?: unknown }

/** The one `pair` request over `socket`: hello once the computer is there, then the request, then its answer. */
function exchange(socket: Socket, hello: Awaited<ReturnType<typeof deviceHello>>, body: unknown): Promise<Answer> {
  let codec: FrameCodec | null = null
  let greeted = false
  return new Promise<Answer>((resolve, reject) => {
    const finish = (settle: () => void) => {
      clearTimeout(timer)
      settle()
      socket.close(1000)
    }
    const fail = (message: string, refused = false) => finish(() => reject(new PairingError(message, refused)))
    const timer = setTimeout(() => fail('The computer did not answer in time. Show a new code and try again.'), ANSWER_MS)
    const send = (wire: unknown) => socket.send(JSON.stringify(wire))

    const read = (wire: Record<string, unknown>) => {
      if (wire.t === 'presence' && wire.online === true && !greeted) {
        greeted = true
        send({ ...hello.hello, pair: true })
      } else if (wire.t === 'reject') {
        fail(typeof wire.message === 'string' ? wire.message : 'The computer turned this browser away.', true)
      } else if (wire.t === 'welcome' && !codec) {
        codec = new FrameCodec(hello.finish(wire as { ct: string; sig: string }))
        for (const frame of codec.seal({ id: 1, m: 'pair', b: body })) send(frame)
      } else if (wire.t === 'f' && codec) {
        const inner = codec.open(wire as { c: number; d: string }) as { id?: number; ok?: Answer; err?: { message?: string } } | undefined
        if (inner?.id !== 1) return
        if (inner.ok) finish(() => resolve(inner.ok!))
        else fail(inner.err?.message ?? 'The computer turned this browser away.', true)
      }
    }
    socket.addEventListener('message', (event) => {
      try {
        read(JSON.parse(String(event.data)) as Record<string, unknown>)
      } catch (error) {
        console.warn('pairing: bad message', error)
        fail("The computer's answer couldn't be verified. Show a new code and try again.")
      }
    })
    socket.addEventListener('close', () => fail('This pairing code expired, or the computer is offline. Show a new one.'))
  })
}
