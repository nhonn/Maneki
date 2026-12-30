import type { BotStore } from '@desktop/store/bot-store'

/** The option of `entryId` on its way to the computer, if one is. */
export const isAnswering = (store: BotStore, entryId: string): string | null => store.answering.get(entryId) ?? null
