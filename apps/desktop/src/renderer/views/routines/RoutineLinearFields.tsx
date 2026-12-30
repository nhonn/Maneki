import { linearEvents, statusesOf, type LinearChoices } from '@shared/linear'
import { CardSection, ChoicePicker, DropdownMenu } from '../../components/Controls'
import { Icon } from '../../components/Icon'
import { Text } from '../../components/Text'
import { useFetched } from '../../lib/use-fetched'
import { useTr } from '../../lib/use-language'
import { useStore } from '../../store/context'
import { LabeledRow } from './RoutineScheduleFields'
import type { RoutineScheduleDraft } from './routine'

const ANY = { teams: [], labels: [] } satisfies LinearChoices

/** What in Linear starts the routine: the event, the team, and the status it comes to or the label it gets. */
export function RoutineLinearFields({ schedule, update }: { schedule: RoutineScheduleDraft; update: (change: Partial<RoutineScheduleDraft>) => void }) {
  const tr = useTr()
  const store = useStore()
  const { fetched, error } = useFetched(() => store.linearChoices(), [store])
  const choices = fetched ?? ANY
  const about = linearEvents.find((e) => e.id === schedule.linearEvent)?.value ?? null
  const named = (list: string[], chosen: string) => (!chosen || list.includes(chosen) ? list : [chosen, ...list])
  const teams = named(choices.teams.map((t) => t.key), schedule.linearTeam)
    .map((key) => ({ id: key, name: choices.teams.find((t) => t.key === key)?.name ?? key }))
  const values = named(about === 'label' ? choices.labels : statusesOf(choices, schedule.linearTeam), schedule.linearValue)
    .map((name) => ({ id: name, name }))
  const pickTeam = (linearTeam: string) => {
    // A status the new team doesn't have would never come.
    const kept = about !== 'status' || statusesOf(choices, linearTeam).includes(schedule.linearValue)
    update({ linearTeam, linearValue: kept ? schedule.linearValue : '' })
  }
  return (
    <CardSection
      footer={error
        ? <Text size="callout" tone="danger">{tr(error)}</Text>
        : 'Starts within about a minute. This computer has to be on; what happened while it was off, up to three days, starts it later.'}
    >
      <LabeledRow label="When">
        <ChoicePicker
          selection={schedule.linearEvent}
          options={linearEvents.map((e) => ({ id: e.id as string, label: e.label }))}
          onChange={(linearEvent) => update({ linearEvent, linearValue: '' })}
        />
      </LabeledRow>
      <LabeledRow label="Team">
        <NamePicker any={tr('Any team')} selection={schedule.linearTeam} options={teams} onChange={pickTeam} />
      </LabeledRow>
      {about ? (
        <LabeledRow key={about} label={about === 'status' ? 'Status' : 'Label'} className="fade-in">
          <NamePicker any={tr(about === 'status' ? 'Any status' : 'Any label')} selection={schedule.linearValue} options={values} onChange={(linearValue) => update({ linearValue })} />
        </LabeledRow>
      ) : null}
    </CardSection>
  )
}

/** Picks one of the names a workspace gave its things, shown as they are, or any of them (an empty id). */
function NamePicker({ any, selection, options, onChange }: { any: string; selection: string; options: { id: string; name: string }[]; onChange: (id: string) => void }) {
  const all = [{ id: '', name: any }, ...options]
  const shown = all.find((o) => o.id === selection)?.name ?? selection
  return (
    <DropdownMenu
      title={shown}
      className="choice-picker outlined"
      search={options.length > 8 ? 'Search' : undefined}
      items={() => all.map((o) => ({ title: o.name, verbatim: true, selected: o.id === selection, action: () => onChange(o.id) }))}
    >
      <Text lines={2} grow className="choice-label">{shown}</Text>
      <Icon name="chevron.down" size={10} weight="semibold" color="var(--secondary)" />
    </DropdownMenu>
  )
}
