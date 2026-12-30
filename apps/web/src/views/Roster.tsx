import { createMemo, For, Match, Show, Switch } from 'solid-js'
import { messagePreview } from '@desktop/lib/message-preview'
import { prefs } from '@desktop/lib/prefs'
import { hiddenSection, rosterLines } from '@desktop/lib/roster-sections'
import type { BotStore } from '@desktop/store/bot-store'
import { fill } from '@shared/fill'
import { folderName, isGroup, type Bot } from '@shared/models'
import { lastLine, rosterLine } from '@shared/work'
import { Avatar } from '../components/Avatar'
import { BlobOrb } from '../components/Orb'
import { Button, HStack, Icon, IconButton, MenuButton, Reveal, Spinner, Text, VStack } from '../components/ui'
import { follow, followPref } from '../lib/follow'
import { tr } from '../lib/words'
import { model } from '../store/web-model'
import type { SheetKind } from './App'
import '@desktop/views/chat-window.css'
import '@desktop/views/sidebar-header.css'
import '@desktop/views/computer-roster.css'
import '@desktop/components/notification-dot.css'

const DOT = { needsYou: ['Needs you', 'needs-you'], failed: ['Failed', 'failed'], unread: ['Unread', 'unread'] } as const

export function Roster(props: { open: (sheet: SheetKind) => void }) {
  const web = follow(model)
  const online = () => web().openStores.filter((s) => s.connection.kind === 'online' && !s.mismatch)
  return (
    <aside class="sidebar">
      <div class="sidebar-content">
        <header class="sidebar-header">
          <Text size="title3" weight="semibold" tone="text" truncate grow>{tr('Bots')}</Text>
          <Show when={online().length > 1} fallback={
            <IconButton title={tr('New bot')} icon="plus" size={32} class="sidebar-header-action" disabled={!online().length} onClick={() => props.open({ kind: 'bot', store: online()[0]!, bot: null })} />
          }>
            <MenuButton title={tr('New bot')} icon="plus" items={online().map((store) => ({ title: store.hostName, icon: 'desktopcomputer', action: () => props.open({ kind: 'bot', store, bot: null }) }))} />
          </Show>
          <IconButton title={tr('Computers')} icon="desktopcomputer" size={32} class="sidebar-header-action" onClick={() => props.open({ kind: 'computers' })} />
          <IconButton title={tr('Settings')} icon="gearshape" size={32} class="sidebar-header-action" onClick={() => props.open({ kind: 'settings' })} />
        </header>
        <nav class="roster" aria-label={tr('Bots')}>
          <Show when={web().loaded} fallback={<HStack justify="center"><Spinner /></HStack>}>
            <For each={web().openStores} keyed={(s) => s.computer.id}>
              {(store) => <ComputerBots store={web().stores.get(store().computer.id) ?? store()} name={web().openStores.length > 1} edit={(bot) => props.open({ kind: 'bot', store: store(), bot })} />}
            </For>
          </Show>
        </nav>
      </div>
    </aside>
  )
}

function ComputerBots(props: { store: BotStore; name: boolean; edit: (bot: Bot) => void }) {
  const web = follow(model)
  // Read through the model, which tells of every store's change.
  const store = () => (web(), props.store)
  const folded = followPref(prefs.collapsedRosterSections)
  const openHidden = followPref(prefs.openHiddenSections)
  const lines = createMemo(() => rosterLines(store().roster.map((bot) => ({ bot })), folded()))
  const hidden = () => hiddenSection(store().hiddenBots.map((bot) => ({ bot })), openHidden().includes(store().computer.id))
  const toggle = (list: { get: () => string[]; set: (next: string[]) => void }, key: string) =>
    list.set(list.get().includes(key) ? list.get().filter((x) => x !== key) : [...list.get(), key])
  return (
    <section aria-label={store().hostName}>
      <Show when={props.name || store().connection.kind !== 'online' || store().mismatch}><ComputerLine store={props.store} /></Show>
      <For each={lines()} keyed={(line) => (line.kind === 'row' ? line.item.bot.id : `${line.kind}:${line.kind === 'section' ? line.name : ''}`)}>
        {(line) => {
          const section = () => {
            const at = line()
            return at.kind === 'section' ? at : null
          }
          const bot = () => {
            const at = line()
            return at.kind === 'row' ? at.item.bot : null
          }
          return (
            <Switch>
              <Match when={bot()}>{(at) => <BotRow store={props.store} bot={at()} />}</Match>
              <Match when={section()}>
                {(at) => (
                  <>
                    <Heading title={at().name} open={!at().folded} toggle={() => toggle(prefs.collapsedRosterSections, at().name)} />
                    <Reveal open={!at().folded}><For each={at().items} keyed={(i) => i.bot.id}>{(item) => <BotRow store={props.store} bot={item().bot} />}</For></Reveal>
                  </>
                )}
              </Match>
            </Switch>
          )
        }}
      </For>
      <Show when={hidden().items.length}>
        <Heading title={tr('Hidden')} open={hidden().open} toggle={() => toggle(prefs.openHiddenSections, props.store.computer.id)} />
        <Reveal open={hidden().open}><For each={hidden().items} keyed={(i) => i.bot.id}>{(item) => <BotRow store={props.store} bot={item().bot} />}</For></Reveal>
      </Show>
      <Show when={store().connection.kind === 'online' && !store().mismatch && !store().roster.length}>
        <VStack gap={12} align="center" class="roster-empty">
          <Text tone="secondary">{tr('No bots yet')}</Text>
        </VStack>
      </Show>
    </section>
  )
}

