import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack, type Element } from 'solid-js'
import type { BotStore } from '@desktop/store/bot-store'
import { analytics } from '@desktop/store/analytics'
import { prefs } from '@desktop/lib/prefs'
import { showingRoutineRuns } from '@desktop/views/chat/chat-items'
import { outsideQueue, waitingMessages } from '@desktop/views/chat/queued-messages'
import { fill } from '@shared/fill'
import { folderName, isGroup, isWorkingIn, shownEntries, type Bot, type Entry, type ReplyQuote } from '@shared/models'
import { isOpen, taskLine, threadEntries, type WorkTask } from '@shared/work'
import { Avatar } from '../../components/Avatar'
import { Confirm } from '../../components/Confirm'
import { IssueChip, IssueMark } from '../../components/IssueChip'
import { BlobOrb } from '../../components/Orb'
import { HStack, Icon, IconButton, MenuButton, Spinner, Text, VStack, type MenuItem } from '../../components/ui'
import { followPref } from '../../lib/follow'
import { tr } from '../../lib/words'
import { isAttended, onAttention } from '../../platform/attention'
import { model } from '../../store/web-model'
import { Composer } from './Composer'
import { Transcript, type Now, type Place } from './Transcript'
import { Fold, Steps } from './Steps'
import '@desktop/views/chat/queued-messages.css'

/** What a view shown for one chat holds for as long as it is mounted (`App` mounts another for another chat). */
const stable = (props: { store: BotStore; bot: Bot }) => untrack(() => ({ store: props.store, id: props.bot.id }))
const stableTask = (props: { task: WorkTask }) => untrack(() => ({ taskId: props.task.id, threadId: props.task.thread ?? '' }))

/** Tells the computer `id` is being read, while this page is in front and the store is connected. */
function useReading(store: BotStore, id: string) {
  const token = crypto.randomUUID()
  const update = () => store.setReading(token, id, isAttended())
  onSettled(() => {
    update()
    const stop = onAttention(update)
    return () => {
      stop()
      store.setReading(token, id, false)
    }
  })
  createEffect(() => model.stores.get(store.computer.id)?.connection.kind, update, { defer: true })
}

/** The frame both share: a title above, the messages, and the box over their end. */
function Frame(props: { header: Element; messages: Element; dock: Element }) {
  let frame!: HTMLDivElement
  let dock!: HTMLDivElement
  onSettled(() => {
    const observer = new ResizeObserver(() => frame.style.setProperty('--composer-height', `${dock.offsetHeight}px`))
    observer.observe(dock)
    return () => observer.disconnect()
  })
  return (
    <div class="chat-view">
      <div ref={(el) => (frame = el)} class="conversation">
        {props.messages}
        <header class="web-chat-header">{props.header}</header>
        <div ref={(el) => (dock = el)} class="web-dock">{props.dock}</div>
      </div>
    </div>
  )
}

const Back = (props: { to: () => void; always?: boolean }) => (
  <IconButton title={tr('Back')} icon="chevron.left" class={props.always ? undefined : 'web-back'} onClick={() => props.to()} />
)

/** Messages waiting behind the bot's work: handle one now, or take it back. */
function Queue(props: { store: BotStore; entries: Entry[] }) {
  return (
    <Show when={props.entries.length}>
      <div class="queued-tray shown">
        <div class="queued-list">
          <For each={props.entries} keyed={(e) => e.id}>
            {(entry) => (
              <HStack gap={6} class="queued-row">
                <Icon name="clock" size={11} color="var(--tertiary)" />
                <Text size="subheadline" tone="secondary" truncate grow>{entry().data.text || entry().data.attachments?.map((a) => a.name).join(', ')}</Text>
                <Show when={!props.store.answering.has(entry().id) && !entry().data.steering} fallback={<Spinner size={14} />}>
                  <IconButton title={tr('Send now')} icon="arrow.up" size={24} onClick={() => props.store.steer(entry())} />
                  <IconButton title={tr('Remove')} icon="xmark" size={24} onClick={() => props.store.unqueue(entry())} />
                </Show>
              </HStack>
            )}
          </For>
        </div>
      </div>
    </Show>
  )
}

