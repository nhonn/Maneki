import { MIN_HOST } from '@shared/compat'

/** The Clerk key and cloud this build signs in to (`vite.config.ts`). */
export const accountConfig = __ACCOUNT__

/** `Maneki-App`, sent on every request to the Codync cloud. */
export const appHeader = `web/${__VERSION__}; minHost=${MIN_HOST}`

/** The scheme of a computer's pairing link, which names the environment it belongs to. */
export const pairScheme = accountConfig.environment === 'main' ? 'maneki' : 'maneki-dev'

/** Where Clerk comes back to after a sign-in with a provider. */
export const CALLBACK_PATH = '/sign-in/callback'
