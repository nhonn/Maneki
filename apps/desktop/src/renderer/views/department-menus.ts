import type { Bot } from '@shared/models'
import { departmentChoices, unitOf, type Unit } from '@shared/organization'
import type { MenuItem } from '../components/Menu'
import type { BotStore } from '../store/bot-store'
import type { Naming } from './NameDialog'

/** Asks for a new department's name and makes it in the organization of `bot`, with `bot` in it. */
async function moveToNew(bot: Bot, store: BotStore, organization: string, name: string) {
  const id = await store.chart.createDepartment(organization, name)
  if (id) await store.chart.move(bot, { id, name })
}

/** A bot's "Move to department": the other departments of its computer's chart. None on a host before departments, or
 * where there is no other one to pick or make. */
export function moveToDepartmentItems(bot: Bot, store: BotStore, askName: (naming: Naming) => void): MenuItem[] {
  const chart = store.organization
  const organization = chart && unitOf(chart, bot.department)?.parent
  if (!chart || !organization) return []
  const others = departmentChoices(chart).filter((choice) => choice.id !== bot.department)
  const submenu: MenuItem[] = [
    ...others.map(({ id, label, detail }) => ({ title: label, detail, icon: 'tray', verbatim: true, action: () => void store.chart.move(bot, { id, name: label }) })),
    ...(chart.editable ? [{ title: 'New department…', icon: 'plus', divider: others.length > 0,
      action: () => askName({ title: 'New department', name: '', save: (name) => void moveToNew(bot, store, organization, name) }) }] : []),
  ]
  return submenu.length ? [{ title: 'Move to department', icon: 'tray', submenu }] : []
}

/** A department header's right-click menu in the bots list, over the bots called `section` on `store`'s computer. */
export function departmentHeaderItems(section: string, store: BotStore, askName: (naming: Naming) => void, rename: (department: Unit, to: string) => void, open: (department: Unit) => void): MenuItem[] {
  const chart = store.organization
  const department = chart && unitOf(chart, [...store.bots.values()].find((bot) => bot.section === section)?.department)
  if (!department) return []
  return [
    ...(chart.editable ? [{ title: 'Rename department…', icon: 'pencil', action: () => askName({ title: 'Rename department', name: department.name, save: (name) => rename(department, name) }) }] : []),
    { title: 'Show in Organization', icon: 'building.2', action: () => open(department) },
  ]
}
