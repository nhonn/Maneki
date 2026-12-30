import { useEffect, useState } from 'react'
import type { LinearIssue } from '@shared/linear'
import { SearchField, Spinner } from '../../components/Controls'
import { ModalHeader, SheetPage } from '../../components/Overlay'
import { Action } from '../../components/Primitives'
import { VStack } from '../../components/Stack'
import { Text } from '../../components/Text'
import { errorText } from '../../lib/error-text'
import { useTr } from '../../lib/use-language'
import type { BotStore } from '../../store/bot-store'
import { IssueGlyph } from './IssueChip'
import '../bots/folder-picker.css'

/** The pause in typing after which Linear is searched. */
const TYPING_MS = 300

/** The Linear issue a new thread starts from: the user's own open ones, or what a search finds. */
export function IssuePicker({ store, picked, onPick }: { store: BotStore; picked: LinearIssue | null; onPick: (issue: LinearIssue | null) => void }) {
  const tr = useTr()
  const [search, setSearch] = useState('')
  /** null until the first answer; a later search keeps showing the last one's until its own comes. */
  const [issues, setIssues] = useState<LinearIssue[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    let current = true
    const timer = setTimeout(() => {
      store.linearIssues(search.trim()).then(
        (found) => { if (current) { setIssues(found); setError(null) } },
        (e: unknown) => { if (current) { setIssues([]); setError(errorText(e)) } },
      )
    }, search ? TYPING_MS : 0)
    return () => {
      current = false
      clearTimeout(timer)
    }
  }, [store, search])
  return (
    <SheetPage>
      <ModalHeader title={tr('Start from a Linear issue')} />
      <div className="workspace-picker">
        <SearchField value={search} onChange={setSearch} prompt="Search issues" />
        <div className="workspace-list" aria-busy={issues === null}>
          {picked ? (
            <Action className="workspace-row" onClick={() => onPick(null)}><Text tone="secondary" grow>{tr('No issue')}</Text></Action>
          ) : null}
          {issues === null ? <div className="workspace-empty"><Spinner /></div> : issues.map((issue) => (
            <Action key={issue.id} className={`workspace-row ${issue.id === picked?.id ? 'selected' : ''}`} data-issue={issue.identifier} aria-current={issue.id === picked?.id || undefined} onClick={() => onPick(issue)}>
              <IssueGlyph issue={issue} size={14} />
              <VStack gap={2} grow="words">
                <Text truncate>{issue.title}</Text>
                <Text size="caption" tone="tertiary" truncate>{`${issue.identifier} · ${issue.statusName}`}</Text>
              </VStack>
            </Action>
          ))}
          {issues?.length === 0 && !error ? <Text tone="secondary" className="workspace-empty">{tr(search.trim() ? 'No issues found.' : 'No open issues are assigned to you. Search for others.')}</Text> : null}
        </div>
        {error ? <Text tone="danger" role="alert">{tr(error)}</Text> : null}
      </div>
    </SheetPage>
  )
}
