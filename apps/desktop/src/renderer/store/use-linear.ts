import type { LinearStatus } from '@shared/linear'
import { useFetched } from '../lib/use-fetched'
import type { BotStore } from './bot-store'

/** The computer's Linear connection as it was when this showed; null until known, and where there is none to use. */
export function useLinear(store: BotStore): LinearStatus | null {
  const online = store.connection.kind === 'online'
  const { fetched } = useFetched(() => (store.hasLinear && online ? store.linearStatus() : null), [store, store.hasLinear, online])
  return store.hasLinear && fetched?.connected ? fetched : null
}
