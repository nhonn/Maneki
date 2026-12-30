import { Show } from 'solid-js'
import { openLink } from '@desktop/store/analytics'
import { ISSUE_GLYPHS } from '@desktop/views/chat/issue-glyphs'
import { issueLabel, issueTip, type LinearIssue } from '@shared/linear'
import { tr } from '../lib/words'
import { Text } from './ui'
import '@desktop/views/chat/issue-chip.css'

/** The Linear issue a thread works on, in its title bar: its status's mark and its name, and a click opens it. */
export const IssueChip = (props: { issue: LinearIssue }) => (
  <button type="button" class="issue-chip fade-in" title={issueTip(props.issue)} aria-label={issueLabel(props.issue, tr)} onClick={() => openLink(props.issue.url, 'linear_issue')}>
    <IssueGlyph issue={props.issue} size={13} />
    <Text size="caption" tone="secondary">{props.issue.identifier}</Text>
  </button>
)

/** The mark of the status of a thread's issue, in its color in Linear; nothing without an issue. */
export const IssueMark = (props: { issue: LinearIssue | null }) => (
  <Show when={props.issue}>{(issue) => <IssueGlyph issue={issue()} size={12} label={issueLabel(issue(), tr)} />}</Show>
)

function IssueGlyph(props: { issue: LinearIssue; size: number; label?: string }) {
  return (
    <svg
      class="issue-status"
      style={{ '--issue-status': props.issue.statusColor ?? undefined }}
      width={props.size}
      height={props.size}
      viewBox="0 0 16 16"
      fill="currentColor"
      fill-rule="evenodd"
      role={props.label ? 'img' : undefined}
      aria-label={props.label}
      aria-hidden={props.label ? undefined : 'true'}
    >
      <path d={ISSUE_GLYPHS[props.issue.statusType]} />
    </svg>
  )
}
