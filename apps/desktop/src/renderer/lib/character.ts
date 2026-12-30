import type { Bot } from '@shared/models'
import { outsideStatus } from '@shared/work'
import { dotGrid, dotRadius } from './dot-grid'
import { palette } from './theme'

// The Grok-Bot-style characters, drawn on a canvas: no component here, so every client in TypeScript draws the same one.

export type Mood = 'idle' | 'working' | 'needsYou' | 'failed'

/** The eight Grok Bot character silhouettes, in a w×h box. */
export function characterPath(kind: string, w: number, h: number) {
  const p = new Path2D()
  let stroke = 0
  switch (kind) {
    case 'pebble':
      p.ellipse(w / 2, h / 2, w / 2, h * 0.4, 0, 0, Math.PI * 2)
      break
    case 'squircle':
      p.roundRect(w * 0.04, h * 0.04, w * 0.92, h * 0.92, w * 0.3)
      break
    case 'tablet':
      p.roundRect(w * 0.14, 0, w * 0.72, h, w * 0.22)
      break
    case 'wedge':
      p.moveTo(w * 0.5, h * 0.04)
      p.quadraticCurveTo(w * 0.9, h * 0.4, w * 0.98, h * 0.86)
      p.quadraticCurveTo(w * 0.5, h * 1.04, w * 0.02, h * 0.86)
      p.quadraticCurveTo(w * 0.1, h * 0.4, w * 0.5, h * 0.04)
      break
    case 'hex':
      for (let i = 0; i < 6; i++) {
        const a = (i * Math.PI) / 3 - Math.PI / 2
        const x = w / 2 + Math.cos(a) * w * 0.49
        const y = h / 2 + Math.sin(a) * h * 0.49
        if (i === 0) p.moveTo(x, y)
        else p.lineTo(x, y)
      }
      p.closePath()
      stroke = w * 0.08
      break
    case 'cloud':
      p.ellipse(w * 0.275, h * 0.575, w * 0.275, h * 0.275, 0, 0, Math.PI * 2)
      p.moveTo(w, h * 0.575)
      p.ellipse(w * 0.725, h * 0.575, w * 0.275, h * 0.275, 0, 0, Math.PI * 2)
      p.moveTo(w * 0.82, h * 0.4)
      p.ellipse(w * 0.5, h * 0.4, w * 0.32, h * 0.32, 0, 0, Math.PI * 2)
      p.roundRect(w * 0.1, h * 0.5, w * 0.8, h * 0.35, w * 0.15)
      break
    case 'teardrop':
      p.moveTo(w * 0.5, 0)
      p.bezierCurveTo(w * 0.62, h * 0.2, w * 0.94, h * 0.38, w * 0.94, h * 0.62)
      p.arc(w * 0.5, h * 0.62, w * 0.44, 0, Math.PI, false)
      p.bezierCurveTo(w * 0.06, h * 0.38, w * 0.38, h * 0.2, w * 0.5, 0)
      break
    default: {
      // blob
      const steps = 64
      for (let i = 0; i <= steps; i++) {
        const a = (i / steps) * 2 * Math.PI
        const rr = 0.46 + 0.035 * Math.sin(a * 3 + 0.6)
        const x = w / 2 + Math.cos(a) * w * rr
        const y = h / 2 + Math.sin(a) * h * rr
        if (i === 0) p.moveTo(x, y)
        else p.lineTo(x, y)
      }
      p.closePath()
    }
  }
  return { path: p, stroke }
}

interface Dot {
  row: number
  col: number
  x: number
  y: number
}

const probe = document.createElement('canvas').getContext('2d')!
const gridCache = new Map<string, Dot[]>()

/** Square-grid dot centers that fall inside the silhouette. */
function grid(shape: string, size: number, cells: number): Dot[] {
  const key = `${shape}|${size}|${cells}`
  const hit = gridCache.get(key)
  if (hit) return hit
  const { path, stroke } = characterPath(shape, size, size)
  const step = size / cells
  const dots: Dot[] = []
  probe.lineWidth = stroke
  probe.lineJoin = 'round'
  for (let row = 0; row < cells; row++) {
    for (let col = 0; col < cells; col++) {
      const x = (col + 0.5) * step
      const y = (row + 0.5) * step
      if (probe.isPointInPath(path, x, y, 'nonzero') || (stroke > 0 && probe.isPointInStroke(path, x, y))) dots.push({ row, col, x, y })
    }
  }
  gridCache.set(key, dots)
  return dots
}

