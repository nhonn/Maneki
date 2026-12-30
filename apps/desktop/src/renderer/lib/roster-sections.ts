import type { Dot } from '../../shared/dot.ts'
import { chatsDot } from './notification-dot.ts'
import { orderedSections } from './roster-section-order.ts'
import { rosterBand } from './computer-roster.ts'
import { BOT_STATUS_GROUPS, botStatusGroup, type BotStatusGroup } from '../../shared/work.ts'

/** What placing a bot in the roster reads: its pin, its section (its department) and its chat's notification dot. */
interface Placed {
  pinned: boolean
  section?: string
  dot: Dot | null
}

/** One line of a computer's roster: a bot's row, a section header holding its rows, or the "Bots" label. */
export type RosterLine<T> =
  | { kind: 'row'; item: T }
  | { kind: 'section'; name: string; count: number; dot: Dot | null; folded: boolean; items: T[] }
  | { kind: 'label' }

/**
 * A computer's roster (already in roster order, hidden bots left out) as lines: the pinned rows, then
 * each section by name with its rows, then rows without a section, under a "Bots" label when there are
 * sections. A pinned bot shows only on top. A folded section still holds its rows, so its fold can
 * animate.
 */
export function rosterLines<T extends { bot: Placed }>(items: T[], folded: readonly string[], order: readonly string[] = []): RosterLine<T>[] {
  const row = (item: T): RosterLine<T> => ({ kind: 'row', item })
  const groups = rosterGroups(items, folded, order)
  const labeled = groups.some((group) => group.name !== '')
  return [...items.filter((item) => item.bot.pinned).map(row), ...groups.flatMap((group): RosterLine<T>[] =>
    group.name !== '' ? [group] : [...(labeled ? [{ kind: 'label' } as const] : []), ...group.items.map(row)])]
}

/** The same whole groups for rendering, keyboard navigation, dragging, and renaming. */
export function rosterGroups<T extends { bot: Placed }>(items: T[], folded: readonly string[], order: readonly string[] = []): Extract<RosterLine<T>, { kind: 'section' }>[] {
  const unpinned = items.filter((item) => !item.bot.pinned)
  const names = [...sectionNames(unpinned.map((item) => item.bot)), ...(unpinned.some((item) => !item.bot.section) ? [''] : [])]
  return orderedSections(names, order).map((name) => {
    const rows = unpinned.filter((item) => (item.bot.section ?? '') === name)
    return { kind: 'section', name, count: rows.length, dot: chatsDot(rows.map((item) => item.bot)), folded: name !== '' && folded.includes(name), items: rows }
  })
}

/** A block's Hidden section: its bots (a computer's `hiddenBots`, or several computers' at once) by name, as the
 * user's language sorts them; its rows are on screen only while it's `open`. */
export function hiddenSection<T extends { bot: { name: string } }>(items: T[], open: boolean): { items: T[]; open: boolean; shown: T[] } {
  const sorted = [...items].sort((a, b) => a.bot.name.localeCompare(b.bot.name))
  return { items: sorted, open, shown: open ? sorted : [] }
}

/** The rows on screen, top to bottom: a folded section's rows are left out. */
export function shownRows<T>(lines: RosterLine<T>[]): T[] {
  return lines.flatMap((line) => (line.kind === 'row' ? [line.item] : line.kind === 'label' || line.folded ? [] : line.items))
}

/** Every bot of a computer's roster in the order its rows are on screen, folded sections included: the pinned ones,
 * then section by section in the user's order. */
export function rosterRows<T extends { bot: Placed }>(items: T[], order: readonly string[] = []): T[] {
  return shownRows(rosterLines(items, [], order))
}

/** The section a bot shows in: none for pinned bots, which stay on top (terminal `Bot::shown_section`). */
export function shownSection(bot: Pick<Placed, 'pinned' | 'section'>): string | undefined {
  return bot.pinned ? undefined : bot.section || undefined
}

/** Whether a drag (or Alt+↑/↓) may move one bot past another: the same band (pinned, the rest), the same section
 * shown and, with Group by status on (`statusOf`), the same status group. */
export function sameRosterGroup<B extends Pick<Placed, 'pinned' | 'section'>>(a: B, b: B, statusOf?: (bot: B) => BotStatusGroup | null): boolean {
  return rosterBand(a) === rosterBand(b) && shownSection(a) === shownSection(b) && statusOf?.(a) === statusOf?.(b)
}

/** The status group (`botStatusGroup`) a bot shows under in its section with Group by status on; null for a pinned one,
 * which stays where the user put it. */
export function rosterStatus(bot: Parameters<typeof botStatusGroup>[0] & Pick<Placed, 'pinned' | 'section'>): BotStatusGroup | null {
  return bot.pinned ? null : botStatusGroup(bot)
}

/** `items` stood by status group (`BOT_STATUS_GROUPS`), each group in its own order, after the pinned ones. */
export function byStatusGroup<T extends { bot: Parameters<typeof rosterStatus>[0] }>(items: T[]): T[] {
  const rank = (item: T) => {
    const group = rosterStatus(item.bot)
    return group ? BOT_STATUS_GROUPS.indexOf(group) : -1
  }
  return [...items].sort((a, b) => rank(a) - rank(b))
}

/** A section's bots under their status headings (`BOT_STATUS_GROUPS`'s order, each in `items`' order), the
 * groups with none left out. */
export function statusRuns<T extends { bot: B }, B>(items: T[], statusOf: (bot: B) => BotStatusGroup | null): { group: BotStatusGroup; items: T[] }[] {
  return BOT_STATUS_GROUPS.map((group) => ({ group, items: items.filter((item) => statusOf(item.bot) === group) }))
    .filter((run) => run.items.length)
}

/**
 * The user's order (`manual`, keys) after a drag in a list shown stood by `groupOf` (`shown`, keys): each group's
 * bots take the places that group held, in `shown`'s order, so the groups the list stands by never leak into the
 * order kept. A key in only one of them (a bot added or gone meanwhile) keeps its place.
 */
export function keepPlaces<G>(manual: readonly string[], shown: readonly string[], groupOf: (key: string) => G): string[] {
  const both = new Set(shown.filter((key) => manual.includes(key)))
  const queues = new Map<G, string[]>()
  for (const key of both) queues.set(groupOf(key), [...queues.get(groupOf(key)) ?? [], key])
  return manual.map((key) => (both.has(key) ? queues.get(groupOf(key))?.shift() ?? key : key))
}

/** Every section among `bots` once, by name as the user's language sorts it ("İş" too; "work" before "Work", as on the phones). */
export function sectionNames(bots: Iterable<{ section?: string }>): string[] {
  const names = new Set<string>()
  for (const bot of bots) if (bot.section) names.add(bot.section)
  return [...names].sort((a, b) => a.localeCompare(b))
}

/** This device's folded sections after section `from` is called `to`: a folded one stays folded. */
export function foldsAfterRename(folded: readonly string[], from: string, to: string): string[] {
  if (!folded.includes(from)) return [...folded]
  const rest = folded.filter((name) => name !== from)
  return rest.includes(to) ? rest : [...rest, to]
}
