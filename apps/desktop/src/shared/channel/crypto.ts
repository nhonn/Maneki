import { chacha20poly1305 } from '@noble/ciphers/chacha.js'
import { ed25519 } from '@noble/curves/ed25519.js'
import { hkdf } from '@noble/hashes/hkdf.js'
import { sha256 } from '@noble/hashes/sha2.js'
import { ml_kem768_x25519 as xwing } from '@noble/post-quantum/hybrid.js'
import { b64url, concat, randomBytes, unb64url, utf8 } from '../bytes.ts'

// The device side of the relay protocol's crypto (docs/reference/remote-relay.md §6), on @noble so the desktop app and
// the web app run the same code (X-Wing is ML-KEM-768 + X25519, @noble/post-quantum's `ml_kem768_x25519`). The device
// key itself stays with the app, which only signs with it.

const u64be = (n: number) => {
  const out = new Uint8Array(8)
  new DataView(out.buffer).setBigUint64(0, BigInt(n))
  return out
}

const computerIdRaw = (hostSignPub: Uint8Array) => sha256(hostSignPub).subarray(0, 16)

/** The size of an X-Wing ciphertext (§6.2), as the library defines it. */
const XWING_CIPHERTEXT = xwing.lengths.cipherText!

/** The device's account key: its raw Ed25519 public key, and signing with the private one. */
export interface DeviceKey {
  pub: Uint8Array
  sign(message: Uint8Array): Uint8Array | Promise<Uint8Array>
}

export interface ChannelKeys {
  d2h: Uint8Array
  h2d: Uint8Array
}

/**
 * §6.2 device side: `hello` to send (with a new X-Wing key for this connection, from `seed`), then `finish(welcome)`
 * checks the computer's signature, opens its X-Wing ciphertext and derives the keys.
 */
export async function deviceHello(device: DeviceKey, hostSignPub: Uint8Array, seed: Uint8Array = randomBytes(32), n: Uint8Array = randomBytes(32)) {
  const cid = computerIdRaw(hostSignPub)
  const eph = xwing.keygen(seed)
  const ekD = eph.publicKey
  const sig = await device.sign(concat(utf8('codync/hs1/v2'), cid, device.pub, ekD, n))
  return {
    hello: { t: 'hello', v: 2, dk: b64url(device.pub), ek: b64url(ekD), n: b64url(n), sig: b64url(sig) },
    finish(welcome: { ct: string; sig: string }): ChannelKeys {
      const ct = unb64url(welcome.ct)
      if (ct.length !== XWING_CIPHERTEXT) throw new Error('Bad key exchange.')
      const th = sha256(concat(utf8('codync/hs2/v2'), cid, device.pub, ekD, n, ct))
      if (!ed25519.verify(unb64url(welcome.sig), th, hostSignPub, { zip215: false })) throw new Error("The computer's signature doesn't match.")
      const ss = xwing.decapsulate(ct, eph.secretKey)
      const key = (info: string) => hkdf(sha256, ss, th, utf8(info), 32)
      return { d2h: key('codync/d2h/v2'), h2d: key('codync/h2d/v2') }
    },
  }
}

/** §4.2 B: what the device commits to before the computer shows its half of the code. */
export const sasCommit = (dk: Uint8Array, nD: Uint8Array) => sha256(concat(utf8('codync/sascommit/v1'), dk, nD))

/** The six digits both screens show while a device asks for access: neither side picks them alone (`sasCommit`). */
export function sasCode(hostSignPub: Uint8Array, dk: Uint8Array, nD: Uint8Array, nH: Uint8Array): string {
  return sixDigits(sha256(concat(utf8('codync/sas/v2'), hostSignPub, dk, nD, nH)))
}

/** The six digits a pairing device shows, which the computer shows too. */
export const pairCheckCode = (dk: Uint8Array, hostSignPub: Uint8Array) => sixDigits(sha256(concat(utf8('codync/pair-check/v1'), dk, hostSignPub)))

const sixDigits = (hash: Uint8Array) => String(new DataView(hash.buffer, hash.byteOffset).getUint32(0) % 1_000_000).padStart(6, '0')

// ---- frames (§6.3) ----

const CHUNK = 256 * 1024
const MAX_MESSAGE = 16 * 1024 * 1024
const nonce = (c: number) => concat(new Uint8Array(4), u64be(c))
const aad = (c: number) => concat(utf8('codync/frame/v1'), u64be(c))

function sealFrame(key: Uint8Array, c: number, final: boolean, chunk: Uint8Array): string {
  return b64url(chacha20poly1305(key, nonce(c), aad(c)).encrypt(concat(Uint8Array.of(final ? 0 : 1), chunk)))
}

function openFrame(key: Uint8Array, c: number, d: string): { final: boolean; chunk: Uint8Array } {
  const plain = chacha20poly1305(key, nonce(c), aad(c)).decrypt(unb64url(d))
  if (plain[0] !== 0 && plain[0] !== 1) throw new Error('Bad frame flag.')
  return { final: plain[0] === 0, chunk: plain.subarray(1) }
}

/** Both directions of one channel: counters, 256 KiB chunks and reassembly. */
export class FrameCodec {
  private sendC = 0
  private recvC = 0
  private parts: Uint8Array[] = []
  private size = 0
  private readonly keys: ChannelKeys

  constructor(keys: ChannelKeys) {
    this.keys = keys
  }

  seal(message: unknown): { t: 'f'; c: number; d: string }[] {
    const bytes = utf8(JSON.stringify(message))
    const out: { t: 'f'; c: number; d: string }[] = []
    for (let at = 0; at === 0 || at < bytes.length; at += CHUNK) {
      out.push({ t: 'f', c: this.sendC, d: sealFrame(this.keys.d2h, this.sendC, at + CHUNK >= bytes.length, bytes.subarray(at, at + CHUNK)) })
      this.sendC += 1
    }
    return out
  }

  /** The message once its last chunk arrives; throws on a counter gap, a bad tag or a message past 16 MiB. */
  open(frame: { c: number; d: string }): unknown {
    if (frame.c !== this.recvC) throw new Error(`Frame ${frame.c}, expected ${this.recvC}.`)
    const { final, chunk } = openFrame(this.keys.h2d, frame.c, frame.d)
    this.recvC += 1
    this.size += chunk.length
    if (this.size > MAX_MESSAGE) throw new Error('Message too large.')
    this.parts.push(chunk)
    if (!final) return undefined
    const message = JSON.parse(new TextDecoder().decode(concat(...this.parts))) as unknown
    this.parts = []
    this.size = 0
    return message
  }
}
