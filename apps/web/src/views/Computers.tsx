import { createSignal, For, Match, Show, Switch } from 'solid-js'
import type { CloudComputer } from '@desktop/store/cloud'
import { fill } from '@shared/fill'
import { Button, Field, HStack, Icon, IconButton, Sheet, Spinner, Text, VStack } from '../components/ui'
import { follow } from '../lib/follow'
import { tr } from '../lib/words'
import { model, type Pairing } from '../store/web-model'

/** The account's computers: which let this browser in, asking one that doesn't, and pairing with another. */
export function Computers(props: { sheet?: boolean; close?: () => void }) {
  return (
    <Show when={props.sheet} fallback={
      <VStack gap={20} class="web-computers">
        <VStack gap={4}>
          <Text size="title2" weight="bold" tone="text">{tr('Connect a computer')}</Text>
          <Text tone="secondary">{tr('Your bots run on your own computer. It has to let this browser in once.')}</Text>
        </VStack>
        <Body />
      </VStack>
    }>
      <Sheet title={tr('Computers')} onClose={() => props.close?.()}><Body /></Sheet>
    </Show>
  )
}

function Body() {
  const web = follow(model)
  return (
    <VStack gap={20}>
      <Show when={web().pairing} fallback={
        <>
          <VStack gap={8}>
            <For each={web().computers} keyed={(c) => c.computerId}>{(c) => <ComputerCard computer={c()} />}</For>
            <Show when={!web().computers.length}><Text tone="tertiary">{tr('This account has no computer yet.')}</Text></Show>
          </VStack>
          <PairForm />
        </>
      }>
        {(pairing) => <PairingSteps pairing={pairing()} />}
      </Show>
    </VStack>
  )
}

function ComputerCard(props: { computer: CloudComputer }) {
  const web = follow(model)
  const store = () => web().stores.get(props.computer.computerId)
  const asking = () => web().asking.get(props.computer.computerId)
  const state = () => {
    const open = store()
    if (open) return tr(open.connectionLabel)
    return props.computer.online ? tr('Online') : tr('Offline')
  }
  return (
    <VStack gap={12} class="web-computer">
      <HStack gap={10}>
        <Icon name="desktopcomputer" size={16} color="var(--secondary)" />
        <VStack grow>
          <Text weight="medium" tone="text" truncate>{store()?.hostName ?? props.computer.name}</Text>
          <Text size="caption" tone="tertiary">{state()}</Text>
        </VStack>
        <Show when={!store() && !asking()}>
          <Button disabled={!props.computer.online} onClick={() => void model.askAccess(props.computer)}>{tr('Ask for access')}</Button>
        </Show>
      </HStack>
      <Show when={asking()}>
        {(at) => (
          <Show when={at().code} fallback={<HStack gap={8}><Spinner size={14} /><Text size="footnote" tone="secondary">{tr('Asking…')}</Text></HStack>}>
            {(code) => <Compare code={code()} on={props.computer.name} />}
          </Show>
        )}
      </Show>
    </VStack>
  )
}

const Compare = (props: { code: string; on: string }) => (
  <VStack gap={8} align="center">
    <Text size="title" weight="bold" tone="text" class="web-code">{props.code}</Text>
    <Text size="footnote" tone="secondary" class="web-centered">{fill(tr('Approve this browser on {name}, only if it shows the same code.'), { name: props.on })}</Text>
    <Spinner size={14} />
  </VStack>
)

function PairForm() {
  const [text, setText] = createSignal('')
  return (
    <form class="web-form" onSubmit={(e) => {
      e.preventDefault()
      if (text().trim()) void model.readPairing(text().trim())
    }}>
      <Field label={tr('Pair with a code')} note={tr('From Codync on that computer: its pairing link, or the short code under it.')}>
        <HStack gap={8}>
          <input class="web-input" value={text()} placeholder="QRTX-4821" autocomplete="off" spellcheck="false" onInput={(e) => setText(e.currentTarget.value)} />
          <Button submit disabled={!text().trim()}>{tr('Pair')}</Button>
        </HStack>
      </Field>
    </form>
  )
}

/** Nothing reaches the computer before the user says yes to its name: a link can come from anyone. */
function PairingSteps(props: { pairing: Pairing }) {
  const confirm = () => (props.pairing.kind === 'confirm' ? props.pairing : null)
  const waiting = () => (props.pairing.kind === 'waiting' ? props.pairing : null)
  return (
    <Switch fallback={<HStack justify="center"><Spinner /></HStack>}>
      <Match when={confirm()}>
        {(at) => (
          <VStack gap={16}>
            <HStack gap={10}>
              <Icon name="desktopcomputer" size={20} color="var(--secondary)" />
              <VStack grow>
                <Text weight="medium" tone="text">{at().link.name}</Text>
                <Text size="caption" tone="secondary">{tr('Pair only with a computer you know.')}</Text>
              </VStack>
              <IconButton title={tr('Cancel')} icon="xmark" onClick={() => model.cancelPairing()} />
            </HStack>
            <Button style="primary" onClick={() => void model.confirmPairing()}>{tr('Pair')}</Button>
          </VStack>
        )}
      </Match>
      <Match when={waiting()}>{(at) => <Compare code={at().code} on={at().link.name} />}</Match>
    </Switch>
  )
}
