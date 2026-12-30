import { createSignal, For, Show, type Element } from 'solid-js'
import type { BotStore } from '@desktop/store/bot-store'
import {
  decisionChoice, decisionQuestion, grantOptionLabel, isGrantRequest, isNetworkRequest, networkTitle, permissionHeadline, permissionOptionLabel,
  requestEnding, requestIcon, requestLine, requestName, requestSays, sortedOptions,
} from '@desktop/views/chat/requests'
import { toolComputer } from '@desktop/views/chat/tool-labels'
import { fill } from '@shared/fill'
import type { Entry } from '@shared/models'
import { HStack, Icon, IconButton, Spinner, Text, VStack } from '../../components/ui'
import { tr } from '../../lib/words'
import { CodeBox, DiffView, Fold, ParamRows } from './Steps'

/** Numbered answers; the one on its way spins and the others dim. */
function Answers(props: { options: { id: string; label: string; suggested?: boolean }[]; answering: string | null; answer: (id: string) => void; children?: Element }) {
  return (
    <VStack gap={2} class="decision-options">
      <For each={props.options} keyed={(o) => o.id}>
        {(option, index) => (
          <button
            type="button"
            class={['decision-option', { dimmed: props.answering !== null && props.answering !== option().id }]}
            disabled={props.answering !== null}
            onClick={() => props.answer(option().id)}
          >
            <span class="decision-badge" aria-hidden="true">
              <Show when={props.answering === option().id} fallback={<Text size="caption" weight="semibold" tone="secondary">{index() + 1}</Text>}><Spinner size={12} /></Show>
            </span>
            <Text size="body" tone="text" grow weight={option().suggested ? 'semibold' : 'regular'} class="decision-option-label">{option().label}</Text>
            <Show when={option().suggested}><Text size="caption" tone="tertiary">{tr('Suggested')}</Text></Show>
          </button>
        )}
      </For>
      {props.children}
    </VStack>
  )
}

/** Which of the bot's work a card in its chat comes from. */
const From = (props: { entry: Entry }) => (
  <Show when={props.entry.data.thread}>{(thread) => <Text block size="caption" tone="tertiary" truncate>{`${tr('Work')} · ${thread().title}`}</Text>}</Show>
)

/** What an agent asks to do, whole, with its answers; one line once it's settled. */
export function PermissionCard(props: { store: BotStore; entry: Entry; answering: string | null }) {
  const data = () => props.entry.data
  const says = () => requestSays(data(), tr)
  const own = () => requestName(data().title ?? '')
  const title = () => {
    const d = data()
    if (isNetworkRequest(d)) return networkTitle(d, tr)
    return d.tool || isGrantRequest(d) ? tr(d.tool?.title ?? d.title ?? '') : own().name
  }
  const heading = () => (isGrantRequest(data()) ? tr('Other computers') : isNetworkRequest(data()) ? tr('Sandbox') : ((data().tool ? null : own().source) ?? permissionHeadline(data().toolKind)))
  const where = () => {
    const remote = toolComputer(data())
    const folder = data().cwd?.split('/').filter(Boolean).pop()
    return fill(tr('Runs on {name}{path}'), remote ? { name: remote, path: '' } : { name: props.store.hostName, path: folder ? ` · ${folder}` : '' })
  }
  const options = () =>
    sortedOptions(data().options ?? []).map((o) => ({ id: o.optionId, label: isGrantRequest(data()) ? grantOptionLabel(o, tr) : permissionOptionLabel(o, tr) }))
  const body = () => (
    <>
      <Show when={data().command}>{(command) => <CodeBox text={command()} />}</Show>
      <For each={data().diffs ?? []} keyed={false}>{(diff) => <DiffView diff={diff()} />}</For>
      <Show when={says().params}>{(params) => <ParamRows params={params()} />}</Show>
      <Show when={says().text}>{(text) => <CodeBox text={text()} />}</Show>
    </>
  )
  return (
    <Show
      when={data().status === 'pending'}
      fallback={<Fold icon={requestIcon(data().toolKind, data().title)} label={requestLine(data(), tr).text} note={requestEnding(data(), tr)}>{body()}</Fold>}
    >
      <div class="agent-inset">
        <VStack gap={12} class="permission-card approval-card">
          <VStack gap={8}>
            <HStack gap={6}>
              <Icon name={isNetworkRequest(data()) ? 'globe' : requestIcon(data().toolKind, data().title)} size={12} color="var(--secondary)" />
              <Text size="caption" tone="secondary" grow>{heading()}</Text>
            </HStack>
            <VStack gap={2}>
              <Show when={title() && title() !== data().command?.trim()}>
                <Text block size="body" weight="medium" tone="text" class="permission-card-title selectable">{title()}</Text>
              </Show>
              <Text size="caption" tone="tertiary">{where()}</Text>
              <From entry={props.entry} />
            </VStack>
            <Show when={isGrantRequest(data()) && data().detail}>{(detail) => <Text block size="caption" tone="secondary" class="selectable grant-card-lines">{tr(detail())}</Text>}</Show>
            {body()}
            <Show when={data().summary?.kind === 'note' && data().summary}>
              {(note) => <Text block size="caption" tone="secondary" class="selectable">{fill(tr('Agent’s note: {note}'), { note: note().text })}</Text>}
            </Show>
            <Show when={data().note}>{(note) => <Text block size="subheadline" tone="text" class="permission-card-note">{tr(note())}</Text>}</Show>
          </VStack>
          <Answers options={options()} answering={props.answering} answer={(id) => props.store.respond(props.entry, id)} />
        </VStack>
      </div>
    </Show>
  )
}

