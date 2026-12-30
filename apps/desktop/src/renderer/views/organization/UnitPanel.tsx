import { useState } from 'react'
import { sharedBy, sharesOf, unitOf, type Organization, type ShareKind, type Unit } from '@shared/organization'
import { fill } from '@shared/fill'
import { CardForm, CardSection, ChoicePicker, IconButton, RowLabel, ValueRow } from '../../components/Controls'
import { Icon } from '../../components/Icon'
import { ModalHeader, Sheet } from '../../components/Overlay'
import { HStack, IconSlot, VStack } from '../../components/Stack'
import { Text } from '../../components/Text'
import { useTr } from '../../lib/use-language'
import { useStore } from '../../store/context'
import { lastPathComponent, usePlugins } from '../bots/drafts'
import { FolderPicker } from '../bots/FolderPicker'
import { AutoTextArea, SwitchRow } from '../bots/parts'
import { WebLink } from '../marketplace/pieces'
import { botsIn, type ChartBot } from './chart-bots'
import { LinkDialog } from './LinkDialog'

/** What a unit's description may hold (`chart.rs`). */
const ABOUT_LIMIT = 1000

/** The details of an organization or a department: what it is for, who leads it, and what its bots share. */
export function UnitPanel({ chart, unit, bots, rename, remove, close }: {
  chart: Organization
  unit: Unit
  bots: ChartBot[]
  rename: () => void
  remove: (() => void) | null
  close: () => void
}) {
  const tr = useTr()
  const store = useStore()
  const plugins = usePlugins(store)
  const isDepartment = unit.kind === 'department'
  return (
    <div className="organization-panel-content">
      <ModalHeader title={unit.name} subtitle={isDepartment ? unitOf(chart, unit.parent)?.name : undefined} onClose={close}
        trailing={chart.editable ? <>
          <IconButton title="Rename" icon="pencil" onClick={rename} />
          {remove ? <IconButton title="Delete" icon="trash" onClick={remove} /> : null}
        </> : null} />
      <CardForm>
        <CardSection title="About" footer={isDepartment ? 'Every bot of this department reads it.' : 'Every bot of this organization reads it.'}>
          {chart.editable
            ? <About key={unit.id} unit={unit} />
            : <Text tone={unit.about ? 'text' : 'secondary'}>{unit.about || tr('No description')}</Text>}
        </CardSection>
        {isDepartment ? <CardSection><LeadRow unit={unit} bots={botsIn(bots, unit)} editable={chart.editable} /></CardSection> : null}
        <Links unit={unit} editable={chart.editable} />
        <Toggles title="Connectors" empty="No connectors yet. Add GitHub, Linear, Notion and more from Extensions." kind="connector" chart={chart} unit={unit} items={plugins?.connectors ?? []} />
        <Toggles title="Skills" empty="No skills yet. Get some from Extensions, or write your own." kind="skill" chart={chart} unit={unit} items={plugins?.skills ?? []} />
        <Folders chart={chart} unit={unit} />
      </CardForm>
    </div>
  )
}

/** The description, saved when the field is left. */
function About({ unit }: { unit: Unit }) {
  const store = useStore()
  const [text, setText] = useState(unit.about)
  const [saved, setSaved] = useState(unit.about)
  // Changed on another device: this field follows unless it was edited here.
  if (unit.about !== saved) {
    setSaved(unit.about)
    if (text === saved) setText(unit.about)
  }
  const save = () => {
    const about = text.trim()
    if (about !== unit.about) void store.chart.describe(unit, about)
  }
  return (
    <div onBlur={save}>
      <AutoTextArea className="field-box" value={text} minRows={3} maxRows={8} onChange={(typed) => setText([...typed].slice(0, ABOUT_LIMIT).join(''))}
        placeholder={unit.kind === 'department' ? 'What this department does, and how it works.' : 'What this organization does.'} />
    </div>
  )
}

function LeadRow({ unit, bots, editable }: { unit: Unit; bots: ChartBot[]; editable: boolean }) {
  const tr = useTr()
  const store = useStore()
  const options = bots.flatMap((bot) => (bot.uid ? [{ id: bot.uid, label: bot.name, detail: bot.computer ?? undefined }] : []))
  const lead = options.find((bot) => bot.id === unit.lead)
  return (
    <ValueRow label="Lead" detail="Hands out this department's work and follows it. Bots of other departments ask it first." value={editable && options.length ? undefined : lead?.label ?? tr('No bots yet')}>
      {editable && options.length ? <ChoicePicker selection={unit.lead ?? ''} options={options} onChange={(id) => void store.chart.setLead(unit, id)} /> : null}
    </ValueRow>
  )
}