const Heading = (props: { title: string; open: boolean; toggle: () => void }) => (
  <button type="button" class="web-roster-heading" aria-expanded={props.open ? 'true' : 'false'} onClick={() => props.toggle()}>
    <HStack gap={4}>
      <Text size="caption" weight="medium" tone="tertiary" truncate>{props.title}</Text>
      <span class={['disclosure-chevron', { open: props.open }]}><Icon name="chevron.right" size={9} weight="semibold" /></span>
    </HStack>
  </button>
)

/** A computer's name and link, and an update it needs before this page works with it. */
function ComputerLine(props: { store: BotStore }) {
  const web = follow(model)
  const store = () => (web(), props.store)
  const behind = () => store().mismatch?.kind === 'updateHost'
  return (
    <VStack gap={8} class="web-roster-heading">
      <HStack gap={6}>
        <Icon name="desktopcomputer" size={11} color="var(--tertiary)" />
        <Text size="caption" weight="medium" tone="secondary" truncate grow>{store().hostName}</Text>
        <Show when={store().connection.kind !== 'online' || store().mismatch}><Text size="caption" tone="tertiary">{tr(store().connectionLabel)}</Text></Show>
      </HStack>
      <Show when={behind()}>
        <VStack gap={8} align="flex-start">
          <Text size="caption" tone="secondary">{tr('Its Codync is too old for this page.')}</Text>
          <Show when={store().hostUpdate?.kind !== 'requested'} fallback={<HStack gap={6}><Spinner size={12} /><Text size="caption" tone="secondary">{tr('Updating…')}</Text></HStack>}>
            <Button onClick={() => props.store.requestHostUpdate()}>{tr('Update')}</Button>
          </Show>
        </VStack>
      </Show>
    </VStack>
  )
}

function BotRow(props: { store: BotStore; bot: Bot }) {
  const web = follow(model)
  const selected = () => web().selection?.botId === props.bot.id && web().selection?.computerId === props.store.computer.id
  const line = () => rosterLine(props.bot, tr)
  const quiet = () =>
    messagePreview(lastLine(props.bot, tr) ?? (props.bot.status === 'failed' ? tr('Something went wrong') : isGroup(props.bot) ? fill(tr('{count} bots'), { count: String(props.bot.members.length) }) : folderName(props.bot, tr)))
  return (
    <button
      type="button"
      class={['roster-row web-roster-row', { selected: selected() }]}
      aria-current={selected() ? 'true' : undefined}
      onClick={() => model.select({ computerId: props.store.computer.id, botId: props.bot.id })}
    >
      <HStack gap={10} class="bot-row">
        <Avatar bot={props.bot} members={props.store.members(props.bot)} size={30} still={!line()} />
        <VStack gap={2} class="bot-row-text">
          <HStack gap={4}>
            <Show when={props.bot.pinned}><Icon name="pin.fill" size={10} color="var(--tertiary)" /></Show>
            <Text weight={props.bot.dot ? 'semibold' : 'medium'} tone="text" truncate>{props.bot.name}</Text>
          </HStack>
          <HStack gap={6}>
            <Show when={line() && line()!.kind !== 'work'}><BlobOrb size={14} waiting={line()!.kind === 'needsYou'} /></Show>
            <Text size="callout" tone={line()?.kind === 'needsYou' ? 'attention' : props.bot.status === 'failed' ? 'danger' : 'secondary'} truncate grow>{line()?.text ?? quiet()}</Text>
            <Show when={props.bot.dot}>{(dot) => <span role="img" class={['notification-dot', DOT[dot()][1]]} aria-label={tr(DOT[dot()][0])} title={tr(DOT[dot()][0])} />}</Show>
          </HStack>
        </VStack>
      </HStack>
    </button>
  )
}
