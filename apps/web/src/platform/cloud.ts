import { cloudCall, signatureHeader, type CloudResult } from '@shared/channel/cloud-call'
import type { Socket } from '@shared/channel/relay-channel'
import { b64url, utf8 } from '@shared/bytes'
import { accountState, sessionToken } from './account'
import { accountConfig, appHeader } from './config'
import { deviceKey, dropDeviceKey } from './device-key'

/** One `/v1` request as the signed-in user; `signed` adds this browser's `Maneki-Sig`. */
export async function cloudRequest(method: string, path: string, body?: unknown, signed = false): Promise<CloudResult> {
  const user = accountState().user
  try {
    if (!user) throw new Error('Sign in again to reach your account.')
    const token = await sessionToken()
    const signer = signed ? await deviceKey(user.userId) : null
    return await cloudCall({ base: accountConfig.cloudURL, token, app: appHeader, method, path, body, signer })
  } catch (error) {
    return { ok: false, error: { status: 401, code: 'signedOut', message: error instanceof Error ? error.message : null } }
  }
}

/** Opens a relay socket to `computerId`, signed with this browser's key; `query` is the rest of its address. A browser
 * can't set headers on a socket, so what other apps send in them goes as subprotocols (cloud/src/browser.ts). */
export async function openRelay(userId: string, computerId: string, query = ''): Promise<Socket> {
  const url = new URL(`v1/relay/device/${computerId}?v=1${query}`, `${accountConfig.cloudURL}/`)
  const sig = await signatureHeader(await deviceKey(userId), 'GET', url)
  url.protocol = url.protocol === 'http:' ? 'ws:' : 'wss:'
  return new WebSocket(url, ['codync.v1', `maneki-sig.${b64url(utf8(sig))}`, `maneki-app.${b64url(utf8(appHeader))}`])
}

/** Takes this browser out of the account before it signs out: its access ends at every computer, and its key is dropped. */
export async function leaveAccount(userId: string) {
  const { publicKey } = await deviceKey(userId)
  const listed = await cloudRequest('GET', 'v1/devices')
  const devices = listed.ok ? ((listed.value.devices ?? []) as { deviceId: string; deviceKey: string }[]) : []
  const mine = devices.find((d) => d.deviceKey === publicKey)
  if (mine) await cloudRequest('DELETE', `v1/devices/${mine.deviceId}`)
  await dropDeviceKey(userId)
}
