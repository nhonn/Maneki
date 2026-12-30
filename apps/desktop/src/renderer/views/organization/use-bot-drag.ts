import { useRef, useState } from 'react'
import { pointerDrag, type Point } from '../../lib/pointer-drag'
import type { ChartBot } from './chart-bots'

export interface BotDrag {
  bot: ChartBot
  /** The department under the pointer, where letting go puts the bot. */
  over: string | null
  at: Point
  grab: Point
  width: number
}

/** Dragging a bot's card onto a department (`data-department`): `drop` gets the bot and where it was let go. */
export function useBotDrag(drop: (bot: ChartBot, department: string) => void) {
  const [drag, setDrag] = useState<BotDrag | null>(null)
  const held = useRef<BotDrag | null>(null)
  const ghost = useRef<HTMLDivElement>(null)
  const update = (next: BotDrag | null) => {
    held.current = next
    setDrag(next)
  }
  const handlers = (bot: ChartBot, card: () => HTMLElement | null) => pointerDrag({
    start(at) {
      const box = card()?.getBoundingClientRect()
      if (box) update({ bot, over: null, at, grab: { x: at.x - box.left, y: at.y - box.top }, width: box.width })
    },
    over(at, under) {
      const now = held.current
      if (!now) return
      if (ghost.current) ghost.current.style.translate = `${at.x - now.grab.x}px ${at.y - now.grab.y}px`
      const over = under?.closest<HTMLElement>('[data-department]')?.dataset.department ?? null
      if (over !== now.over) update({ ...now, at, over })
    },
    drop() {
      const now = held.current
      update(null)
      if (now?.over && now.over !== now.bot.department) drop(now.bot, now.over)
    },
    cancel() {
      update(null)
    },
  })
  return { drag, ghost, handlers }
}
