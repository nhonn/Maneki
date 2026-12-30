import type { CallError } from '@shared/ipc'
import type { Bot } from '@shared/models'
import type { Elsewhere, Organization, Share, Unit, UnitLink } from '@shared/organization'
import { macBook, macMini, type DemoComputer } from './story'

// The demo's organization chart: one organization with three departments, over the MacBook Pro and the Mac mini. Each
// computer holds its own copy, as on the real hosts, and changes it in memory.

const unit = (id: string, parent: string | null, name: string, more: Partial<Unit> = {}): Unit => ({
  id, kind: parent ? 'department' : 'organization', parent, name, about: '', links: [], lead: null, ...more,
})

const units = (): Unit[] => [
  unit('organization', null, 'Pace', {
    about: 'Makes pace, a running log for people who train by feel.',
    links: [{ id: 'handbook', title: 'Handbook', url: 'https://docs.pace.example.com/handbook', note: 'How we work and write' }],
  }),
  unit('general', 'organization', 'Engineering', {
    about: 'Builds and reviews the app. Every change is reviewed before it ships.', lead: 'pacer',
    links: [{ id: 'team', title: 'Linear: Engineering', url: 'https://linear.app/pace/team/ENG', note: 'File bugs and features here' }],
  }),
  unit('quality', 'organization', 'Quality', { about: 'Runs the suite and finds what flakes.', lead: 'tester' }),
  unit('releases', 'organization', 'Releases', { about: 'Writes the notes and ships.', lead: 'relay' }),
]

const shares = (): Share[] => [
  { unit: 'organization', kind: 'connector', id: 'github' },
  { unit: 'organization', kind: 'folder', id: '/Users/demo/Documents/Pace handbook' },
  { unit: 'general', kind: 'connector', id: 'postgres' },
  { unit: 'quality', kind: 'skill', id: 'webapp-testing' },
  { unit: 'releases', kind: 'skill', id: 'release' },
]

/** The bots that aren't in Engineering. */
const SEATS: Record<string, string> = { tester: 'quality', relay: 'releases', harbor: 'releases', quill: 'releases' }

const elsewhere = (me: DemoComputer): Elsewhere[] => {
  const [other, computer] = me === macMini ? [macBook, 'macbook-pro'] : [macMini, 'mac-mini']
  return other.bots.filter((bot) => bot.kind !== 'group').map((bot) => ({
    uid: bot.id, name: bot.name, about: bot.description, department: SEATS[bot.id] ?? 'general', computer, address: `${bot.id}@${computer}`, online: true,
  }))
}

const refused = (message: string): CallError => ({ status: 400, message })

export class DemoOrganization {
  private chart: Organization

  /** `onChange`: the chart changed, to go out as the host's `organization` event. */
  constructor(me: DemoComputer, private readonly onChange: () => void) {
    this.chart = { units: units(), shares: shares(), elsewhere: elsewhere(me), editable: true }
  }

  get current(): Organization {
    return this.chart
  }

  /** Where a bot is, and what it has there. */
  place(bot: { id?: string; department?: string }): Pick<Bot, 'department' | 'section' | 'shared'> {
    const departments = this.chart.units.filter((u) => u.kind === 'department')
    const at = departments.find((u) => u.id === (bot.department ?? SEATS[bot.id ?? ''])) ?? departments[0]!
    const of = (kind: Share['kind']) => [...new Set(this.chart.shares.filter((s) => s.kind === kind && (s.unit === at.id || s.unit === at.parent)).map((s) => s.id))]
    return { department: at.id, section: departments.length > 1 ? at.name : undefined, shared: { connectors: of('connector'), skills: of('skill'), folders: of('folder') } }
  }

  /** The answer to one of the chart's methods; null for any other. */
  call(method: string, b: Record<string, unknown>): object | null {
    const str = (key: string) => (typeof b[key] === 'string' ? b[key].trim() : '')
    const id = crypto.randomUUID()
    switch (method) {
      case 'createOrganization':
        this.units([...this.chart.units, unit(id, null, str('name')), unit(crypto.randomUUID(), id, 'General')])
        return { id }
      case 'createDepartment':
        this.units([...this.chart.units, unit(id, str('organization'), str('name'))])
        return { id }
      case 'updateUnit': {
        const { name, about, links } = b as Partial<Unit>
        const kept = links?.map((link: UnitLink) => ({ ...link, id: link.id || crypto.randomUUID() }))
        this.change(str('id'), { ...(name === undefined ? {} : { name }), ...(about === undefined ? {} : { about }), ...(kept ? { links: kept } : {}) })
        return {}
      }
      case 'setDepartmentLead':
        this.change(str('id'), { lead: str('botId') })
        return {}
      case 'deleteUnit': {
        const left = this.chart.units.filter((u) => u.id !== str('id') && u.parent !== str('id'))
        if (!left.some((u) => u.kind === 'department')) throw refused('It is the only department.')
        this.units(left)
        return {}
      }
      case 'setShare': {
        const share = b.share as Share
        const others = this.chart.shares.filter((s) => s.unit !== share.unit || s.kind !== share.kind || s.id !== share.id)
        this.chart = { ...this.chart, shares: b.on ? [...others, share] : others }
        this.onChange()
        return { changed: true }
      }
      default:
        return null
    }
  }

  private change(id: string, change: Partial<Unit>) {
    this.units(this.chart.units.map((u) => (u.id === id ? { ...u, ...change } : u)))
  }

  private units(units: Unit[]) {
    this.chart = { ...this.chart, units }
    this.onChange()
  }
}
