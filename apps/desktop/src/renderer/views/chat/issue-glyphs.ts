// The mark of a Linear issue's status, drawn in the status's own color by issue-chip.css.

import type { IssueStatusType } from '@shared/linear'

const RING = 'M8 1.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13ZM8 3a5 5 0 1 0 0 10A5 5 0 0 0 8 3Z'
const DISC = 'M8 1.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13Z'
const CROSS = 'M5.97 4.91 8 6.94l2.03-2.03 1.06 1.06L9.06 8l2.03 2.03-1.06 1.06L8 9.06l-2.03 2.03-1.06-1.06L6.94 8 4.91 5.97Z'
/** Six dots on the ring: nobody has taken it up. */
const DOTS = [[8, 2.25], [12.98, 5.12], [12.98, 10.88], [8, 13.75], [3.02, 10.88], [3.02, 5.12]]
  .map(([x, y]) => `M${x} ${y! - 1.1}a1.1 1.1 0 1 1 0 2.2 1.1 1.1 0 0 1 0-2.2Z`).join('')

/** Each kind of status as a path (16×16, even-odd): dots, a ring, a half-full ring, a disc with a check or a cross. */
export const ISSUE_GLYPHS: Record<IssueStatusType, string> = {
  triage: DOTS,
  backlog: DOTS,
  unstarted: RING,
  started: `${RING}M8 4.5a3.5 3.5 0 0 1 0 7Z`,
  completed: `${DISC}M7.1 11.06 4.2 8.16 5.26 7.1 7.1 8.94l3.64-3.64 1.06 1.06Z`,
  canceled: DISC + CROSS,
  duplicate: DISC + CROSS,
}
