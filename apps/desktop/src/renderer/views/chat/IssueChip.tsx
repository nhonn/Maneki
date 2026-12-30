import type { CSSProperties, MouseEvent } from 'react'
import { issueLabel, issueTip, type LinearIssue } from '@shared/linear'
import { Action } from '../../components/Primitives'
import { Text } from '../../components/Text'
import { useTr } from '../../lib/use-language'
import { openLink } from '../../store/analytics'
import { ISSUE_GLYPHS } from './issue-glyphs'
import './issue-chip.css'

/** The Linear issue a thread works on, before its pull request in the window's bar: its status's mark in the status's
 * color, and its name. Hovering it says its status and title; a click opens it in the browser. */
export function IssueChip({ issue }: { issue: LinearIssue }) {
  const tr = useTr()
  return (
    <Action className="issue-chip fade-in" data-issue={issue.identifier} title={issueTip(issue)} aria-label={issueLabel(issue, tr)} onClick={() => openLink(issue.url, 'linear_issue')}>
      <IssueGlyph issue={issue} size={13} />
      <Text size="caption" tone="secondary" tabular>{issue.identifier}</Text>
    </Action>
  )
}

/** In a Threads row, before its pull request's mark: the status's mark alone. A click opens the issue (not the thread).
 * The keyboard and screen readers reach it through the row's menu (Open Linear issue). */
export function IssueRowMark({ issue }: { issue: LinearIssue }) {
  const open = (e: MouseEvent) => {
    e.stopPropagation()
    openLink(issue.url, 'linear_issue')
  }
  return (
    <span className="issue-row-mark" data-issue={issue.identifier} title={issueTip(issue)} aria-hidden onClick={open}>
      <IssueGlyph issue={issue} size={12} />
    </span>
  )
}

/** The mark of the issue's status, in its color in Linear. */
export function IssueGlyph({ issue, size }: { issue: LinearIssue; size: number }) {
  const color = issue.statusColor ? ({ '--issue-status': issue.statusColor } as CSSProperties) : undefined
  return (
    <svg className="issue-status" style={color} width={size} height={size} viewBox="0 0 16 16" fill="currentColor" fillRule="evenodd" aria-hidden>
      <path d={ISSUE_GLYPHS[issue.statusType]} />
    </svg>
  )
}
