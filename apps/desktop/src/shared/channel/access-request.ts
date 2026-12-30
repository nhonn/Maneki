import { b64url, randomBytes, unb64url } from '../bytes.ts'
import type { CloudFailure, CloudResult } from './cloud-call.ts'
import { sasCode, sasCommit } from './crypto.ts'

// Asking an account computer for access (docs/reference/remote-relay.md §4.2 B): commit to a nonce, reveal it
// once the computer answered with its own. A Codync Cloud computer approves this account's devices by itself; at any
// other one a person compares the code. The nonce never leaves this function before the reveal.

const POLL_MS = 1500

type Status = { status: string; hostNonce?: string }

export type AccessResult = { ok: true; value: { status: string } } | { ok: false; error: CloudFailure }

export interface AccessRequest {
  computerId: string
  /** The device's public key (b64url). */
  deviceKey: string
  request(method: string, path: string, body?: unknown, signed?: boolean): Promise<CloudResult>
  /** The code to compare with the computer's, once both nonces are known; `signKey` is the computer's key (b64url). */
  compare?: { signKey: string; onCode(code: string): void }
}

export async function requestAccess({ computerId, deviceKey, request, compare }: AccessRequest): Promise<AccessResult> {
  const nD = randomBytes(32)
  const dk = unb64url(deviceKey)
  const created = await request('POST', `v1/computers/${computerId}/access-requests`, { commit: b64url(sasCommit(dk, nD)) }, true)
  if (!created.ok) return created
  const requestId = String(created.value.requestId)
  const expiresAt = Number(created.value.expiresAt)
  /** The request's status once `done` accepts it, or a settled one; null once it expired here. */
  const wait = async (done: (s: Status) => boolean): Promise<{ ok: true; value: Status } | { ok: false; error: CloudFailure } | null> => {
    while (Date.now() < expiresAt) {
      const res = await request('GET', `v1/access-requests/${requestId}`)
      if (!res.ok) return res
      const s = res.value as unknown as Status
      if (s.status !== 'pending' || done(s)) return { ok: true, value: s }
      await new Promise((r) => setTimeout(r, POLL_MS))
    }
    return null
  }
  const answered = await wait((s) => !!s.hostNonce)
  if (answered?.ok && answered.value.status === 'pending') {
    const revealed = await request('POST', `v1/access-requests/${requestId}/reveal`, { nonce: b64url(nD) }, true)
    if (!revealed.ok) return revealed
    compare?.onCode(sasCode(unb64url(compare.signKey), dk, nD, unb64url(answered.value.hostNonce!)))
    const decided = await wait(() => false)
    if (decided) return decided.ok ? { ok: true, value: { status: decided.value.status } } : decided
  } else if (answered) {
    return answered.ok ? { ok: true, value: { status: answered.value.status } } : answered
  }
  // Nobody answered in time: take the request back, so the computer's list doesn't keep it.
  await request('DELETE', `v1/access-requests/${requestId}`)
  return { ok: true, value: { status: 'expired' } }
}
