import { useRef, type PointerEventHandler } from 'react'
import { departmentsOf, type Organization, type Unit } from '@shared/organization'
import { fill } from '@shared/fill'
import { BotAvatar } from '../../components/Avatar'
import { IconButton, Pill } from '../../components/Controls'
import { Icon } from '../../components/Icon'
import { Action } from '../../components/Primitives'
import { HStack, IconSlot, VStack } from '../../components/Stack'
import { Text } from '../../components/Text'
import { useTr } from '../../lib/use-language'
import { botsIn, leads, type ChartBot } from './chart-bots'

type Held = (bot: ChartBot, card: () => HTMLElement | null) => { onPointerDown: PointerEventHandler }

interface Props {
  chart: Organization
  organization: Unit
  bots: ChartBot[]
  /** The unit whose details are open. */
  selected: string | null
  /** The department a dragged bot is over. */
  over: string | null
  /** The bot being dragged. */
  lifted: string | null
  hold: Held
  open: (unit: Unit) => void
  addDepartment: (organization: Unit) => void
  addBot: (department: Unit) => void
  openBot: (bot: ChartBot) => void
  onContext: (bot: ChartBot, at: { x: number; y: number }) => void
}

/** One organization as a tree: itself, its departments side by side, and under each its bots, the lead on top. */
export function OrganizationChart(props: Props) {
  const { chart, organization, bots, selected, open, addDepartment } = props
  const departments = departmentsOf(chart, organization.id)
  const count = bots.filter((bot) => departments.some((department) => department.id === bot.department)).length
  return (
    <section className="org-tree" aria-label={organization.name}>
      <UnitCard unit={organization} icon="building.2" count={count} selected={selected === organization.id} open={() => open(organization)}
        add={chart.editable ? { title: 'New department', run: () => addDepartment(organization) } : null} />
      <div className="org-branches">
        {departments.map((department) => <Department key={department.id} department={department} {...props} />)}
      </div>
    </section>
  )
}

function Department({ department, bots, selected, over, lifted, hold, open, addBot, openBot, onContext }: Props & { department: Unit }) {
  const tr = useTr()
  const inIt = botsIn(bots, department)
  return (
    <div className="org-branch">
      <div className={`org-department${over === department.id ? ' over' : ''}`} data-department={department.id}>
        <UnitCard unit={department} icon="tray" count={inIt.length} selected={selected === department.id} open={() => open(department)}
          add={{ title: 'New bot', run: () => addBot(department) }} />
        <VStack gap={2} className="org-bots">
          {inIt.map((bot) => (
            <BotCard key={bot.key} bot={bot} lead={leads(bot, department.lead)} lifted={lifted === bot.key}
              hold={hold} open={() => openBot(bot)} onContext={(at) => onContext(bot, at)} />
          ))}
          {inIt.length ? null : <Text as="div" size="caption" tone="secondary" className="org-empty">{tr('No bots yet. Drag one here.')}</Text>}
        </VStack>
      </div>
    </div>
  )
}

/** An organization or a department: a click opens its details. */
function UnitCard({ unit, icon, count, selected, open, add }: { unit: Unit; icon: string; count: number; selected: boolean; open: () => void; add: { title: string; run: () => void } | null }) {
  const tr = useTr()
  const bots = count === 1 ? tr('1 bot') : fill(tr('{count} bots'), { count: String(count) })
  return (
    <HStack gap={4} className={`org-unit${selected ? ' selected' : ''}`}>
      <Action className="org-unit-open" aria-pressed={selected} title={unit.about || unit.name} onClick={open}>
        <IconSlot width={20} tone="secondary"><Icon name={icon} size={15} /></IconSlot>
        <VStack as="span" grow>
          <Text weight="semibold" truncate>{unit.name}</Text>
          <Text size="caption" tone="secondary" tabular>{bots}</Text>
        </VStack>
      </Action>
      {add ? <IconButton title={add.title} icon="plus" size={24} onClick={add.run} /> : null}
    </HStack>
  )
}

/** A bot under its department: a click opens its chat, a drag moves it to another department. */
export function BotCard({ bot, lead, lifted = false, hold, open, onContext }: { bot: ChartBot; lead: boolean; lifted?: boolean; hold?: Held; open?: () => void; onContext?: (at: { x: number; y: number }) => void }) {
  const tr = useTr()
  const card = useRef<HTMLButtonElement>(null)
  const where = bot.computer && (bot.online ? bot.computer : fill(tr('{name}, offline'), { name: bot.computer }))
  const title = bot.live ? bot.about || bot.name : fill(tr('Move it on {name}, where it runs.'), { name: bot.computer ?? '' })
  return (
    <Action ref={card} className={`org-bot${lifted ? ' lifted' : ''}`} title={title} aria-disabled={!bot.live} {...(bot.live ? hold?.(bot, () => card.current) : {})}
      onClick={() => bot.live && open?.()}
      onContextMenu={(e) => {
        e.preventDefault()
        if (bot.live) onContext?.({ x: e.clientX, y: e.clientY })
      }}>
      {bot.live ? <BotAvatar bot={bot.live.bot} size={26} animated={false} /> : <IconSlot width={26} tone="secondary"><Icon name="desktopcomputer" size={15} /></IconSlot>}
      <VStack as="span" grow>
        <Text truncate>{bot.name}</Text>
        {where ? <Text size="caption" tone="secondary" truncate>{where}</Text> : null}
      </VStack>
      {lead ? <Pill fill="var(--field)" className="org-lead"><Text size="caption" tone="secondary">{tr('Lead')}</Text></Pill> : null}
    </Action>
  )
}
