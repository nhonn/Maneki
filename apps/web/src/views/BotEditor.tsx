import { createEffect, createMemo, createSignal, For, Show, untrack } from 'solid-js'
import type { BotStore } from '@desktop/store/bot-store'
import { AVATAR_COLORS, AVATAR_SHAPES } from '@desktop/lib/theme'
import { agentModelsRequest } from '@desktop/views/bots/agent-models-query'
import { fillDefaults, isValid, newDraft, normalized } from '@desktop/views/bots/drafts'
import { modeChoices } from '@shared/agent-mode'
import { modelLabel, type AgentModels } from '@shared/agent-models'
import { draftOf, isGroup, type Bot, type BotDraft, type DirListing } from '@shared/models'
import { Character } from '../components/Avatar'
import { Button, Field, HStack, Icon, IconButton, Sheet, Spinner, Switch, Text, VStack } from '../components/ui'
import { follow } from '../lib/follow'
import { tr } from '../lib/words'
import { model } from '../store/web-model'
import '@desktop/views/bots/folder-picker.css'

/** A bot's name, look, agent, folder and instructions. The rest of its settings stays as it is: the draft carries it. */
export function BotEditor(props: { store: BotStore; bot: Bot | null; close: () => void }) {
  const { store, saved, start } = untrack(() => ({ store: props.store, saved: props.bot, start: props.bot ? draftOf(props.bot) : fillDefaults(props.store, newDraft()) }))
  const web = follow(model)
  const [draft, setDraft] = createSignal<BotDraft>(start)
  const [saving, setSaving] = createSignal(false)
  const [error, setError] = createSignal<string | null>(null)
  const [browsing, setBrowsing] = createSignal(false)
  const change = (part: Partial<BotDraft>) => setDraft((d) => ({ ...d, ...part }))
  const group = saved !== null && isGroup(saved)
  const backends = () => (web(), (store.hello?.backends ?? []).filter((b) => b.available || b.id === draft().backend))

  const models = () => (web(), store.modelsFor(draft().backend, draft().loginProfile ?? null))
  createEffect(
    () => (group ? null : ([draft().backend, draft().loginProfile ?? null] as const)),
    (at) => {
      if (!at) return
      void store.client
        ?.call<AgentModels>('agentModels', agentModelsRequest(at[0], at[1], false, undefined), 300_000)
        .then((list) => store.keepModels(at[0], at[1], list), (e: unknown) => console.warn('models failed', e))
    },
  )
  const modes = createMemo(() => modeChoices(draft().mode ?? null, models()))

  const save = async (event: Event) => {
    event.preventDefault()
    if (saving() || (saved && !isValid(draft()))) return
    setSaving(true)
    setError(null)
    try {
      if (group) await store.updateGroup({ id: saved.id, kind: 'group', name: draft().name.trim(), description: draft().description, members: saved.members, pinned: saved.pinned })
      else {
        const bot = await store.save(normalized({ ...draft(), name: draft().name.trim() }, saved ?? undefined))
        if (!saved) model.select({ computerId: store.computer.id, botId: bot.id })
      }
      props.close()
    } catch (e) {
      setSaving(false)
      setError(e instanceof Error ? e.message : String(e))
    }
  }

  return (
    <Sheet
      title={tr(!saved ? 'New bot' : group ? 'Group' : 'Settings')}
      onClose={() => props.close()}
      actions={
        <>
          <Button onClick={() => props.close()}>{tr('Cancel')}</Button>
          <button type="submit" form="bot-form" class="styled-button primary" disabled={saving() || (saved !== null && !isValid(draft()))}>
            <Show when={!saving()} fallback={<Spinner size={14} />}>{tr(saved ? 'Save' : 'Create')}</Show>
          </button>
        </>
      }
    >
      <form id="bot-form" class="web-form" onSubmit={(e) => void save(e)}>
        <Show when={!group}><Look draft={draft()} change={change} /></Show>
        <Field label={tr('Name')} note={saved ? undefined : tr('Left empty, it gets one after its first conversations.')}>
          <input class="web-input" value={draft().name} maxlength="80" onInput={(e) => change({ name: e.currentTarget.value })} />
        </Field>
        <Field label={tr(group ? 'What this group is for' : 'What it does')}>
          <textarea class="web-input" value={draft().description} onInput={(e) => change({ description: e.currentTarget.value })} />
        </Field>
        <Show when={!group}>
          <Field label={tr('Agent')}>
            <select class="web-input" onChange={(e) => change({ backend: e.currentTarget.value, loginProfile: null, model: null, modelOptions: {}, mode: draft().mode === 'auto' ? 'auto' : null })}>
              <For each={backends()} keyed={(b) => b.id}>{(b) => <option value={b().id} selected={b().id === draft().backend}>{b().name}</option>}</For>
            </select>
          </Field>
          <Show when={models()?.models.length}>
            <Field label={tr('Model')}>
              <select class="web-input" onChange={(e) => change({ model: e.currentTarget.value || null, modelOptions: {} })}>
                <option value="" selected={!draft().model}>{tr('Default')}</option>
                <For each={models()?.models ?? []} keyed={(m) => m.id}>{(m) => <option value={m().id} selected={m().id === draft().model}>{modelLabel(m())}</option>}</For>
                <Show when={draft().model && !models()?.models.some((m) => m.id === draft().model)}><option value={draft().model!} selected>{draft().model}</option></Show>
              </select>
            </Field>
          </Show>
          <Field label={tr('Approvals')} note={modes().selected.note ? tr(modes().selected.note!) : undefined}>
            <select class="web-input" onChange={(e) => change({ mode: e.currentTarget.value || null })}>
              <For each={modes().choices} keyed={(m) => m.id ?? ''}>
                {(m) => <option value={m().id ?? ''} selected={m().id === modes().selected.id}>{m().codync ? tr(m().label) : m().label}</option>}
              </For>
            </select>
          </Field>
          <Field label={tr('Folder')} note={draft().cwd ? undefined : tr('Left empty, it gets its own.')}>
            <HStack gap={8}>
              <input class="web-input" value={draft().cwd} spellcheck="false" autocomplete="off" onInput={(e) => change({ cwd: e.currentTarget.value })} />
              <IconButton title={tr('Browse')} icon="folder" onClick={(e) => {
                e.preventDefault()
                setBrowsing(!browsing())
              }} />
            </HStack>
          </Field>
          <Show when={browsing()}><Folders store={store} at={start.cwd} pick={(cwd) => change({ cwd })} /></Show>
          <Show when={saved}><Switch label={tr('Can manage other bots')} on={!!draft().manageTeam} onChange={(manageTeam) => change({ manageTeam })} /></Show>
        </Show>
        <Show when={error()}>{(message) => <Text size="footnote" tone="danger" class="selectable">{message()}</Text>}</Show>
      </form>
    </Sheet>
  )
}

