import { useState } from 'react'
import { departmentChoices, type Organization, type Unit } from '@shared/organization'
import { ChoicePicker } from '../../components/Controls'
import { Dialog } from '../../components/Overlay'
import { fill } from '@shared/fill'
import { useTr } from '../../lib/use-language'

/** The departments the bots of a deleted `unit` can go to; none when it can't be deleted. */
export function destinations(chart: Organization, unit: Unit) {
  const gone = (id: string) => id === unit.id || chart.units.some((other) => other.id === id && other.parent === unit.id)
  const left = departmentChoices(chart).filter((choice) => !gone(choice.id))
  // Its own organization's departments first.
  const own = (id: string) => chart.units.some((other) => other.id === id && other.parent === unit.parent)
  return [...left.filter((choice) => own(choice.id)), ...left.filter((choice) => !own(choice.id))]
}

/** Asks where the bots of the department or organization being deleted go. */
export function DeleteUnitDialog({ chart, unit, onDelete, onClose }: { chart: Organization; unit: Unit | null; onDelete: (unit: Unit, into: string) => void; onClose: () => void }) {
  const tr = useTr()
  const [picked, setPicked] = useState<string | null>(null)
  const options = unit ? destinations(chart, unit) : []
  const into = options.find((option) => option.id === picked) ?? options[0]
  return (
    <Dialog open={unit !== null} title={fill(tr('Delete {name}?'), { name: unit?.name ?? '' })}
      message={tr(unit?.kind === 'organization'
        ? 'Its departments, links and shared connectors, skills and folders go with it. Its bots stay and move to:'
        : 'Its links and shared connectors, skills and folders go with it. Its bots stay and move to:')}
      actions={unit && into ? [{ title: 'Delete', destructive: true, action: () => onDelete(unit, into.id) }] : []} onClose={onClose}>
      {into ? <ChoicePicker selection={into.id} options={options} onChange={setPicked} /> : null}
    </Dialog>
  )
}
