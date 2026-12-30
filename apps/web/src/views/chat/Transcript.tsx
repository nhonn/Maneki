import { createEffect, createMemo, createSignal, For, Match, onCleanup, onSettled, Show, Switch, type Element } from 'solid-js'
import { BlobOrb } from '../../components/Orb'
import { analytics } from '@desktop/store/analytics'
import { QUICK_REACTIONS, type BotStore } from '@desktop/store/bot-store'
import { messagePreview } from '@desktop/lib/message-preview'
import { buildChat, callLength, type ChatItem } from '@desktop/views/chat/chat-items'
import { requestLine } from '@desktop/views/chat/requests'
import { isAnswering } from '../../lib/answering'
import { fill } from '@shared/fill'
import { isGroup, type Entry, type ReplyQuote } from '@shared/models'
import { Button, HStack, Icon, IconButton, MenuButton, Reveal, Spinner, Text, VStack, type MenuItem } from '../../components/ui'
import { dateTime, elapsed, separatorTime, tr } from '../../lib/words'
import { DecisionCard, PermissionCard } from './Cards'
import { SentFiles, SharedFiles } from './Files'
import { Markdown } from './Markdown'
import { Fold, Step, Steps } from './Steps'
import '@desktop/views/chat/chat.css'
import '@desktop/views/chat/chat-controls.css'

/** What the rows act on: a bot's chat, or one of its threads. */
export interface Place {
  store: BotStore
  /** Whose files the user's messages hold. */
  botId: string
  isThread: boolean
  retry: (entry: Entry) => void
  discard: (entry: Entry) => void
  /** Own words in answer to a choice card. */
  answer: (text: string) => void
  /** Quotes a message in the box; none in a thread. */
  quote?: (quote: ReplyQuote) => void
}

/** What a turn does now, since when, and what it did so far. */
export interface Now {
  activity: string
  since: number | null
  needsYou: boolean
  steps: Entry[]
}

