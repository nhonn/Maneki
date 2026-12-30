import { ipcMain } from 'electron'
import { requestAccess, type AccessResult } from '../shared/channel/access-request'
import type { AccountService } from './account'
import { cloudRequest, identity } from './cloud'

/** Asks a Codync Cloud computer for access, which approves this account's devices by itself: nobody compares the code. */
async function askForAccess(account: AccountService, computerId: string): Promise<AccessResult> {
  const user = account.state.user
  if (!user) return { ok: false, error: { status: 0, code: 'signedOut', message: 'Sign in again to reach your account.' } }
  return requestAccess({
    computerId,
    deviceKey: (await identity(user.userId)).publicKey,
    request: (method, path, body, signed = false) => cloudRequest(account, method, path, body, signed),
  })
}

export function registerCloudAccess(account: AccountService) {
  ipcMain.handle('cloud:requestAccess', (_e, computerId: string) => askForAccess(account, computerId))
}
