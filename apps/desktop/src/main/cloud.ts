import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign, type KeyObject } from 'node:crypto'
import { promises as fs } from 'node:fs'
import { join } from 'node:path'
import { app, ipcMain } from 'electron'
import { cloudCall, type CloudResult, type Signer } from '../shared/channel/cloud-call'
import { appHeader } from '../shared/compat'
import type { AccountService } from './account'
import { readSealed, writeSealed } from './sealed-file'

/**
 * The Codync cloud's user-facing `/v1` API (§8.4) with this install's device key (§3.2): an
 * Ed25519 key per account, kept only sealed with the OS's encryption (`sealed-file`), that signs `Maneki-Sig` (§5).
 */

const b64url = (b: Buffer) => b.toString('base64url')

/** `Maneki-App` for this build. */
export const appVersionHeader = () => appHeader(app.getVersion())

const identities = new Map<string, Signer>()

const keyPath = (userId: string) => join(app.getPath('userData'), `device-key-${createHash('sha256').update(userId).digest('hex').slice(0, 16)}.bin`)

/** This install's device key for `userId`'s account, made on first use. */
export async function identity(userId: string): Promise<Signer> {
  const cached = identities.get(userId)
  if (cached) return cached
  const path = keyPath(userId)
  const sealed = await readSealed(path, 'device_key')
  const seed = sealed === null ? null : Buffer.from(sealed, 'base64url')
  let key: KeyObject
  if (seed?.length === 32) {
    key = createPrivateKey({ key: { kty: 'OKP', crv: 'Ed25519', d: b64url(seed), x: publicFromSeed(seed) }, format: 'jwk' })
  } else {
    key = generateKeyPairSync('ed25519').privateKey
    const d = (key.export({ format: 'jwk' }) as { d: string }).d
    await writeSealed(path, d, 'device_key')
  }
  const publicKey = (key.export({ format: 'jwk' }) as { x: string }).x
  const made: Signer = { publicKey, sign: (message) => sign(null, message, key) }
  identities.set(userId, made)
  return made
}

/** The raw Ed25519 public key (b64url) of a 32-byte seed. */
function publicFromSeed(seed: Buffer) {
  // PKCS#8 wrapping of an Ed25519 seed: the fixed 16-byte prefix + the seed.
  const der = Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed])
  const pub = createPublicKey(createPrivateKey({ key: der, format: 'der', type: 'pkcs8' }))
  return (pub.export({ format: 'jwk' }) as { x: string }).x
}

/**
 * Signing out: the account drops this install's device, with its grants and requests (iOS and Android
 * `revokeThisDevice`). `token` was taken before Clerk signed out: it stays valid until it expires. Best effort, a short wait.
 */
export async function revokeThisDevice(base: string, token: string, userId: string) {
  if (!identities.has(userId) && !(await fs.stat(keyPath(userId)).catch(() => null))) return
  const app = appVersionHeader()
  const publicKey = (await identity(userId)).publicKey
  const list = await cloudCall({ base, token, app, method: 'GET', path: 'v1/devices', signer: null, timeoutMs: 5_000 })
  const devices = list.ok ? ((list.value.devices ?? []) as { deviceId: string; deviceKey: string }[]) : []
  const device = devices.find((d) => d.deviceKey === publicKey)
  if (device) await cloudCall({ base, token, app, method: 'DELETE', path: `v1/devices/${device.deviceId}`, signer: null, timeoutMs: 5_000 })
}

/** Leaving an account here (signing out, deleting it): its device key goes, since the cloud never takes a revoked key back. */
export async function dropDeviceKey(userId: string) {
  identities.delete(userId)
  await fs.rm(keyPath(userId), { force: true }).catch((error: unknown) => console.error('cloud: could not delete the device key', error))
}

/** One `/v1` request as the signed-in user; `signed` adds this device's `Maneki-Sig`. */
export async function cloudRequest(account: AccountService, method: string, path: string, body: unknown, signed: boolean): Promise<CloudResult> {
  const base = account.state.cloudURL
  const user = account.state.user
  if (!base || !user) return { ok: false, error: { status: 0, code: 'signedOut', message: 'Sign in again to reach your account.' } }
  let token: string
  try {
    token = await account.sessionToken()
  } catch (error) {
    return { ok: false, error: { status: 401, code: 'signedOut', message: error instanceof Error ? error.message : 'Sign in again to reach your account.' } }
  }
  return cloudCall({ base, token, app: appVersionHeader(), method, path, body, signer: signed ? await identity(user.userId) : null })
}

export function registerCloud(account: AccountService) {
  ipcMain.handle('cloud:request', (_e, method: string, path: string, body: unknown, signed: boolean) => cloudRequest(account, method, path, body, signed))
}
