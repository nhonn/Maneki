import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { limitUnitName, organizationsOf, unitName, unitOf, type Organization, type Unit } from '@shared/organization'
import { ChoicePicker, IconButton } from '../../components/Controls'
import { AnchoredMenu, type MenuItem } from '../../components/Menu'
import { usePresence } from '../../components/Overlay'
import { ScrollPage } from '../../components/PageFrame'
import { HStack, Spacer, VStack } from '../../components/Stack'
import { Text } from '../../components/Text'
import { useTr } from '../../lib/use-language'
import type { BotStore } from '../../store/bot-store'
import { useStore } from '../../store/context'
import type { ComputerChoice } from '../computer-choice'
import { NameDialog, type Naming } from '../NameDialog'
import { chartBots, leads, type ChartBot } from './chart-bots'
import { DeleteUnitDialog, destinations } from './DeleteUnitDialog'
import { BotCard, OrganizationChart } from './OrganizationChart'
import { UnitPanel } from './UnitPanel'
import { useBotDrag } from './use-bot-drag'
import './organization.css'

interface Props {
  chart: Organization
  computer: ComputerChoice | null
  /** Every computer the app is connected to: a bot of another one is moved there. */
  stores: BotStore[]
  /** The unit whose details show. */
  shown: string | null
  show: (unit: string | null) => void
  rename: (unit: Unit, to: string) => void
  newBot: (department: string) => void
  openBot: (bot: ChartBot) => void
  /** A bot's own menu (Move to department…), as in the bots list. */
  botItems: (bot: ChartBot) => MenuItem[]
}

/** The user's organizations as charts: bots are dragged between departments, and a click on an organization or a
 * department shows what its bots share. */
export function OrganizationPage({ chart, computer, stores, shown, show, rename, newBot, openBot, botItems }: Props) {
  const tr = useTr()
  const store = useStore()
  const [naming, setNaming] = useState<Naming | null>(null)
  const [deleting, setDeleting] = useState<Unit | null>(null)
  const [context, setContext] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null)
  const bots = chartBots(store, chart, stores)
  const { drag, ghost, handlers } = useBotDrag((bot, to) => {
    const department = unitOf(chart, to)
    if (bot.live && department) void bot.live.store.chart.move(bot.live.bot, department)
  })
  const unit = unitOf(chart, shown) ?? null
  // The one picked stays in sight beside its details, also while they slide in and take width from the chart.
  const main = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const chartView = main.current
    if (!chartView || !unit?.id) return
    const watch = new ResizeObserver(() => void chartView.querySelector('.org-unit.selected')?.scrollIntoView({ block: 'nearest', inline: 'nearest' }))
    watch.observe(chartView)
    return () => watch.disconnect()
  }, [unit?.id])
  const addDepartment = (organization: Unit) => setNaming({ title: 'New department', name: '', save: (name) => void store.chart.createDepartment(organization.id, name).then((id) => id && show(id)) })
  const addOrganization = () => setNaming({ title: 'New organization', name: '', message: 'Its bots share nothing with those of your other organizations, and can\'t message them.',
    save: (name) => void store.chart.createOrganization(name).then((id) => id && show(id)) })
  const contextItems = (bot: ChartBot): MenuItem[] => {
    const department = unitOf(chart, bot.department)
    return [
      ...(chart.editable && department && bot.uid && !leads(bot, department.lead) ? [{ title: 'Make department lead', icon: 'person.crop.circle.badge.checkmark', action: () => void store.chart.setLead(department, bot.uid!) }] : []),
      ...botItems(bot),
    ]
  }
  return (
    <HStack align="stretch" className="organization-page">
      <VStack grow>
        <HStack gap={8} className="organization-header">
          <Text as="h2" size="title2" weight="semibold">{tr('Organization')}</Text>
          <Spacer min={8} />
          {computer ? <ChoicePicker selection={computer.selection} options={computer.options} onChange={computer.onChange} /> : null}
          {chart.editable ? <IconButton title="New organization" icon="plus" onClick={addOrganization} /> : null}
        </HStack>
        <ScrollPage ref={main} className="organization-main">
          <div className="organization-trees">
            {organizationsOf(chart).map((organization) => (
              <OrganizationChart key={organization.id} chart={chart} organization={organization} bots={bots} selected={unit?.id ?? null}
                over={drag?.over ?? null} lifted={drag?.bot.key ?? null} hold={handlers} open={(picked) => show(picked.id === unit?.id ? null : picked.id)}
                addDepartment={addDepartment} addBot={(department) => newBot(department.id)} openBot={openBot}
                onContext={(bot, at) => setContext({ ...at, items: contextItems(bot) })} />
            ))}
          </div>
        </ScrollPage>
      </VStack>
      <Panel unit={unit} chart={chart} bots={bots} close={() => show(null)} remove={setDeleting}
        rename={(picked) => setNaming({ title: 'Rename', name: picked.name, save: (name) => rename(picked, name) })} />
      {drag ? createPortal(
        <div ref={ghost} className="roster-ghost" style={{ width: drag.width, translate: `${drag.at.x - drag.grab.x}px ${drag.at.y - drag.grab.y}px` }}>
          <div className="roster-ghost-card org-ghost"><BotCard bot={drag.bot} lead={false} /></div>
        </div>, document.body) : null}
      <AnchoredMenu open={context !== null} onClose={() => setContext(null)} point={context} kind="actions" items={() => context?.items ?? []} />
      <NameDialog naming={naming} placeholder="Name" limit={limitUnitName} clean={unitName} onClose={() => setNaming(null)} />
      <DeleteUnitDialog chart={chart} unit={deleting} onClose={() => setDeleting(null)} onDelete={(gone, into) => {
        show(null)
        void store.chart.remove(gone, into)
      }} />
    </HStack>
  )
}

/** The details beside the chart: they slide in, and keep what they showed while they slide out. */
function Panel({ unit, chart, bots, close, rename, remove }: { unit: Unit | null; chart: Organization; bots: ChartBot[]; close: () => void; rename: (unit: Unit) => void; remove: (unit: Unit) => void }) {
  const [last, setLast] = useState(unit)
  if (unit && unit !== last) setLast(unit)
  const { mounted, shown } = usePresence(unit !== null)
  const showing = unit ?? last
  return (
    <aside className={`organization-panel${shown ? ' shown' : ''}`} inert={!unit} aria-label={showing?.name}>
      {mounted && showing ? (
        <UnitPanel chart={chart} unit={showing} bots={bots} close={close} rename={() => rename(showing)}
          remove={destinations(chart, showing).length ? () => remove(showing) : null} />
      ) : null}
    </aside>
  )
}
