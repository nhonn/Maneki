import { createEffect, createMemo, createSignal, For, Show, untrack } from 'solid-js'
import type { BotStore } from '@desktop/store/bot-store'
import { attachmentSymbol } from '@desktop/views/chat/attachment-symbol'
import { byteCount } from '@desktop/lib/byte-count'
import { showsAsImage, type Attachment, type Entry, type SharedFile } from '@shared/models'
import { HStack, Icon, IconButton, Spinner, Text, VStack } from '../../components/ui'
import { follow } from '../../lib/follow'
import { tr } from '../../lib/words'
import '@desktop/views/chat/attachments.css'

// Files in a chat: what the user sent and what a bot shared, read from the computer when they are shown or saved.

/** A picture's bytes under no type of their own, so nothing in one ever runs as a page. */
const asURL = (data: Uint8Array) => URL.createObjectURL(new Blob([data as BlobPart], { type: 'application/octet-stream' }))

function save(name: string, data: Uint8Array) {
  const url = asURL(data)
  const link = document.createElement('a')
  link.href = url
  link.download = name
  link.click()
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

function FileRow(props: { store: BotStore; file: Attachment; load: () => Promise<Uint8Array | null> }) {
  const [url, setURL] = createSignal<string | null>(null)
  const [saving, setSaving] = createSignal(false)
  const store = follow(untrack(() => props.store))
  // A chat shows from this browser's copy before its computer is reached; once loaded, a picture outlives the connection.
  const reached = createMemo((was?: boolean) => was === true || store().connection.kind === 'online')
  createEffect(
    () => (reached() && showsAsImage(props.file) ? props.file.id : null),
    (id) => {
      if (!id) return
      let made: string | null = null
      let gone = false
      void untrack(() => props.load()).then((data) => {
        if (!data || gone) return
        made = asURL(data)
        setURL(made)
      })
      return () => {
        gone = true
        if (made) URL.revokeObjectURL(made)
      }
    },
  )
  const download = async () => {
    setSaving(true)
    const data = await props.load()
    setSaving(false)
    if (data) save(props.file.name, data)
    else props.store.setError(tr("Couldn't read this file from the computer."))
  }
  return (
    <VStack gap={4}>
      <Show when={url()}>{(src) => <img src={src()} alt={props.file.name} class="attachment-image thumbnail" />}</Show>
      <HStack gap={8} class="attachment-file">
        <Icon name={attachmentSymbol(props.file.name)} size={16} color="var(--secondary)" />
        <VStack grow>
          <Text size="subheadline" tone="text" truncate>{props.file.name}</Text>
          <Text size="caption" tone="tertiary">{byteCount(props.file.size)}</Text>
        </VStack>
        <Show when={!saving()} fallback={<Spinner size={14} />}>
          <IconButton title={tr('Download')} icon="arrow.down.circle" onClick={() => void download()} />
        </Show>
      </HStack>
    </VStack>
  )
}

export const SentFiles = (props: { store: BotStore; entry: Entry; botId: string }) => (
  <For each={props.entry.data.attachments ?? []} keyed={(f) => f.id}>
    {(file) => <FileRow store={props.store} file={file()} load={() => props.store.attachmentData(file().id, props.botId)} />}
  </For>
)

export const SharedFiles = (props: { store: BotStore; entry: Entry }) => (
  <div class="file-message-cards">
    <For each={(props.entry.data.files ?? []) as SharedFile[]} keyed={(f) => f.id}>
      {(file) => <FileRow store={props.store} file={file()} load={() => props.store.sharedFileData(file(), props.entry.id)} />}
    </For>
  </div>
)