/** Linear teams, documents and sites the bots work with. */
function Links({ unit, editable }: { unit: Unit; editable: boolean }) {
  const tr = useTr()
  const store = useStore()
  const [adding, setAdding] = useState(false)
  return <>
    <CardSection title="Links" footer="A Linear team, a document, a site: the bots here work with these. To open them, they need a connector of the service."
      accessory={editable ? <IconButton title="Add link" icon="plus" size={24} onClick={() => setAdding(true)} /> : null}>
      {unit.links.length ? null : <Text tone="secondary">{tr('No links yet')}</Text>}
      {unit.links.map((link) => (
        <HStack key={link.id || link.url} gap={8}>
          <IconSlot width={18} tone="secondary"><Icon name="link" size={14} /></IconSlot>
          <VStack gap={2} align="flex-start" grow>
            <WebLink title={link.title} url={link.url} />
            <Text size="caption" tone="secondary" lines={2}>{link.note || link.url}</Text>
          </VStack>
          {editable ? <IconButton title="Remove link" icon="minus.circle" size={24} onClick={() => void store.chart.setLinks(unit, unit.links.filter((other) => other !== link))} /> : null}
        </HStack>
      ))}
    </CardSection>
    <LinkDialog open={adding} onClose={() => setAdding(false)} onAdd={(link) => void store.chart.setLinks(unit, [...unit.links, { id: '', ...link }])} />
  </>
}

/** Installed connectors or skills, each shared with the unit's bots or not; what its organization shares stays on. */
function Toggles({ title, empty, kind, chart, unit, items }: { title: string; empty: string; kind: ShareKind; chart: Organization; unit: Unit; items: { id: string; name: string }[] }) {
  const tr = useTr()
  const store = useStore()
  return (
    <CardSection title={title}>
      {items.length ? null : <Text tone="secondary">{tr(empty)}</Text>}
      {items.map(({ id, name }) => {
        const from = unit.parent ? sharedBy(chart, unit.id, kind, id) : undefined
        const above = from && from.id !== unit.id ? from : undefined
        return <SwitchRow key={id} title={name} detail={above ? fill(tr('Shared by {name}'), { name: above.name }) : null} disabled={!!above}
          on={!!above || sharesOf(chart, unit.id, kind).includes(id)} onChange={(on) => void store.chart.share(unit, kind, id, on)} />
      })}
    </CardSection>
  )
}

/** Folders of this computer the unit's bots read. */
function Folders({ chart, unit }: { chart: Organization; unit: Unit }) {
  const tr = useTr()
  const store = useStore()
  const [picking, setPicking] = useState(false)
  const own = sharesOf(chart, unit.id, 'folder')
  const above = unit.parent ? sharesOf(chart, unit.parent, 'folder').filter((path) => !own.includes(path)) : []
  const from = fill(tr('Shared by {name}'), { name: unitOf(chart, unit.parent)?.name ?? '' })
  return <>
    <CardSection title="Folders" footer={fill(tr('Documents and code on {name} the bots here may read.'), { name: store.hostName })}
      accessory={<IconButton title="Add folder" icon="plus" size={24} onClick={() => setPicking(true)} />}>
      {own.length + above.length ? null : <Text tone="secondary">{tr('No folders yet')}</Text>}
      {[...above, ...own].map((path) => (
        <HStack key={path} gap={8}>
          <IconSlot width={18} tone="secondary"><Icon name="folder" size={14} /></IconSlot>
          <RowLabel grow label={<Text truncate>{lastPathComponent(path)}</Text>} detail={above.includes(path) ? from : path} />
          {above.includes(path) ? null : <IconButton title="Remove folder" icon="minus.circle" size={24} onClick={() => void store.chart.share(unit, 'folder', path, false)} />}
        </HStack>
      ))}
    </CardSection>
    <Sheet open={picking} onClose={() => setPicking(false)} width={460} height={520}>
      <FolderPicker title="Add folder" detail="The bots here can read what is in it." start={own.at(-1) ?? store.hello?.home ?? null} onPick={(path) => {
        setPicking(false)
        void store.chart.share(unit, 'folder', path, true)
      }} />
    </Sheet>
  </>
}
