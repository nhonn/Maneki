import { useState } from 'react'
import type { UnitLink } from '@shared/organization'
import { Dialog, DialogField } from '../../components/Overlay'
import { VStack } from '../../components/Stack'
import { useTr } from '../../lib/use-language'

type NewLink = Omit<UnitLink, 'id'>

const EMPTY: NewLink = { title: '', url: '', note: '' }

/** The link typed so far, once it has a title and a web address; one without a scheme is https. */
function complete({ title, url, note }: NewLink): NewLink | null {
  const address = url.trim()
  const full = /^https?:\/\//.test(address) ? address : `https://${address}`
  if (!title.trim() || !address || !URL.canParse(full) || /\s/.test(full)) return null
  return { title: title.trim(), url: full, note: note.trim() }
}

/** Asks for a link: its title, address and an optional note on what it is for. */
export function LinkDialog({ open, onAdd, onClose }: { open: boolean; onAdd: (link: NewLink) => void; onClose: () => void }) {
  const tr = useTr()
  const [link, setLink] = useState(EMPTY)
  const [wasOpen, setWasOpen] = useState(open)
  if (open !== wasOpen) {
    setWasOpen(open)
    if (open) setLink(EMPTY)
  }
  const ready = complete(link)
  const add = () => ready && onAdd(ready)
  const submit = () => {
    if (!ready) return
    onClose()
    add()
  }
  return (
    <Dialog open={open} title={tr('Add link')} actions={[{ title: 'Add', disabled: !ready, action: add }]} onClose={onClose}>
      <VStack gap={8}>
        <DialogField value={link.title} placeholder={tr('Title')} label={tr('Title')} onChange={(title) => setLink({ ...link, title })} onSubmit={submit} />
        <DialogField value={link.url} placeholder="https://linear.app/…" label={tr('Address')} inputMode="url" onChange={(url) => setLink({ ...link, url })} onSubmit={submit} />
        <DialogField value={link.note} placeholder={tr('What it is for (optional)')} label={tr('What it is for (optional)')} onChange={(note) => setLink({ ...link, note })} onSubmit={submit} />
      </VStack>
    </Dialog>
  )
}