/** The bot's threads at work, waiting or needing the user, and those that failed unseen. */
function Tasks(props: { store: BotStore; bot: Bot }) {
  const tasks = () => props.bot.work.filter((t) => isOpen(t) || t.dot)
  return (
    <Show when={tasks().length}>
      <div class="web-tasks">
        <For each={tasks()} keyed={(t) => t.id}>
          {(task) => (
            <button type="button" class="web-task" onClick={() => openThread(props.store, props.bot, task())}>
              <HStack gap={8}>
                <Show when={task().status === 'working'} fallback={<Icon name={task().status === 'needsYou' ? 'exclamationmark.circle' : task().status === 'failed' ? 'xmark.circle' : task().status === 'done' ? 'checkmark.circle' : 'clock'} size={12} color={task().status === 'needsYou' ? 'var(--warning)' : 'var(--secondary)'} />}>
                  <BlobOrb size={14} />
                </Show>
                <Text size="subheadline" tone="text" truncate grow>{task().title}</Text>
                <IssueMark issue={task().issue} />
                <Text size="caption" tone={task().status === 'needsYou' ? 'attention' : 'tertiary'} truncate>{taskLine(task(), tr)}</Text>
              </HStack>
            </button>
          )}
        </For>
      </div>
    </Show>
  )
}

function openThread(store: BotStore, bot: Bot, task: WorkTask) {
  if (task.thread) model.select({ computerId: store.computer.id, botId: bot.id, taskId: task.id })
  else store.setError(tr('It starts once a thread is free.'))
}

/** A bot's chat, or a group's. */
export function ChatView(props: { store: BotStore; bot: Bot; edit: () => void }) {
  const { store, id } = stable(props)
  const [reply, setReply] = createSignal<ReplyQuote | null>(null)
  const [deleting, setDeleting] = createSignal(false)
  const routineRuns = followPref(prefs.routineRuns)
  const working = () => props.store.bots.has(props.bot.id) && [props.bot, ...props.store.members(props.bot)].some((b) => isWorkingIn(b, props.bot.id))
  const all = createMemo(() => showingRoutineRuns(shownEntries(props.store.allEntries(props.bot.id)), routineRuns()))
  const now = createMemo((): Now | null => {
    const at = [props.bot, ...props.store.members(props.bot)].find((b) => isWorkingIn(b, props.bot.id))
    if (!at) return null
    const turn = all().findLast((e) => e.kind === 'user')?.seq ?? 0
    const steps = all().filter((e) => e.seq > turn && ['thought', 'tool', 'plan'].includes(e.kind) && !e.data.bookkeeping)
    return { activity: at.activity, since: at.startedAt ?? null, needsYou: at.status === 'needsYou', steps }
  })
  const place: Place = {
    store,
    botId: id,
    isThread: false,
    retry: (entry) => store.retry(entry),
    discard: (entry) => store.discard(entry),
    answer: (text) => store.send(text, id),
    quote: setReply,
  }
  useReading(store, id)
  analytics.track({ event: 'screen_viewed', screen: 'chat' })

  const menu = (): MenuItem[] => [
    { title: tr('Settings'), icon: 'slider.horizontal.3', action: props.edit },
    { title: tr('New session'), icon: 'square.and.pencil', action: () => store.newSession(id) },
    { title: tr(props.bot.pinned ? 'Unpin' : 'Pin'), icon: 'pin', action: () => store.setPinned(props.bot, !props.bot.pinned) },
    { title: tr(props.bot.hidden ? 'Unhide' : 'Hide'), icon: 'eye.slash', action: () => store.setHidden(props.bot, !props.bot.hidden) },
    { title: tr('Delete'), icon: 'trash', destructive: true, action: () => setDeleting(true) },
  ]
  return (
    <>
      <Frame
        header={
          <>
            <HStack gap={8} grow>
              <Back to={() => model.select(null)} />
              <button type="button" class="title-pill" title={tr('Settings')} onClick={() => props.edit()}>
                <Avatar bot={props.bot} members={props.store.members(props.bot)} size={24} />
                <Text weight="semibold" tone="text" truncate>{props.bot.name}</Text>
              </button>
            </HStack>
            <MenuButton title={tr('More')} icon="ellipsis" items={menu()} />
          </>
        }
        messages={
          <Transcript
            place={place}
            entries={outsideQueue(all(), working())}
            now={now()}
            steps={isGroup(props.bot)}
            more={props.store.canLoadOlder(props.bot.id)}
            loadOlder={() => store.loadOlder(id)}
            intro={
              <VStack gap={12} align="center" class="intro-card">
                <Avatar bot={props.bot} members={props.store.members(props.bot)} size={72} />
                <Text size="title3" weight="semibold" tone="text">{props.bot.name}</Text>
                <Text tone="secondary">{props.bot.description || folderName(props.bot, tr)}</Text>
              </VStack>
            }
          />
        }
        dock={
          <>
            <Tasks store={props.store} bot={props.bot} />
            <Queue store={props.store} entries={waitingMessages(all(), working())} />
            <Composer
              store={props.store}
              bot={props.bot}
              draftKey={props.bot.id}
              placeholder={fill(tr('Message {name}'), { name: props.bot.name })}
              canAttach
              working={working()}
              reply={reply()}
              cancelReply={() => setReply(null)}
              stop={() => store.stop(id)}
              send={(text, files, pasted) => store.send(text, id, { files, pasted, replyTo: reply() })}
            />
          </>
        }
      />
      <Show when={deleting()}>
        <Confirm
          title={fill(tr('Delete {name}?'), { name: props.bot.name })}
          action={tr('Delete')}
          close={() => setDeleting(false)}
          run={() => {
            model.select(null)
            store.delete(props.bot)
          }}
        >
          {tr('Its chat goes from every device. Files in its folder stay on the computer.')}
        </Confirm>
      </Show>
    </>
  )
}

