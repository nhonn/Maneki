import type { LinearIssue } from '@shared/linear'

/** The demo workspace's Linear issues; the first is the one the flaky test's thread works on. */
export const issues: LinearIssue[] = [
  { id: 'issue-1', identifier: 'PACE-42', title: 'Sync test fails now and then', url: 'https://linear.app/pace/issue/PACE-42', statusName: 'In Progress', statusType: 'started', statusColor: '#f2c94c' },
  { id: 'issue-2', identifier: 'PACE-45', title: 'Show weekly distance in miles', url: 'https://linear.app/pace/issue/PACE-45', statusName: 'Todo', statusType: 'unstarted', statusColor: '#e2e2e2' },
  { id: 'issue-3', identifier: 'PACE-47', title: 'Export runs as GPX', url: 'https://linear.app/pace/issue/PACE-47', statusName: 'Backlog', statusType: 'backlog', statusColor: '#bec2c8' },
]
