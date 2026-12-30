import { createEffect, For, Show } from 'solid-js'
import { drawCharacter, moodOf, type Mood } from '@desktop/lib/character'
import { avatarColor, isDark, reduceMotion } from '@desktop/lib/theme'
import { isGroup, type Bot } from '@shared/models'
import '@desktop/components/avatar.css'

/** A bot's character, drawn by the desktop app's own code; it moves only while its bot works or needs someone. */
export function Character(props: { shape: string; color: string; size: number; mood?: Mood }) {
  let canvas!: HTMLCanvasElement
  createEffect(
    () => ({ shape: props.shape, fill: avatarColor(props.color), size: props.size, mood: props.mood ?? 'idle' }),
    ({ shape, fill, size, mood }) => {
      const ratio = devicePixelRatio || 1
      canvas.width = canvas.height = Math.round(size * ratio)
      const ctx = canvas.getContext('2d')!
      const still = mood === 'idle' || mood === 'failed' || reduceMotion()
      let frame = 0
      let drawn = -Infinity
      const draw = (time: number) => {
        // 30 fps is enough for its slow light.
        if (time - drawn >= 33) {
          drawn = time
          ctx.setTransform(ratio, 0, 0, ratio, 0, 0)
          ctx.clearRect(0, 0, size, size)
          drawCharacter(ctx, { shape, fill, size, mood, dark: isDark(), t: still ? 0 : (time / 1000) % 3600, still })
        }
        if (!still) frame = requestAnimationFrame(draw)
      }
      draw(performance.now())
      const scheme = matchMedia('(prefers-color-scheme: dark)')
      const redraw = () => {
        if (!still) return
        drawn = -Infinity
        draw(performance.now())
      }
      scheme.addEventListener('change', redraw)
      return () => {
        scheme.removeEventListener('change', redraw)
        cancelAnimationFrame(frame)
      }
    },
  )
  return <canvas ref={(el) => (canvas = el)} aria-hidden="true" style={{ width: `${props.size}px`, height: `${props.size}px`, display: 'block', flex: 'none' }} />
}

function Face(props: { bot: Bot; size: number; still?: boolean }) {
  return <Character shape={props.bot.avatarShape} color={props.bot.avatarColor} size={props.size} mood={moodOf(props.bot, !props.still)} />
}

/** A bot, or the first two of a group's members. */
export function Avatar(props: { bot: Bot; members?: Bot[]; size: number; still?: boolean }) {
  const faces = () => (props.members ?? []).slice(0, 2)
  return (
    <Show when={isGroup(props.bot) && faces().length > 1} fallback={<Face bot={props.bot} size={props.size} still={props.still} />}>
      <div aria-hidden="true" class="avatar-frame" style={{ width: `${props.size}px`, height: `${props.size}px` }}>
        <For each={faces()} keyed={(bot) => bot.id}>
          {(bot, index) => (
            <div class="avatar-slot" style={index() ? { top: 0, right: 0 } : { bottom: 0, left: 0 }}>
              <Face bot={bot()} size={props.size * 0.66} still={props.still} />
            </div>
          )}
        </For>
      </div>
    </Show>
  )
}
