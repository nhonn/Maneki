import { b64url } from '@shared/bytes'
import type { Signer } from '@shared/channel/cloud-call'

// This browser's key in an account: Ed25519, made by WebCrypto and never extractable, so no script can read it, only
// ask for a signature while the page is open. Kept in IndexedDB, one per account.

const STORE = 'keys'

/** What an IndexedDB request answers. */
const answered = <T>(request: IDBRequest<T>) =>
  new Promise<T>((resolve, reject) => {
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error ?? new Error('IndexedDB failed'))
  })

let database: Promise<IDBDatabase> | null = null

function open(): Promise<IDBDatabase> {
  if (database) return database
  const request = indexedDB.open('codync-device', 1)
  request.onupgradeneeded = () => request.result.createObjectStore(STORE)
  database = answered(request)
  database.catch(() => (database = null))
  return database
}

const store = async (mode: IDBTransactionMode) => (await open()).transaction(STORE, mode).objectStore(STORE)

const signers = new Map<string, Promise<Signer>>()

async function load(userId: string): Promise<Signer> {
  let pair = (await answered((await store('readonly')).get(userId))) as CryptoKeyPair | undefined
  if (!pair) {
    const made = (await crypto.subtle.generateKey({ name: 'Ed25519' }, false, ['sign', 'verify'])) as CryptoKeyPair
    // Another tab may have made one meanwhile: the first kept is the one both use.
    const keys = await store('readwrite')
    pair = await new Promise<CryptoKeyPair>((resolve, reject) => {
      const kept = keys.get(userId)
      kept.onsuccess = () => {
        if (!kept.result) keys.put(made, userId)
      }
      keys.transaction.oncomplete = () => resolve((kept.result as CryptoKeyPair | undefined) ?? made)
      keys.transaction.onabort = () => reject(keys.transaction.error ?? new Error("Couldn't keep this browser's key"))
    })
  }
  const { publicKey, privateKey } = pair
  return {
    publicKey: b64url(new Uint8Array(await crypto.subtle.exportKey('raw', publicKey))),
    sign: async (message) => new Uint8Array(await crypto.subtle.sign('Ed25519', privateKey, message as BufferSource)),
  }
}

/** This browser's key in `userId`'s account, made on first use. */
export function deviceKey(userId: string): Promise<Signer> {
  let signer = signers.get(userId)
  if (!signer) {
    signer = load(userId)
    signers.set(userId, signer)
    signer.catch(() => signers.delete(userId))
  }
  return signer
}

/** Signing out: the cloud never takes a revoked key back, so the next sign-in makes a new one. */
export async function dropDeviceKey(userId: string) {
  signers.delete(userId)
  await answered((await store('readwrite')).delete(userId))
}