/** What a bot asks the user to choose, with room for their own words. */
export function DecisionCard(props: { store: BotStore; entry: Entry; answering: string | null; reply: (text: string) => void }) {
  const [own, setOwn] = createSignal('')
  const data = () => props.entry.data
  const pending = () => data().status === 'pending'
  const ownWords = () => !data().thread && !data().planStart && data().ownWords !== false
  const outcome = () => {
    const d = data()
    if (d.status === 'answered' && d.selected) return decisionChoice(d, d.selected, tr)
    return d.askedAgain ? tr('Asked again below') : tr('No answer — the bot moved on')
  }
  const send = (event: Event) => {
    event.preventDefault()
    if (!own().trim() || props.answering !== null) return
    props.reply(own().trim())
    setOwn('')
  }
  return (
    <div class="agent-inset">
      <VStack gap={12} class="permission-card decision-card">
        <Text block size="headline" weight="semibold" tone="text" class="selectable permission-card-title decision-card-question">{decisionQuestion(data(), tr)}</Text>
        <From entry={props.entry} />
        <Show
          when={pending()}
          fallback={
            <HStack gap={6}>
              <Icon name={data().status === 'answered' ? 'checkmark' : 'clock'} size={10} color="var(--secondary)" />
              <Text size="caption" weight="medium" tone="secondary">{outcome()}</Text>
            </HStack>
          }
        >
          <Answers
            options={(data().choices ?? []).map((choice, i) => ({ id: choice, label: decisionChoice(data(), choice, tr), suggested: data().recommended === i }))}
            answering={props.answering}
            answer={(choice) => props.store.decide(props.entry, choice)}
          >
            <Show when={ownWords()}>
              <form class={['decision-option decision-own', { dimmed: props.answering !== null }]} onSubmit={send}>
                <span class="decision-badge" aria-hidden="true"><Icon name="pencil" size={11} /></span>
                <input
                  value={own()}
                  placeholder={tr('Something else')}
                  aria-label={tr('Something else')}
                  disabled={props.answering !== null}
                  onInput={(e) => setOwn(e.currentTarget.value)}
                />
                <Show when={own().trim()}><IconButton title={tr('Send')} icon="arrow.up" size={24} onClick={send} /></Show>
              </form>
            </Show>
          </Answers>
        </Show>
      </VStack>
    </div>
  )
}
