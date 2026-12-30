import { b64url, randomBytes, utf8 } from '../bytes.ts'
import { sha256 } from '@noble/hashes/sha2.js'

// One request to the Codync cloud's user-facing `/v1` API (docs/reference/remote-relay.md §5, §8.4): the session's JWT,
// the app's version and, for a `signed` one, this device's `Maneki-Sig`.

/** This device's key in an account: its raw Ed25519 public key (b64url), and signing with the private one. */
export interface Signer {
  publicKey: string
  sign(message: Uint8Array): Uint8Array | Promise<Uint8Array>
}

export interface CloudFailure {
  status: number
  code: string
  message: string | null
}

export type CloudResult = { ok: true; value: Record<string, unknown> } | { ok: false; error: CloudFailure }

/** `Maneki-Sig: v=1,kid,ts,nonce,sig` over method, authority, path and the body's hash. */
export async function signatureHeader(signer: Signer, method: string, url: URL, body: Uint8Array = new Uint8Array()): Promise<string> {
  const ts = Date.now()
  const nonce = b64url(randomBytes(16))
  const input = ['maneki-sig-v1', method.toUpperCase(), url.host.toLowerCase(), `${url.pathname || '/'}${url.search}`, String(ts), nonce, b64url(sha256(body))].join('\n')
  return `v=1,kid=${signer.publicKey},ts=${ts},nonce=${nonce},sig=${b64url(await signer.sign(utf8(input)))}`
}

export interface CloudCall {
  base: string
  /** The signed-in session's JWT. */
  token: string
  /** `Maneki-App` (`appHeader`). */
  app: string
  method: string
  path: string
  body?: unknown
  /** Signs the request with this device's key; null for one that needs none. */
  signer: Signer | null
  timeoutMs?: number
}

export async function cloudCall({ base, token, app, method, path, body, signer, timeoutMs = 20_000 }: CloudCall): Promise<CloudResult> {
  const url = new URL(path.replace(/^\//, ''), `${base}/`)
  const payload = body === undefined ? undefined : JSON.stringify(body)
  const headers: Record<string, string> = { Authorization: `Bearer ${token}`, 'Maneki-App': app }
  if (payload !== undefined) headers['Content-Type'] = 'application/json'
  if (signer) headers['Maneki-Sig'] = await signatureHeader(signer, method, url, utf8(payload ?? ''))
  try {
    const res = await fetch(url, { method, headers, body: payload, signal: AbortSignal.timeout(timeoutMs) })
    const text = await res.text()
    const json = text ? (JSON.parse(text) as Record<string, unknown>) : {}
    if (!res.ok) {
      const e = (json.error ?? {}) as { code?: string; message?: string }
      return { ok: false, error: { status: res.status, code: e.code ?? `http${res.status}`, message: e.message ?? null } }
    }
    return { ok: true, value: json }
  } catch {
    return { ok: false, error: { status: 0, code: 'unreachable', message: "Can't reach the Codync cloud. Check your connection." } }
  }
}
