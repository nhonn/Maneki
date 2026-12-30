import { fill } from '../../shared/fill.ts'
import { trNow } from './tr-now.ts'

/** A byte count the way Apple's `ByteCountFormatter(.file)` writes it: decimal units, no needless zeros. */
export function byteCount(bytes: number) {
  if (bytes <= 0) return trNow('Zero KB')
  if (bytes < 1000) return bytes === 1 ? trNow('1 byte') : fill(trNow('{count} bytes'), { count: String(bytes) })
  const units = ['KB', 'MB', 'GB']
  const decimals = [0, 1, 2]
  let value = bytes / 1000
  let unit = 0
  while (unit < units.length - 1 && Number(value.toFixed(decimals[unit])) >= 1000) {
    value /= 1000
    unit++
  }
  return `${parseFloat(value.toFixed(decimals[unit]))} ${units[unit]}`
}
