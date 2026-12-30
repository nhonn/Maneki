import { fill } from './fill.ts'

/** A Linear issue as its host last read it: a thread's (`work[].issue`), or one to start a thread from
 * (`linearIssues`). */
export interface LinearIssue {
  id: string
  /** Its name, `ENG-123`. */
  identifier: string
  title: string
  url: string
  /** Its status as its team calls it: shown as written, never translated. */
  statusName: string
  statusType: IssueStatusType
  /** Its status's color in Linear (`#rrggbb`); null when the host gave none this app can use. */
  statusColor: string | null
}

/** The kinds of status Linear has; one it added since reads as `unstarted`. */
export type IssueStatusType = 'triage' | 'backlog' | 'unstarted' | 'started' | 'completed' | 'canceled' | 'duplicate'

const TYPES: readonly string[] = ['triage', 'backlog', 'unstarted', 'started', 'completed', 'canceled', 'duplicate']

/** One issue; null when it has none, from an older host, or one this app can't read (a link that isn't https). */
export function normalizeIssue(raw: unknown): LinearIssue | null {
  if (!raw || typeof raw !== 'object') return null
  const i = raw as Partial<Record<keyof LinearIssue, unknown>>
  if (typeof i.id !== 'string' || typeof i.identifier !== 'string' || typeof i.title !== 'string') return null
  if (typeof i.url !== 'string' || !i.url.startsWith('https://') || typeof i.statusName !== 'string') return null
  return {
    id: i.id,
    identifier: i.identifier,
    title: i.title,
    url: i.url,
    statusName: i.statusName,
    statusType: typeof i.statusType === 'string' && TYPES.includes(i.statusType) ? (i.statusType as IssueStatusType) : 'unstarted',
    statusColor: typeof i.statusColor === 'string' && /^#[0-9a-f]{6}$/i.test(i.statusColor) ? i.statusColor : null,
  }
}

/** What an issue's chip says to a screen reader: "Linear issue ENG-12, In Progress". */
export const issueLabel = (issue: LinearIssue, tr: (text: string) => string) =>
  fill(tr('Linear issue {name}, {state}'), { name: issue.identifier, state: issue.statusName })

/** Its tooltip: "ENG-12 · In Progress", then its title. */
export const issueTip = (issue: LinearIssue) => `${issue.identifier} · ${issue.statusName}\n${issue.title}`

/** The connection as every settings screen shows it (`linearStatus`, and what `setLinearKey` and `setLinearSync` answer). */
export interface LinearStatus {
  connected: boolean
  /** Whose key it is, and their workspace. */
  user: string | null
  workspace: string | null
  /** Threads move their issues. */
  sync: boolean
  /** Why Linear can't be read, or written to (`refused`), now. */
  problem: 'signedOut' | 'rateLimited' | 'locked' | 'unreachable' | 'refused' | null
}

const PROBLEMS: Record<NonNullable<LinearStatus['problem']>, string> = {
  signedOut: 'Linear no longer accepts this key. Connect again with a new one.',
  rateLimited: 'Linear asked for a pause. Codync goes on in a few minutes.',
  locked: 'The key is in a locked credential store. Unlock it on this computer.',
  unreachable: "Linear can't be reached. Codync keeps trying.",
  refused: "Linear refused to change an issue. Check that your key may write.",
}

/** What to say of a connection with a problem; null when all is well, or for a problem a newer host has. */
export const linearProblem = (status: LinearStatus): string | null => (status.problem ? PROBLEMS[status.problem] ?? null : null)

/** Where a user makes a personal API key. */
export const LINEAR_KEY_PAGE = 'https://linear.app/settings/account/security'

/** What a routine's Linear trigger can be about (`linearChoices`). */
export interface LinearChoices {
  teams: { key: string; name: string; statuses: string[] }[]
  labels: string[]
}

/** What in Linear starts a routine, as the editor offers it; `value` names what else the event can be narrowed to. */
export const linearEvents = [
  { id: 'issue.assigned', label: 'Issue assigned to me', value: null },
  { id: 'issue.created', label: 'New issue', value: null },
  { id: 'issue.status', label: 'Status changes', value: 'status' },
  { id: 'issue.labeled', label: 'Label added', value: 'label' },
  { id: 'comment.created', label: 'New comment', value: null },
] as const

/** The statuses of team `key`, or of every team with none, each name once. */
export const statusesOf = (choices: LinearChoices, key: string): string[] =>
  [...new Set(choices.teams.filter((t) => !key || t.key === key).flatMap((t) => t.statuses))]
