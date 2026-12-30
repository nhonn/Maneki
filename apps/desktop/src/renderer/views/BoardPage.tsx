import type { ReactNode } from 'react'
import { boardColumns, boardColumnTitle, lastActive, taskLine, type BoardColumn, type WorkTask } from '@shared/work'
import { BotAvatar, NoBotAvatar } from '../components/Avatar'
import { Icon } from '../components/Icon'
import { ScrollPage } from '../components/PageFrame'
import { Action } from '../components/Primitives'
import { HStack, Spacer, VStack } from '../components/Stack'
import { Text } from '../components/Text'
import { refKey, type BotRef } from '../lib/bot-ref'
import { useTr } from '../lib/use-language'
import { useScreenViewed } from '../store/analytics'
import type { RosterItem } from '../store/app-model'
import { relativeTime } from './chat/chat-items'
import { IssueRowMark } from './chat/IssueChip'
import { PullRowMark } from './chat/PullChip'
import type { ThreadPick } from './ThreadsPage'
import './board.css'

/**
 * The Board page: every bot's current tasks (`boardColumns`) as cards in a column per status, each with the bot that
 * handles it. `roster`: the bots of the computers shown, which `filter` picks. A click opens the task's thread on the
 * Threads page, or its bot's chat while no thread has taken it.
 */
export function BoardPage({ roster, filter, openThread, openChat }: {
  roster: RosterItem[]
  filter: ReactNode
  openThread: (thread: ThreadPick) => void
  openChat: (ref: BotRef) => void
}) {
  const tr = useTr()
  useScreenViewed('board')
  const columns = boardColumns(roster)
  // The box of threads without a bot has no chat to open.
  const opens = ({ ref, bot }: RosterItem, task: WorkTask) =>
    task.thread ? () => openThread({ ref, taskId: task.id }) : bot.plain ? undefined : () => openChat(ref)
  return (
    <VStack className="board-page">
      <HStack gap={8} className="board-header">
        <Text as="h2" size="title2" weight="semibold">{tr('Board')}</Text>
        <Spacer min={8} />
        {filter}
      </HStack>
      {columns.some((c) => c.rows.length) ? (
        <div className="board-columns">
          {columns.map(({ column, rows }) => (
            <section key={column} className="board-column" data-column={column} aria-label={tr(boardColumnTitle(column))}>
              <HStack gap={6} className="board-column-title">
                <Text size="callout" weight="semibold" tone={column === 'needsYou' && rows.length ? 'attention' : 'secondary'}>{tr(boardColumnTitle(column))}</Text>
                <Text size="callout" tone="tertiary" tabular>{rows.length}</Text>
              </HStack>
              <ScrollPage className="board-cards" gap={8}>
                {rows.map(({ of, task }) => <TaskCard key={`${refKey(of.ref)}/${task.id}`} of={of} task={task} column={column} open={opens(of, task)} />)}
              </ScrollPage>
            </section>
          ))}
        </div>
      ) : (
        <div className="empty-detail">
          <Icon name="rectangle.split.3x1" size={34} color="var(--tertiary)" />
          <Text as="div" size="headline" tone="text">{tr('No tasks right now')}</Text>
          <Text as="div" tone="secondary" className="empty-detail-message">{tr('Tasks your bots work on show up here.')}</Text>
        </div>
      )}
    </VStack>
  )
}

/** One task: its title, how it stands where that says more than its column, then its bot, its issue and pull request,
 * and when it last moved. */
function TaskCard({ of: { bot }, task, column, open }: { of: RosterItem; task: WorkTask; column: BoardColumn; open?: () => void }) {
  const tr = useTr()
  const line = taskLine(task, tr)
  return (
    <Action className="board-card" data-task={task.title} title={task.title} disabled={!open} onClick={open}>
      <Text size="body" weight="medium" tone="text" lines={2}>{task.title}</Text>
      {line === tr(boardColumnTitle(column)) ? null : <Text size="callout" tone="secondary" lines={2}>{line}</Text>}
      <HStack as="span" gap={6} className="board-card-foot">
        {bot.plain ? <NoBotAvatar size={18} /> : <BotAvatar bot={bot} size={18} animated={false} />}
        <Text size="callout" tone="secondary" truncate grow>{bot.plain ? tr('No bot') : bot.name}</Text>
        {task.issue ? <IssueRowMark issue={task.issue} /> : null}
        {task.pr ? <PullRowMark pr={task.pr} /> : null}
        <Text size="caption" tone="tertiary" tabular>{relativeTime.day(lastActive(task), tr)}</Text>
      </HStack>
    </Action>
  )
}
