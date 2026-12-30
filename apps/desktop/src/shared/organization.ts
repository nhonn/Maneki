/** The user's organizations and their departments, as a computer's host sends them (`host/src/org/`): in order, each
 * organization before its departments. */

/** A Linear team, a document, a site: something outside Codync every bot of a unit works with. */
export interface UnitLink {
  /** Empty for one just added: the host gives it one. */
  id: string
  title: string
  url: string
  note: string
}

/** An organization, or a department of one. */
export interface Unit {
  id: string
  kind: 'organization' | 'department'
  /** A department's organization. */
  parent: string | null
  name: string
  about: string
  links: UnitLink[]
  /** The bot that leads a department, by its id on whichever computer it is. */
  lead: string | null
}

export type ShareKind = 'connector' | 'skill' | 'folder'

/** Every bot of `unit` on this computer has `id`: a connector's or a skill's id, or a folder's path. */
export interface Share {
  unit: string
  kind: ShareKind
  id: string
}

/** A bot of another computer in the user's networks. */
export interface Elsewhere {
  /** Its id there; null from a computer before departments. */
  uid: string | null
  name: string
  about: string
  department: string | null
  computer: string
  address: string
  online: boolean
}

export interface Organization {
  units: Unit[]
  shares: Share[]
  elsewhere: Elsewhere[]
  /** False on a cloud computer, which takes the chart of the user's own computers. */
  editable: boolean
}

/** Null from a host before departments. */
export function parseOrganization(raw: unknown): Organization | null {
  const view = raw as Partial<Organization> | null | undefined
  if (!view || !Array.isArray(view.units)) return null
  return {
    units: view.units.map((unit) => ({ ...unit, parent: unit.parent ?? null, about: unit.about ?? '', links: unit.links ?? [], lead: unit.lead ?? null })),
    shares: view.shares ?? [],
    elsewhere: view.elsewhere ?? [],
    editable: view.editable !== false,
  }
}

export const organizationsOf = (chart: Organization): Unit[] => chart.units.filter((unit) => unit.kind === 'organization')

export const departmentsOf = (chart: Organization, organization: string): Unit[] => chart.units.filter((unit) => unit.parent === organization)

export const unitOf = (chart: Organization, id: string | null | undefined): Unit | undefined => chart.units.find((unit) => unit.id === id)

/** Every department as a choice, its organization named under it where there are several. */
export function departmentChoices(chart: Organization): { id: string; label: string; detail?: string }[] {
  const several = organizationsOf(chart).length > 1
  return chart.units.filter((unit) => unit.kind === 'department')
    .map((unit) => ({ id: unit.id, label: unit.name, ...(several ? { detail: unitOf(chart, unit.parent)?.name } : {}) }))
}

/** Where `id` is shared with the bots of `department`: its organization, before itself; undefined where it isn't. */
export function sharedBy(chart: Organization, department: string | undefined, kind: ShareKind, id: string): Unit | undefined {
  const at = unitOf(chart, department)
  const has = (unit: string | null | undefined) => chart.shares.some((share) => share.unit === unit && share.kind === kind && share.id === id)
  return at && has(at.parent) ? unitOf(chart, at.parent) : at && has(at.id) ? at : undefined
}

/** What is shared with exactly `unit`, of one kind. */
export const sharesOf = (chart: Organization, unit: string, kind: ShareKind): string[] => chart.shares.filter((share) => share.unit === unit && share.kind === kind).map((share) => share.id)

/** The most characters a name may have, counted as the host counts them (code points). */
const NAME_LIMIT = 40

/** What a name field holds: at most `NAME_LIMIT` characters, never cut inside an emoji. */
export function limitUnitName(typed: string): string {
  const chars = [...typed]
  return chars.length > NAME_LIMIT ? chars.slice(0, NAME_LIMIT).join('') : typed
}

/** The name typed text gives: trimmed of whitespace and control characters, null when nothing is left. */
export function unitName(typed: string): string | null {
  return typed.replace(/^[\s\p{Cc}]+|[\s\p{Cc}]+$/gu, '') || null
}
