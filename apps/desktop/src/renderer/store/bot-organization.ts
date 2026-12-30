import type { Bot } from '@shared/models'
import type { Organization, ShareKind, Unit, UnitLink } from '@shared/organization'
import { unitOf } from '@shared/organization'
import type { HostClient } from '../client/host-client'

/** A host call that, when refused, runs `undo` before the error shows; resolves to whether it went through. */
type Perform = (op: (c: HostClient) => Promise<unknown>, undo: () => void) => Promise<boolean>

interface Held {
  organization: Organization | null
  bots: Map<string, Bot>
}

/** One computer's organization chart: each change shows at once, then is sent; a refusal takes it back. */
export class BotOrganization {
  private held: Held
  private changed: () => void
  private perform: Perform
  constructor(held: Held, changed: () => void, perform: Perform) {
    this.held = held
    this.changed = changed
    this.perform = perform
  }

  /** Puts a bot or a group in `department`. Sends only that, so a setting changed on another device meanwhile stays. */
  move(bot: Bot, department: Pick<Unit, 'id' | 'name'>): Promise<boolean> {
    const { department: from, section } = bot
    const show = (at: string | undefined, name: string | undefined) => {
      const now = this.held.bots.get(bot.id)
      if (now) this.held.bots.set(bot.id, { ...now, department: at, section: name })
      this.changed()
    }
    show(department.id, department.name)
    return this.perform((c) => c.call('updateBot', { id: bot.id, department: department.id }), () => {
      // A later move of it stays.
      if (this.held.bots.get(bot.id)?.department === department.id) show(from, section)
    })
  }

  /** `refused` runs when the computer said no. A department's bots show its new name with it. */
  rename(unit: Unit, name: string, refused?: () => void) {
    const inIt = [...this.held.bots.values()].filter((bot) => bot.department === unit.id && bot.section)
    // An organization's name after it stays (`Chart::label`).
    const call = (from: string, to: string) => {
      for (const { id } of inIt) {
        const now = this.held.bots.get(id)
        if (now?.section?.startsWith(from)) this.held.bots.set(id, { ...now, section: to + now.section.slice(from.length) })
      }
    }
    call(unit.name, name)
    return this.update(unit, { name }).then((saved) => {
      if (saved) return
      call(name, unit.name)
      this.changed()
      refused?.()
    })
  }

  describe(unit: Unit, about: string) {
    return this.update(unit, { about })
  }

  setLinks(unit: Unit, links: UnitLink[]) {
    return this.update(unit, { links })
  }

  setLead(department: Unit, bot: string) {
    return this.change('setDepartmentLead', { id: department.id, botId: bot }, this.with(department.id, { lead: bot }))
  }

  /** Every bot of `unit` on this computer gets `id`, or no longer has it through the unit. */
  share(unit: Unit, kind: ShareKind, id: string, on: boolean) {
    const share = { unit: unit.id, kind, id }
    return this.change('setShare', { share, on }, (chart) => {
      const others = chart.shares.filter((s) => s.unit !== unit.id || s.kind !== kind || s.id !== id)
      return { ...chart, shares: on ? [...others, share] : others }
    })
  }

  /** Deletes a department or an organization with its departments; the bots go to department `into`. */
  remove(unit: Unit, into: string) {
    return this.change('deleteUnit', { id: unit.id, into }, (chart) => ({ ...chart, units: chart.units.filter((u) => u.id !== unit.id && u.parent !== unit.id) }))
  }

  createOrganization(name: string): Promise<string | null> {
    return this.create('createOrganization', { name })
  }

  createDepartment(organization: string, name: string): Promise<string | null> {
    return this.create('createDepartment', { organization, name })
  }

  /** The new unit's id; null when the computer refused. */
  private async create(method: string, body: object): Promise<string | null> {
    let id: string | null = null
    await this.perform(async (c) => { id = (await c.call<{ id: string }>(method, body)).id }, () => {})
    return id
  }

  private update(unit: Unit, change: Partial<Pick<Unit, 'name' | 'about' | 'links'>>) {
    return this.change('updateUnit', { id: unit.id, ...change }, this.with(unit.id, change))
  }

  private with(id: string, change: Partial<Unit>) {
    return (chart: Organization): Organization => unitOf(chart, id) ? { ...chart, units: chart.units.map((u) => (u.id === id ? { ...u, ...change } : u)) } : chart
  }

  private change(method: string, body: object, show: (chart: Organization) => Organization): Promise<boolean> {
    const before = this.held.organization
    const shown = before && show(before)
    this.held.organization = shown
    this.changed()
    return this.perform((c) => c.call(method, body), () => {
      // What the computer sent since is newer than both.
      if (this.held.organization !== shown) return
      this.held.organization = before
      this.changed()
    })
  }
}