const PAGE_TOP = 200
const atEnd = (el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight < 40

/** Messages oldest first; the view stays at the newest until the reader scrolls up. */
export function Transcript(props: { place: Place; entries: Entry[]; now: Now | null; intro?: Element; steps?: boolean; more?: boolean; loadOlder?: () => Promise<boolean> }) {
  let scroller!: HTMLDivElement
  let content!: HTMLDivElement
  let following = true
  const [away, setAway] = createSignal(false)
  const [loading, setLoading] = createSignal(false)
  const items = createMemo(() => buildChat(props.entries, { steps: !!props.steps }))
  const toEnd = () => scroller.scrollTo({ top: scroller.scrollHeight })
  const follow = (on: boolean) => {
    following = on
    setAway(!on)
  }

  const older = async () => {
    if (loading() || !props.more || !props.loadOlder) return
    setLoading(true)
    const below = scroller.scrollHeight - scroller.scrollTop
    dry = !(await props.loadOlder())
    setLoading(false)
    // The reader keeps their place: the new rows go in above it.
    requestAnimationFrame(() => {
      if (!following) scroller.scrollTop = scroller.scrollHeight - below
    })
  }

  // A chat too short to scroll asks for more by itself, until a page brings nothing.
  let dry = false
  const fill = () => {
    if (dry || loading() || !props.more || scroller.clientHeight === 0 || scroller.scrollHeight - scroller.clientHeight >= PAGE_TOP) return
    void older().then(fill)
  }

  onSettled(() => {
    const observer = new ResizeObserver(() => {
      if (following) toEnd()
      fill()
    })
    observer.observe(content)
    observer.observe(scroller)
    return () => observer.disconnect()
  })
  // What the user sends brings the chat back to the newest.
  createEffect(
    () => {
      const last = props.entries.at(-1)
      return last?.kind === 'user' && last.data.status === 'sending' ? last.id : null
    },
    (sending) => {
      if (!sending) return
      follow(true)
      toEnd()
    },
  )

  return (
    <div class="transcript-frame">
      <div
        ref={(el) => (scroller = el)}
        class="transcript"
        role="log"
        aria-label={tr('Messages')}
        onScroll={() => {
          follow(atEnd(scroller))
          if (scroller.scrollTop < PAGE_TOP && !following) void older()
        }}
      >
        <div ref={(el) => (content = el)} class="transcript-content">
          <Show when={props.more}>
            <button type="button" class="load-earlier" disabled={loading()} onClick={() => void older()}>
              <Show when={!loading()} fallback={<Spinner size={14} />}>{tr('Load earlier messages')}</Show>
            </button>
          </Show>
          <Show when={!items().length}>{props.intro}</Show>
          <For each={items()} keyed={(item) => item.id}>{(item) => <Row place={props.place} item={item()} />}</For>
          <Show when={props.now}>{(now) => <Working now={now()} />}</Show>
          <div class="chat-end" />
        </div>
      </div>
      <Show when={away()}>
        <div class="jump-to-latest shown">
          <IconButton title={tr('Jump to latest')} icon="arrow.down" onClick={() => {
            follow(true)
            toEnd()
          }} />
        </div>
      </Show>
    </div>
  )
}

function Working(props: { now: Now }) {
  const [open, setOpen] = createSignal(false)
  const [time, setTime] = createSignal(Date.now())
  const timer = setInterval(() => setTime(Date.now()), 1000)
  onCleanup(() => clearInterval(timer))
  return (
    <VStack align="flex-start" class="working-room">
      <div class={['working', { expanded: open() }]}>
        <button type="button" class="working-toggle" aria-expanded={open() ? 'true' : 'false'} title={tr(open() ? 'Hide steps' : 'Show steps')} onClick={() => setOpen(!open())}>
          <HStack gap={8} class="working-status">
            <BlobOrb size={16} waiting={props.now.needsYou} />
            <Text size="subheadline" tone={props.now.needsYou ? 'attention' : 'secondary'} truncate grow>{tr(props.now.activity || 'Working…')}</Text>
            <Show when={props.now.since}>{(since) => <Text size="footnote" tone="tertiary">{elapsed(since(), time())}</Text>}</Show>
            <span class={['disclosure-chevron', { open: open() }]}><Icon name="chevron.right" size={10} weight="semibold" /></span>
          </HStack>
        </button>
        <Reveal open={open()}>
          <div class="working-steps">
            <Show when={props.now.steps.length} fallback={<Text tone="tertiary">{tr('Nothing yet.')}</Text>}><Steps entries={props.now.steps} /></Show>
          </div>
        </Reveal>
      </div>
    </VStack>
  )
}

function Row(props: { place: Place; item: ChatItem }): Element {
  const of = <K extends ChatItem['kind']>(kind: K) => (props.item.kind === kind ? (props.item as Extract<ChatItem, { kind: K }>) : null)
  return (
    <Switch>
      <Match when={of('separator')}>{(it) => <Text block size="caption" tone="tertiary" class="time-separator">{separatorTime(it().date)}</Text>}</Match>
      <Match when={of('entry')}>
        {(it) => <div class={['chat-row', { 'group-start': it().groupStart, notice: it().entry.kind === 'notice' }]}><EntryView place={props.place} entry={it().entry} first={it().groupStart} /></div>}
      </Match>
      <Match when={of('steps')}>
        {(it) => <div class="chat-row step"><Fold icon="list.bullet" label={tr('Steps')} note={String(it().entries.length)}><Steps entries={it().entries} /></Fold></div>}
      </Match>
      <Match when={of('requests')}>
        {(it) => (
          <div class="chat-row step">
            <Fold icon="checkmark.shield" label={requestLine(it().entries.at(-1)!.data, tr).text} note={String(it().entries.length)}>
              <For each={it().entries} keyed={(e) => e.id}>{(e) => <PermissionCard store={props.place.store} entry={e()} answering={null} />}</For>
            </Fold>
          </div>
        )}
      </Match>
      <Match when={of('routineRuns')}>
        {(it) => <Notice>{`${tr(it().entry.data.text ?? '')} · ${it().entries.length}`}</Notice>}
      </Match>
      <Match when={of('conversation') ?? of('talks')}>
        {(it) => <Notice>{it().entry.data.heading ?? it().entry.data.text ?? tr('Conversation')}</Notice>}
      </Match>
    </Switch>
  )
}

const Notice = (props: { children: Element }) => <Text block size="footnote" tone="secondary" class="chat-notice">{props.children}</Text>

function EntryView(props: { place: Place; entry: Entry; first: boolean }): Element {
  const kind = () => props.entry.kind
  const store = () => props.place.store
  const answering = () => isAnswering(store(), props.entry.id)
  return (
    <Switch fallback={<Step entry={props.entry} />}>
      <Match when={kind() === 'user'}><UserMessage place={props.place} entry={props.entry} /></Match>
      <Match when={kind() === 'agent' && !props.place.isThread}><AgentMessage place={props.place} entry={props.entry} first={props.first} /></Match>
      <Match when={kind() === 'permission'}><PermissionCard store={store()} entry={props.entry} answering={answering()} /></Match>
      <Match when={kind() === 'notice' && props.entry.data.decision}>
        <DecisionCard store={store()} entry={props.entry} answering={answering()} reply={props.place.answer} />
      </Match>
      <Match when={kind() === 'notice'}><NoticeRow store={store()} entry={props.entry} answering={answering()} /></Match>
    </Switch>
  )
}

function NoticeRow(props: { store: BotStore; entry: Entry; answering: string | null }) {
  const data = () => props.entry.data
  const text = () => tr(data().text ?? '')
  return (
    <Switch fallback={<Notice>{text()}</Notice>}>
      <Match when={data().callSeconds !== undefined}><Notice>{text() + callLength(data().callSeconds)}</Notice></Match>
      <Match when={data().newSession}>
        <HStack gap={10} class="session-divider"><Text size="caption" tone="tertiary">{text() || tr('New session')}</Text></HStack>
      </Match>
      <Match when={data().style === 'error'}>
        <HStack align="flex-start" gap={8} class="chat-notice-error">
          <Icon name="exclamationmark.triangle.fill" size={10} color="var(--danger)" />
          <Text size="footnote" tone="text" class="selectable">{text()}</Text>
        </HStack>
      </Match>
      <Match when={data().continueChain}>
        <VStack gap={8} align="center">
          <Notice>{text()}</Notice>
          <Show when={props.answering === null} fallback={<Spinner size={14} />}><Button onClick={() => props.store.continueChain(props.entry)}>{tr('Continue')}</Button></Show>
        </VStack>
      </Match>
      {/* Asked for on that computer or in the apps: here its state only. */}
      <Match when={data().connectionRequest}><Notice>{text() || tr('Finish this in the Codync app')}</Notice></Match>
    </Switch>
  )
}

const quoteOf = (entry: Entry): ReplyQuote => ({ id: entry.id, author: entry.kind === 'user' ? 'user' : (entry.data.author ?? entry.botId), text: (entry.data.text ?? '').slice(0, 500) })

/** Reactions, Reply and Copy beside a message. */
function Actions(props: { place: Place; entry: Entry; more?: MenuItem[]; trailing?: boolean }) {
  const items = (): MenuItem[] => {
    const { place, entry } = props
    const text = entry.data.text
    return [
      ...(place.quote ? [{ title: tr('Reply'), icon: 'arrowshape.turn.up.left', action: () => place.quote!(quoteOf(entry)) }] : []),
      ...(text ? [{ title: tr('Copy'), icon: 'square.on.square', action: () => void navigator.clipboard.writeText(text) }] : []),
      ...(props.more ?? []),
    ]
  }
  return (
    <div class={['message-actions web-actions', { leading: !props.trailing, trailing: !!props.trailing }]}>
      <MenuButton
        title={tr('More message actions')}
        icon="ellipsis"
        items={items()}
        emoji={props.place.isThread ? undefined : { all: QUICK_REACTIONS, pick: (emoji) => props.place.store.react(props.entry, emoji) }}
      />
    </div>
  )
}

function Reactions(props: { store: BotStore; entry: Entry }) {
  const theirs = () => [...new Set((props.entry.data.botReactions ?? []).map((r) => r.emoji))]
  return (
    <Show when={(props.entry.data.reactions?.length ?? 0) + theirs().length}>
      <HStack gap={4}>
        <For each={props.entry.data.reactions ?? []}>
          {(emoji) => (
            <button type="button" class="reaction-chip" title={fill(tr('Remove {emoji}'), { emoji })} onClick={() => props.store.react(props.entry, emoji)}><Text>{emoji}</Text></button>
          )}
        </For>
        <For each={theirs()}>{(emoji) => <span class="reaction-chip"><Text>{emoji}</Text></span>}</For>
      </HStack>
    </Show>
  )
}

/** The message another answers; a press goes to it when it is loaded. */
function Quote(props: { quote: ReplyQuote; class?: string }) {
  const show = (from: Element) => {
    const row = (from as HTMLElement).closest('.transcript')?.querySelector(`[data-entry-id="${CSS.escape(props.quote.id)}"]`)
    row?.scrollIntoView({ block: 'center' })
    analytics.track({ event: 'quote_opened', found: !!row })
  }
  return (
    <button type="button" class={['bubble-quote', props.class]} title={tr('Show the quoted message')} onClick={(e) => show(e.currentTarget)}>
      <Icon name="text.bubble" size={12} color="var(--secondary)" />
      <Text size="footnote" tone="secondary" truncate grow>{`“${messagePreview(props.quote.text)}”`}</Text>
    </button>
  )
}

function UserMessage(props: { place: Place; entry: Entry }) {
  const data = () => props.entry.data
  const failed = () => data().status === 'failed'
  return (
    <VStack align="flex-end">
      <div class="message user" data-entry-id={props.entry.id} title={dateTime(props.entry.createdAt)}>
        <div class="message-body">
          <SentFiles store={props.place.store} entry={props.entry} botId={props.place.botId} />
          <Show when={data().text}>
            <div class="bubble user selectable">
              <Show when={data().replyTo}>{(quote) => <Quote quote={quote()} />}</Show>
              <span class="web-sent">{data().text}</span>
            </div>
          </Show>
          <Switch>
            <Match when={data().status === 'sending'}><Text size="caption" tone="tertiary">{tr('Sending…')}</Text></Match>
            <Match when={data().status === 'queued'}><Text size="caption" tone="tertiary">{tr('Waiting')}</Text></Match>
            <Match when={data().status === 'cancelled'}><Text size="caption" tone="tertiary">{tr('Not sent — stopped')}</Text></Match>
            <Match when={failed()}>
              <HStack gap={8}>
                <Text size="caption" tone="danger">{tr('Not sent')}</Text>
                <Button style="link" onClick={() => props.place.retry(props.entry)}>{tr('Try again')}</Button>
              </HStack>
            </Match>
          </Switch>
          <Actions
            place={props.place}
            entry={props.entry}
            more={failed() ? [{ title: tr('Delete'), icon: 'trash', destructive: true, action: () => props.place.discard(props.entry) }] : []}
          />
        </div>
      </div>
      <Reactions store={props.place.store} entry={props.entry} />
    </VStack>
  )
}

function AgentMessage(props: { place: Place; entry: Entry; first: boolean }) {
  const data = () => props.entry.data
  const author = () => {
    const bot = props.place.store.bots.get(props.place.botId)
    return props.first && bot && isGroup(bot) && data().author ? (props.place.store.bots.get(data().author!)?.name ?? null) : null
  }
  return (
    <VStack align="flex-start" gap={4}>
      <Show when={author()}>{(name) => <Text size="caption" tone="secondary" class="author-label">{name()}</Text>}</Show>
      <div class="message agent" data-entry-id={props.entry.id} title={dateTime(props.entry.createdAt)}>
        <Show when={data().replyTo}>{(quote) => <Quote quote={quote()} class="agent-quote" />}</Show>
        <div class="message-body">
          <Show when={data().files?.length}><SharedFiles store={props.place.store} entry={props.entry} /></Show>
          <Show when={data().artifact}>
            {(artifact) => (
              <HStack gap={8} class="attachment-file">
                <Icon name="doc.richtext" size={16} color="var(--secondary)" />
                <VStack grow>
                  <Text size="subheadline" tone="text" truncate>{artifact().title}</Text>
                  <Text size="caption" tone="tertiary">{tr('Open it in the Codync app')}</Text>
                </VStack>
              </HStack>
            )}
          </Show>
          <Show when={data().text}>{(text) => <div class="bubble agent"><Markdown text={text()} /></div>}</Show>
          <Actions place={props.place} entry={props.entry} trailing />
        </div>
      </div>
      <Reactions store={props.place.store} entry={props.entry} />
    </VStack>
  )
}

