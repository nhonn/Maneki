import type { Clerk } from '@clerk/clerk-js'
import type { SignInEnd, SignInProvider } from '@shared/analytics'
import type { AccountState } from '@shared/ipc'
import { accountConfig, CALLBACK_PATH } from './config'

// The Codync account in a browser: Clerk keeps the session, this app draws the buttons. A sign-in leaves the page for
// the provider and comes back to `CALLBACK_PATH`.

/** Loaded beside the page, not in its first script: it is by far the largest part of it. */
let clerk: Clerk | null = null
const configured = accountConfig.clerkPublishableKey !== ''
const listeners = new Set<(state: AccountState) => void>()

let state: AccountState = {
  ready: !configured,
  configured,
  busy: false,
  error: null,
  user: null,
  cloudURL: accountConfig.cloudURL || null,
}

function update(change: Partial<AccountState>) {
  state = { ...state, ...change }
  for (const listener of listeners) listener(state)
}

const said = (error: unknown) => (error instanceof Error ? error.message : String(error))

function readUser() {
  const user = clerk?.user
  update({ user: user ? { userId: user.id, email: user.primaryEmailAddress?.emailAddress ?? null, avatarURL: user.hasImage ? user.imageUrl : null } : null })
}

export const accountState = () => state

export function onAccount(listener: (state: AccountState) => void) {
  listeners.add(listener)
  return () => void listeners.delete(listener)
}

/** Restores the session, and finishes the sign-in the page came back from. */
export async function startAccount() {
  if (!configured) return
  try {
    const { Clerk } = await import('@clerk/clerk-js')
    clerk = new Clerk(accountConfig.clerkPublishableKey)
    await clerk.load()
    if (location.pathname === CALLBACK_PATH) {
      await clerk.handleRedirectCallback({ signInFallbackRedirectUrl: '/', signUpFallbackRedirectUrl: '/' }, async () => {})
      history.replaceState(null, '', '/')
    }
  } catch (error) {
    if (location.pathname === CALLBACK_PATH) history.replaceState(null, '', '/')
    update({ error: said(error) })
  }
  readUser()
  // Another tab signed in or out, too.
  clerk?.addListener(readUser)
  update({ ready: true })
}

/** Leaves for the provider; answers only when that failed. */
export async function signIn(provider: SignInProvider): Promise<SignInEnd | null> {
  update({ busy: true, error: null })
  try {
    if (!clerk?.client) throw new Error('Sign-in is unavailable. Check your connection and reload.')
    await clerk.client.signIn.authenticateWithRedirect({
      strategy: `oauth_${provider}`,
      redirectUrl: new URL(CALLBACK_PATH, location.origin).href,
      redirectUrlComplete: new URL('/', location.origin).href,
    })
    return null
  } catch (error) {
    update({ busy: false, error: said(error) })
    return { reason: 'error', cause: configured ? 'provider' : 'not_configured' }
  }
}

export async function signOut() {
  await clerk?.signOut()
  readUser()
}

export async function deleteAccount(): Promise<boolean> {
  try {
    await clerk?.user?.delete()
  } catch (error) {
    update({ error: said(error) })
    return false
  }
  readUser()
  return true
}

/** The session's JWT for the Codync cloud. */
export async function sessionToken(): Promise<string> {
  const token = await clerk?.session?.getToken()
  if (!token) throw new Error('Sign in again to reach your account.')
  return token
}
