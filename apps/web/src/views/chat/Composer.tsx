import { createEffect, createMemo, createSignal, For, onCleanup, Show } from 'solid-js'
import { byteCount } from '@desktop/lib/byte-count'
import { messagePreview } from '@desktop/lib/message-preview'
import type { BotStore } from '@desktop/store/bot-store'
import { fileSize, MAX_FILE_SIZE, type OutgoingFile } from '@desktop/store/outgoing-files'
import { attachmentSymbol } from '@desktop/views/chat/attachment-symbol'
import { commandInsert, slashTrigger } from '@desktop/views/chat/command-capsules'
import { composerEnter } from '@desktop/views/chat/composer-keyboard'
import { mentionSuggestions, returnMentions, withMention } from '@desktop/views/chat/mentions'
import { builtInCommand, chatCommands, matching, offeredAt, shownWords, slashCommands, type SlashCommand } from '@desktop/views/chat/slash-commands'
import { fill } from '@shared/fill'
import { isGroup, type Bot, type ReplyQuote } from '@shared/models'
import { Avatar } from '../../components/Avatar'
import { HStack, Icon, IconButton, Text } from '../../components/ui'
import { tr } from '../../lib/words'
import { readFiles } from '../../platform/bridge'
import '@desktop/views/chat/composer.css'

interface Skill { id: string; name: string; description: string }

type Suggestion = { id: string; run: () => void; onReturn: boolean } & ({ command: SlashCommand } | { member: Bot })