/** One of a bot's threads: what it was told, what its agent does, and a box to talk to it. */
export function ThreadView(props: { store: BotStore; bot: Bot; task: WorkTask }) {
  const { store, id } = stable(props)
  const { taskId, threadId } = stableTask(props)
  const ref = { botId: id, taskId }
  const [loaded, setLoaded] = createSignal(false)
  const entries = createMemo(() => threadEntries(props.store.threadEntriesOf(threadId), props.store.allEntries(props.bot.id), threadId, props.task.card?.id))
  const working = () => props.task.status === 'working' || props.task.status === 'needsYou'
  const say = (text: string) => store.sendToThread(ref, threadId, text)
  const place: Place = {
    store,
    botId: threadId,
    isThread: true,
    retry: (entry) => store.resendToThread(ref, entry),
    discard: (entry) => store.discardFromThread(entry),
    answer: say,
  }
  useReading(store, threadId)
  onSettled(() => {
    const unwatch = store.watchThread(threadId)
    void store.loadThread(id, threadId).then(() => setLoaded(true), (e: unknown) => {
      setLoaded(true)
      store.setError(e instanceof Error ? e.message : String(e))
    })
    return unwatch
  })
  analytics.track({ event: 'screen_viewed', screen: 'thread' })
  const menu = (): MenuItem[] => [
    ...(isOpen(props.task) ? [{ title: tr('Stop'), icon: 'stop.fill', action: () => store.stopWork(id, taskId) }] : []),
    ...(props.task.status === 'failed' || props.task.status === 'stopped' ? [{ title: tr('Try again'), icon: 'arrow.clockwise', action: () => store.retryWork(id, taskId) }] : []),
  ]
  return (
    <Frame
      header={
        <>
          <HStack gap={8} grow>
            <Back always to={() => model.select({ computerId: store.computer.id, botId: id })} />
            <span class="title-pill">
              <Avatar bot={props.bot} size={24} still />
              <Text weight="semibold" tone="text" truncate>{props.task.title}</Text>
            </span>
            <Show when={props.task.issue}>{(issue) => <IssueChip issue={issue()} />}</Show>
          </HStack>
          <Show when={menu().length}><MenuButton title={tr('More')} icon="ellipsis" items={menu()} /></Show>
        </>
      }
      messages={
        <Transcript
          place={place}
          entries={entries().rest}
          now={working() ? { activity: taskLine(props.task, tr), since: props.task.startedAt ?? null, needsYou: props.task.status === 'needsYou', steps: [] } : null}
          intro={<Show when={loaded()} fallback={<HStack justify="center"><Spinner /></HStack>}><Text block tone="tertiary" class="chat-notice">{tr('Nothing yet.')}</Text></Show>}
        />
      }
      dock={
        <>
          <Show when={entries().told}>
            {(told) => <div class="web-tasks"><Fold icon="text.alignleft" label={tr('What it was told')}><Steps entries={[{ ...told(), kind: 'agent' }]} /></Fold></div>}
          </Show>
          <Show when={props.task.talk}>
            <Composer
              store={props.store}
              bot={props.bot}
              draftKey={`${id}/${taskId}`}
              placeholder={tr('Message this thread')}
              canAttach={props.task.talkFiles}
              isThread
              working={working()}
              stop={() => store.stopWork(id, taskId)}
              send={(text, files) => store.sendToThread(ref, threadId, text, { files })}
            />
          </Show>
        </>
      }
    />
  )
}