function Look(props: { draft: BotDraft; change: (part: Partial<BotDraft>) => void }) {
  return (
    <VStack gap={12} align="center">
      <Character shape={props.draft.avatarShape} color={props.draft.avatarColor} size={72} mood="idle" />
      <div class="web-swatches" role="radiogroup" aria-label={tr('Shape')}>
        <For each={AVATAR_SHAPES}>
          {(shape) => (
            <button type="button" role="radio" class="web-swatch" aria-checked={shape === props.draft.avatarShape ? 'true' : 'false'} aria-label={shape} onClick={() => props.change({ avatarShape: shape })}>
              <Character shape={shape} color="gray" size={26} mood="idle" />
            </button>
          )}
        </For>
      </div>
      <div class="web-swatches" role="radiogroup" aria-label={tr('Color')}>
        <For each={AVATAR_COLORS}>
          {(color) => (
            <button type="button" role="radio" class="web-swatch" aria-checked={color.id === props.draft.avatarColor ? 'true' : 'false'} aria-label={tr(color.label)} title={tr(color.label)} onClick={() => props.change({ avatarColor: color.id })}>
              <span class="web-swatch-dot" style={{ background: color.hex }} />
            </button>
          )}
        </For>
      </div>
    </VStack>
  )
}

/** The computer's own folders, one level at a time. */
function Folders(props: { store: BotStore; at: string; pick: (path: string) => void }) {
  const [listing, setListing] = createSignal<DirListing | null>(null)
  const go = (path: string | null) =>
    void props.store.listDirs(path).then(
      (next) => {
        setListing(next)
        if (path) props.pick(next.path)
      },
      (e: unknown) => props.store.setError(e instanceof Error ? e.message : String(e)),
    )
  untrack(() => go(props.at || null))
  return (
    <Show when={listing()} fallback={<Spinner />}>
      {(at) => (
        <div class="web-folders">
          <Show when={at().parent}>
            {(parent) => <button type="button" class="workspace-row directory" onClick={() => go(parent())}><Icon name="arrow.up" size={12} /><Text truncate>{at().path}</Text></button>}
          </Show>
          <For each={at().dirs} keyed={(d) => d.path}>
            {(dir) => <button type="button" class="workspace-row directory" onClick={() => go(dir().path)}><Icon name="folder" size={12} /><Text truncate>{dir().name}</Text></button>}
          </For>
        </div>
      )}
    </Show>
  )
}