/** Draws one frame of a character at the context's origin (views and menu bar icons). */
export function drawCharacter(
  ctx: CanvasRenderingContext2D,
  { shape, fill, size, mood, dark, t, still }: { shape: string; fill: string; size: number; mood: Mood; dark: boolean; t: number; still: boolean },
) {
  // The grid fits the context's device pixels (its scale).
  const { cells, pitch, first } = dotGrid(size, ctx.getTransform().a || 1)
  const eyeColumns = cells === 7 ? [2, 4] : [3, 6]
  const eyeRowsAll = cells === 7 ? [2, 3] : [3, 4]
  const dots = grid(shape, size, cells)
  const [tr, tg, tb] = palette(dark).text
  const n = parseInt(fill.slice(1), 16)
  const [cr, cg, cb] = [(n >> 16) & 255, (n >> 8) & 255, n & 255]
  // Glance: whole-cell steps left / center / right, like a small display.
  const glance = mood === 'working' ? Math.round(Math.sin((t * 2 * Math.PI) / 3.2) * 1.4) : 0
  const blinking = !still && (t / 4.7) % 1 < 0.035
  const eyeRows = blinking ? eyeRowsAll.slice(-1) : eyeRowsAll
  const eyeCols = eyeColumns.map((c) => c + glance)
  const half = size / 2
  const yaw = mood === 'working' ? t * 1.4 : -0.7
  const lx = Math.sin(yaw) * 0.8
  const ly = 0.55
  const lz = Math.cos(yaw) * 0.5 + 0.6 // never fully behind
  const ll = Math.hypot(lx, ly, lz)
  const centerCol = Math.floor(cells / 2)
  const lowerEyeRow = eyeRowsAll[eyeRowsAll.length - 1]!
  // Open eyes whose outer corners droop, like a sad face.
  const isFailedEye = (d: Dot) => eyeColumns.some((col) => (d.col === col && eyeRowsAll.includes(d.row))
    || (d.row === lowerEyeRow && d.col === col + Math.sign(col - centerCol)))
  for (const d of dots) {
    const isEye = mood === 'failed' ? isFailedEye(d) : eyeCols.includes(d.col) && eyeRows.includes(d.row)
    if (isEye) continue
    const u = (d.x - half) / half
    const v = (half - d.y) / half
    const z = Math.sqrt(Math.max(0.2, 1 - u * u - v * v))
    const nl = Math.hypot(u, v, z)
    let shade = 0.3 + 0.7 * Math.max(0, (u * lx + v * ly + z * lz) / (nl * ll))
    if (mood === 'needsYou') {
      const ripple = 0.5 + 0.5 * Math.sin(Math.hypot(u, v) * 9 - t * 5)
      shade *= 0.6 + 0.4 * ripple
    }
    const x = first + d.col * pitch
    const y = first + d.row * pitch
    const ink = 0.4 + 0.4 * shade
    ctx.beginPath()
    ctx.arc(x, y, dotRadius(pitch, shade, x, y, size), 0, Math.PI * 2)
    ctx.fillStyle = `rgba(${tr},${tg},${tb},${ink})`
    ctx.fill()
    if (shade > 0.6) {
      ctx.fillStyle = `rgba(${cr},${cg},${cb},${(shade - 0.6) / 0.4})`
      ctx.fill()
    }
  }
}

/** A bot's face, as it stands outside its chat: its tasks at work and their cards count (iPhone `Bot.mood`). */
export function moodOf(bot: Bot, animated = true): Mood {
  if (!animated) return 'idle'
  const status = outsideStatus(bot)
  return status === 'needsYou' ? 'needsYou' : status === 'working' ? 'working' : 'idle'
}