/** The message box: text, files, `/` commands and `@` members. Its draft stays with `draftKey`. */
export function Composer(props: {
  store: BotStore
  bot: Bot
  draftKey: string
  placeholder: string
  canAttach: boolean
  isThread?: boolean
  working: boolean
  reply?: ReplyQuote | null
  cancelReply?: () => void
  stop: () => void
  send: (text: string, files: OutgoingFile[], pasted: string[]) => void
}) {
  let field!: HTMLTextAreaElement
  let picker!: HTMLInputElement
  const [draft, setText] = createSignal(() => props.store.composerDrafts.get(props.draftKey))
  const [files, setFiles] = createSignal<OutgoingFile[]>(() => props.store.draftFiles.get(props.draftKey))
  const [caret, setCaret] = createSignal(0)
  const [skills, setSkills] = createSignal<Skill[]>([])
  const [marked, setMarked] = createSignal(0)
  const [dismissed, setDismissed] = createSignal<string | null>(null)
  const [dropping, setDropping] = createSignal(false)

  createEffect(
    () => [props.store, props.draftKey] as const,
    ([store, key]) => {
      // A message taken back from the queue, or a saved draft read from disk, lands here too.
      const stops = [store.composerDrafts.subscribe(() => setText(store.composerDrafts.get(key))), store.draftFiles.subscribe(() => setFiles(store.draftFiles.get(key)))]
      return () => stops.forEach((stop) => stop())
    },
  )
  let live = true
  onCleanup(() => (live = false))
  /** The computer's skills, asked for as a command is begun. */
  const loadSkills = () =>
    void props.store.client?.call<{ items: Skill[] }>('skills').then((r) => live && setSkills(r.items), (e: unknown) => console.warn('skills failed', e))

  const setDraft = (text: string) => props.store.composerDrafts.set(props.draftKey, text)
  const members = () => (isGroup(props.bot) ? props.store.members(props.bot) : [])
  const trigger = () => slashTrigger(draft(), caret())

  const run = (command: SlashCommand) => {
    const at = trigger()
    if (command.unavailable) return props.store.setError(tr(command.unavailable.text))
    if (command.action.kind === 'new') {
      props.store.newSession(props.bot.id, 'command')
      setDraft('')
    } else if (at) setDraft(draft().slice(0, at.start) + commandInsert(draft(), at, command.name) + draft().slice(at.end))
    field.focus()
  }
  const suggestions = createMemo((): Suggestion[] => {
    if (dismissed() === draft()) return []
    const at = trigger()
    if (at) {
      const all = chatCommands(slashCommands(props.bot, '', skills(), members(), props.store.hasPlanThreads), !!props.isThread)
      return offeredAt(matching(all, at.query), at.place).map((command) => ({ id: command.name, command, run: () => run(command), onReturn: command.name !== at.query }))
    }
    if (caret() !== draft().length) return []
    return mentionSuggestions(draft(), members()).map((member) => ({
      id: member.id,
      member,
      run: () => {
        setDraft(withMention(draft(), member))
        field.focus()
      },
      onReturn: returnMentions(member, draft()),
    }))
  })
  const highlight = () => Math.min(marked(), suggestions().length - 1)

  const add = async (list: Iterable<File>) => {
    if (!props.canAttach) return
    const fits: OutgoingFile[] = []
    for (const file of await readFiles(list)) {
      if (file.data.length > MAX_FILE_SIZE) props.store.setError(fill(tr('{name} is larger than 100 MB.'), { name: file.name }))
      else fits.push({ id: crypto.randomUUID(), name: file.name, data: file.data })
    }
    props.store.draftFiles.set(props.draftKey, [...props.store.draftFiles.get(props.draftKey), ...fits])
  }
  const remove = (id: string) => props.store.draftFiles.set(props.draftKey, props.store.draftFiles.get(props.draftKey).filter((f) => f.id !== id))

  const empty = () => !draft().trim() && !files().length
  const stops = () => props.working && empty()
  const submit = () => {
    const text = field.value
    if (!text.trim() && !files().length) return
    const command = files().length || props.isThread ? null : builtInCommand(props.bot, text, props.store.hasPlanThreads)
    if (command) return run(command)
    props.send(text, files(), props.store.composerDrafts.takePasted(props.draftKey))
    setDraft('')
    props.store.draftFiles.set(props.draftKey, [])
    props.cancelReply?.()
    field.focus()
  }

  const onKey = (e: KeyboardEvent) => {
    const list = suggestions()
    if (list.length && !e.isComposing) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault()
        return setMarked((highlight() + (e.key === 'ArrowDown' ? 1 : list.length - 1)) % list.length)
      }
      const picked = list[highlight()]!
      if ((e.key === 'Tab' && !e.shiftKey) || (composerEnter(e) === 'send' && picked.onReturn)) {
        e.preventDefault()
        return picked.run()
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        return setDismissed(draft())
      }
    }
    if (composerEnter(e) === 'send') {
      e.preventDefault()
      submit()
    } else if (e.key === 'Escape') props.cancelReply?.()
  }

  return (
    <div
      class={['composer', { 'web-dropping': dropping() }]}
      onDragOver={(e) => {
        if (!props.canAttach || !e.dataTransfer?.types.includes('Files')) return
        e.preventDefault()
        setDropping(true)
      }}
      onDragLeave={() => setDropping(false)}
      onDrop={(e) => {
        e.preventDefault()
        setDropping(false)
        void add(e.dataTransfer?.files ?? [])
      }}
    >
      <div class="composer-surface">
        <Show when={suggestions().length}>
          <div class="web-suggestions" role="listbox" aria-label={tr('Suggestions')}>
            <For each={suggestions()} keyed={(s) => s.id}>
              {(s, index) => (
                <button type="button" role="option" aria-selected={index() === highlight() ? 'true' : 'false'} class={['panel-row', { highlight: index() === highlight() }]} onPointerDown={(e) => e.preventDefault()} onClick={() => s().run()}>
                  <SuggestionWords of={s()} />
                </button>
              )}
            </For>
          </div>
        </Show>
        <Show when={props.reply}>
          {(quote) => (
            <HStack gap={4} class="composer-reply">
              <HStack gap={6} class="composer-reply-quote">
                <Icon name="text.bubble" size={12} color="var(--secondary)" />
                <Text size="footnote" tone="secondary" truncate grow>{`“${messagePreview(quote().text)}”`}</Text>
              </HStack>
              <IconButton title={tr('Cancel reply')} icon="xmark" size={24} onClick={() => props.cancelReply?.()} />
            </HStack>
          )}
        </Show>
        <Show when={files().length}>
          <div class="file-chips">
            <For each={files()} keyed={(f) => f.id}>
              {(file) => (
                <span class="file-chip">
                  <Icon name={attachmentSymbol(file().name)} size={12} />
                  <Text size="caption" truncate class="file-chip-name" title={file().name}>{file().name}</Text>
                  <Text size="caption" tone="tertiary">{byteCount(fileSize(file()))}</Text>
                  <button type="button" class="file-chip-remove" title={tr('Remove')} aria-label={tr('Remove')} onClick={() => remove(file().id)}><Icon name="xmark" size={9} /></button>
                </span>
              )}
            </For>
          </div>
        </Show>
        <div class="composer-box">
          <div class="composer-field">
            <textarea
              ref={(el) => (field = el)}
              class="composer-input web-composer-input"
              rows={1}
              value={draft()}
              placeholder={props.placeholder}
              aria-label={props.placeholder}
              onInput={(e) => {
                const at = e.currentTarget.selectionStart
                setCaret(at)
                setMarked(0)
                setDraft(e.currentTarget.value)
                if (slashTrigger(e.currentTarget.value, at)?.query === '') loadSkills()
              }}
              onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
              onKeyDown={onKey}
              onPaste={(e) => {
                // Sent marked as pasted: memory never takes it as the user's own words.
                const text = e.clipboardData?.getData('text/plain')
                if (text) return props.store.composerDrafts.addPasted(props.draftKey, [text])
                if (!e.clipboardData?.files.length) return
                e.preventDefault()
                void add([...e.clipboardData.files])
              }}
            />
          </div>
          <div class="composer-toolbar">
            <Show when={props.canAttach}>
              <button type="button" class="composer-add" title={tr('Add files')} aria-label={tr('Add files')} onClick={() => picker.click()}><Icon name="plus" size={13} weight="medium" /></button>
              <input
                ref={(el) => (picker = el)}
                type="file"
                multiple
                hidden
                onChange={(e) => {
                  void add([...(e.currentTarget.files ?? [])])
                  e.currentTarget.value = ''
                }}
              />
            </Show>
            <span class="composer-toolbar-space" />
            <button
              type="button"
              class={['composer-send', { interrupt: stops() }]}
              disabled={!stops() && empty()}
              title={tr(stops() ? 'Stop' : 'Send')}
              aria-label={tr(stops() ? 'Stop' : 'Send')}
              onClick={() => (stops() ? props.stop() : submit())}
            >
              <span class="composer-symbol active" aria-hidden="true"><Icon name={stops() ? 'stop.fill' : 'arrow.up'} size={stops() ? 12 : 14} weight="bold" /></span>
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}

function SuggestionWords(props: { of: Suggestion }) {
  const command = () => ('command' in props.of ? props.of.command : null)
  const member = () => ('member' in props.of ? props.of.member : null)
  return (
    <>
      <Show when={member()}>{(bot) => <><Avatar bot={bot()} size={20} still /><Text grow truncate>{bot().name}</Text></>}</Show>
      <Show when={command()}>
        {(c) => (
          <>
            <Icon name={c().icon.startsWith('agent:') ? 'terminal' : c().icon} size={13} />
            <Text weight="medium">{`/${c().name}`}</Text>
            <Text size="caption" tone="secondary" grow truncate>{shownWords(c(), tr).detail}</Text>
          </>
        )}
      </Show>
    </>
  )
}
