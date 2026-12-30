import { createSignal, For, Match, Show, Switch, type Element } from 'solid-js'
import { requestIcon } from '@desktop/views/chat/requests'
import { nestedSteps, subagentLine } from '@desktop/views/chat/steps'
import { toolParams, toolSymbol, toolTitle } from '@desktop/views/chat/tool-labels'
import type { Entry, EntryData, FileDiff } from '@shared/models'
import { HStack, Icon, Reveal, Text, VStack } from '../../components/ui'
import { tr } from '../../lib/words'
import { Markdown } from './Markdown'
import '@desktop/views/chat/step-row.css'
import '@desktop/views/chat/permission-card.css'

/** Text in a well that scrolls past its limit, so all of it can be read. */
export const WholeBox = (props: { children: Element }) => (
  <div class="whole-box"><div class="whole-box-scroll" tabindex="0">{props.children}</div></div>
)

export const CodeBox = (props: { text: string }) => <WholeBox><pre class="selectable code-box-text">{props.text}</pre></WholeBox>

/** Arguments as a quiet two-column list. */
export const ParamRows = (props: { params: [string, string][] }) => (
  <WholeBox>
    <dl class="param-rows">
      <For each={props.params} keyed={false}>
        {(row) => (
          <div class="param-row">
            <Text block size="caption" tone="tertiary" truncate class="param-row-name">{row()[0]}</Text>
            <Text block size="caption" mono tone="secondary" class="selectable param-row-value">{row()[1]}</Text>
          </div>
        )}
      </For>
    </dl>
  </WholeBox>
)

/** One file's change: its path and line counts over the whole colored patch. */
export const DiffView = (props: { diff: FileDiff }) => (
  <VStack gap={4}>
    <HStack gap={6} class="diff-header">
      <Icon name={props.diff.isNew ? 'doc.badge.plus' : 'doc.text'} size={10} />
      <Text grow class="diff-path selectable">{props.diff.path}</Text>
      <Text tone="added">+{props.diff.added}</Text>
      <Text tone="removed">−{props.diff.removed}</Text>
    </HStack>
    <WholeBox>
      <div class="code-box-text selectable">
        <For each={props.diff.patch.replace(/\n$/, '').split('\n')} keyed={false}>
          {(line) => <Text block tone={line().startsWith('+') ? 'added' : line().startsWith('-') ? 'removed' : 'secondary'} class="diff-line">{line() || ' '}</Text>}
        </For>
      </div>
    </WholeBox>
  </VStack>
)

/** A line that opens in place to what it stands for. */
export function Fold(props: { icon: string; label: string; note?: string | null; mark?: Element; children: Element }) {
  const [open, setOpen] = createSignal(false)
  return (
    <VStack gap={4}>
      <button type="button" class="request-line" aria-expanded={open() ? 'true' : 'false'} onClick={() => setOpen(!open())}>
        <span class="request-line-mark"><Icon name={props.icon} size={11} color="var(--secondary)" /></span>
        <Text size="subheadline" tone="secondary" truncate class="request-line-words">{props.label}</Text>
        <Show when={props.note}><Text size="caption" tone="tertiary" truncate>{props.note}</Text></Show>
        {props.mark}
      </button>
      <Reveal open={open()}><VStack gap={8}>{props.children}</VStack></Reveal>
    </VStack>
  )
}

function ToolStep(props: { data: EntryData }) {
  const params = () => toolParams(props.data)
  return (
    <Fold
      icon={props.data.tool ? toolSymbol(props.data.tool.icon) : requestIcon(props.data.toolKind, props.data.title)}
      label={toolTitle(props.data, tr) ?? props.data.title ?? tr('Tool')}
      note={subagentLine(props.data.subagent, tr)}
      mark={<Show when={props.data.status === 'failed'}><Text size="caption" tone="danger">{tr('Failed')}</Text></Show>}
    >
      <Show when={params()}>{(rows) => <ParamRows params={rows()} />}</Show>
      <For each={props.data.diffs ?? []} keyed={false}>{(diff) => <DiffView diff={diff()} />}</For>
      <Show when={props.data.output}>{(output) => <CodeBox text={output()} />}</Show>
    </Fold>
  )
}

/** One thing an agent did on the way: what it said, thought or called, or its plan. */
export function Step(props: { entry: Entry }) {
  return (
    <Switch>
      <Match when={props.entry.kind === 'agent'}><Markdown text={props.entry.data.text ?? ''} /></Match>
      <Match when={props.entry.kind === 'thought'}>
        <Text block size="footnote" tone="secondary" class="selectable step-thought">{props.entry.data.text}</Text>
      </Match>
      <Match when={props.entry.kind === 'tool'}><ToolStep data={props.entry.data} /></Match>
      <Match when={props.entry.kind === 'plan'}>
        <VStack gap={6}>
          <For each={props.entry.data.entries ?? []} keyed={false}>
            {(item) => (
              <HStack gap={6} align="flex-start">
                <Icon name={item().status === 'completed' ? 'checkmark.circle.fill' : item().status === 'in_progress' ? 'circle.dotted' : 'circle'} size={11} color="var(--secondary)" />
                <Text size="caption" grow class={{ 'step-plan-done': item().status === 'completed' }}>{item().content}</Text>
              </HStack>
            )}
          </For>
        </VStack>
      </Match>
    </Switch>
  )
}

export const Steps = (props: { entries: Entry[] }) => (
  <VStack gap={10}>
    <For each={nestedSteps(props.entries)} keyed={(step) => step.entry.id}>
      {(step) => <div class={{ 'step-nested': step().depth > 0 }}><Step entry={step().entry} /></div>}
    </For>
  </VStack>
)
