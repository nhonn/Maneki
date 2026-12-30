import { createSignal, Match, Show, Switch, type Element } from 'solid-js'
import type { BotStore } from '@desktop/store/bot-store'
import { account } from '@desktop/store/account'
import { analytics } from '@desktop/store/analytics'
import { appFloor } from '@desktop/store/cloud'
import type { Bot } from '@shared/models'
import { Button, HStack, Icon, IconButton, Spinner, Text, VStack } from '../components/ui'
import { follow } from '../lib/follow'
import { tr } from '../lib/words'
import { model } from '../store/web-model'
import { BotEditor } from './BotEditor'
import { ChatView, ThreadView } from './chat/ChatView'
import { Computers } from './Computers'
import { Roster } from './Roster'
import { SettingsSheet } from './Settings'
import { Welcome } from './Welcome'

export type SheetKind = { kind: 'settings' } | { kind: 'computers' } | { kind: 'bot'; store: BotStore; bot: Bot | null } | null

export function App() {
  const user = follow(account)
  const floor = follow(appFloor)
  const web = follow(model)
  return (
    <div class="chat-window">
      <Switch fallback={<Main />}>
        <Match when={floor().message !== null}>
          <Page icon="arrow.down.circle" title={tr('Reload to go on')} detail={tr('Codync has a newer version of this page.')}>
            <Button style="primary" onClick={() => location.reload()}>{tr('Reload')}</Button>
          </Page>
        </Match>
        <Match when={!user().isReady}><div class="web-page"><Spinner size={24} /></div></Match>
        <Match when={!user().isSignedIn}><Welcome /></Match>
      </Switch>
      <Show when={web().shownError}>
        {(message) => (
          <div class="web-error" role="alert">
            <HStack gap={8}>
              <Text size="subheadline" tone="text" class="selectable" grow>{message()}</Text>
              <IconButton title={tr('Dismiss')} icon="xmark" size={24} onClick={() => model.clearErrors()} />
            </HStack>
          </div>
        )}
      </Show>
    </div>
  )
}

const Page = (props: { icon: string; title: string; detail: string; children?: Element }) => (
  <div class="web-page">
    <VStack gap={16} class="web-welcome">
      <Icon name={props.icon} size={28} color="var(--secondary)" />
      <Text size="title3" weight="semibold" tone="text">{props.title}</Text>
      <Text tone="secondary">{props.detail}</Text>
      {props.children}
    </VStack>
  </div>
)

/** The roster beside what is open; on a narrow screen one of them. */
function Main() {
  const web = follow(model)
  const [sheet, setSheet] = createSignal<SheetKind>(null)
  const open = (next: SheetKind) => {
    if (next?.kind === 'settings' || next?.kind === 'computers') analytics.track({ event: 'screen_viewed', screen: next.kind })
    setSheet(next)
  }
  const store = () => web().stores.get(web().selection?.computerId ?? '')
  const bot = () => store()?.bots.get(web().selection?.botId ?? '')
  const task = () => {
    const id = web().selection?.taskId
    return id ? bot()?.work.find((t) => t.id === id && t.thread) : undefined
  }
  /** What is shown, by name: another chat is another view, with its own scroll and drafts. */
  const shown = () => (bot() ? [web().selection!.computerId, bot()!.id, task()?.id ?? ''].join('/') : null)
  /** Nothing to chat with yet: the way in is what there is to show, a waiting pairing link first. */
  const none = () => !web().openStores.length && (web().loaded || web().pairing !== null)
  return (
    <>
      <div class={['split', { 'chat-open': shown() !== null }]}>
        <div class="page-frame">
          <Roster open={open} />
          <main class="detail">
            <Show when={shown()} keyed fallback={
              <Show when={none()} fallback={<div class="web-page"><Text tone="tertiary">{tr('Choose a bot to chat with')}</Text></div>}>
                <div class="web-page"><Computers /></div>
              </Show>
            }>
              {(_shown) => (
                <Show when={task()} fallback={<ChatView store={store()!} bot={bot()!} edit={() => open({ kind: 'bot', store: store()!, bot: bot()! })} />}>
                  {(at) => <ThreadView store={store()!} bot={bot()!} task={at()} />}
                </Show>
              )}
            </Show>
          </main>
        </div>
      </div>
      <SheetView sheet={sheet()} close={() => setSheet(null)} />
    </>
  )
}

function SheetView(props: { sheet: SheetKind; close: () => void }) {
  const web = follow(model)
  const bot = () => (props.sheet?.kind === 'bot' ? props.sheet : null)
  return (
    <>
      <Show when={props.sheet?.kind === 'settings'}><SettingsSheet close={props.close} /></Show>
      {/* A pairing link opens it by itself. */}
      <Show when={props.sheet?.kind === 'computers' || (web().pairing && web().openStores.length)}>
        <Computers sheet close={() => {
          model.cancelPairing()
          props.close()
        }} />
      </Show>
      <Show when={bot()} keyed>{(at) => <BotEditor store={at.store} bot={at.bot} close={props.close} />}</Show>
    </>
  )
}
