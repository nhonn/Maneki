import { departmentChoices } from '@shared/organization'
import { ChoicePicker, ValueRow } from '../../components/Controls'
import { useStore } from '../../store/context'

/** Which department a bot is in: it works for its lead and has what the department shares. Left out where the computer
 * has only one. */
export function DepartmentRow({ department, onChange }: { department: string | undefined; onChange: (department: string) => void }) {
  const chart = useStore().organization
  const options = chart ? departmentChoices(chart) : []
  if (options.length < 2) return null
  return (
    <ValueRow label="Department">
      <ChoicePicker selection={department ?? options[0]!.id} options={options} onChange={onChange} />
    </ValueRow>
  )
}
