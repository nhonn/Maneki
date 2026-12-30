import { intlLocale, savedLanguage, systemLanguage } from '@shared/l10n'
import { clock } from '@desktop/lib/clock'
import { relativeTime } from '@desktop/views/chat/chat-items'
import { trNow } from '@desktop/lib/tr-now'

/** The app's words in the language saved here (the desktop app's own dictionary). */
export const tr = trNow

const locale = () => intlLocale(savedLanguage(), systemLanguage())

export const dateTime = (at: number) => new Date(at).toLocaleString(locale(), { dateStyle: 'medium', timeStyle: 'short' })
export const separatorTime = (at: number) => relativeTime.separator(at, tr)
export const elapsed = (since: number, now: number) => clock(Math.max(0, now - since) / 1000)
