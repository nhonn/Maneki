import { isGroup, type Bot } from '@shared/models'
import type { Elsewhere, Organization, Unit } from '@shared/organization'
import type { BotStore } from '../../store/bot-store'

/** A bot in the chart: one of the computer whose chart it is, or of another computer in its networks. */
export interface ChartBot {
  key: string
  /** Its id on its computer; null from one before departments. */
  uid: string | null
  name: string
  about: string
  department: string | undefined
  /** Null where the app isn't connected to its computer: it shows, and is moved there. */
  live: { bot: Bot; store: BotStore } | null
  /** The computer it is on, when that isn't the chart's. */
  computer: string | null
  online: boolean
}

const listed = (bot: Bot) => !isGroup(bot) && !bot.plain && !bot.conversation

const own = (bot: Bot, store: BotStore): ChartBot => ({
  key: bot.id, uid: bot.id, name: bot.name, about: bot.description, department: bot.department, live: { bot, store }, computer: null, online: true,
})

/** `stores`: every computer the app is connected to. One that has the bot shows it as it is there. */
function away(bot: Elsewhere, stores: BotStore[]): ChartBot {
  const store = stores.find((s) => bot.uid !== null && s.bots.has(bot.uid))
  const there = bot.uid === null ? undefined : store?.bots.get(bot.uid)
  return {
    key: bot.address, uid: bot.uid, name: bot.name, about: bot.about, department: there?.department ?? bot.department ?? undefined,
    live: store && there ? { bot: there, store } : null, computer: bot.computer, online: bot.online,
  }
}

/** Every bot of `store`'s chart, its own computer's first, each in the order its roster has it. */
export function chartBots(store: BotStore, chart: Organization, stores: BotStore[]): ChartBot[] {
  const here = [...store.roster, ...store.hiddenBots].filter(listed)
  return [...here.map((bot) => own(bot, store)), ...chart.elsewhere.filter((bot) => !bot.uid || !store.bots.has(bot.uid)).map((bot) => away(bot, stores))]
}

/** The bots of `department`, its lead first. */
export function botsIn(bots: ChartBot[], { id, lead }: Unit): ChartBot[] {
  const inIt = bots.filter((bot) => bot.department === id)
  return [...inIt.filter((bot) => leads(bot, lead)), ...inIt.filter((bot) => !leads(bot, lead))]
}

export const leads = (bot: ChartBot, lead: string | null): boolean => lead !== null && bot.uid === lead
