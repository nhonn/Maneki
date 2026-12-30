import { memo, useEffect, useRef, type CSSProperties, type ReactNode } from 'react'
import { isGroup, type Bot } from '@shared/models'
import { outsideStatus } from '@shared/work'
import { drawCharacter, moodOf, type Mood } from '../lib/character'
import { avatarColor, useDark, usePixelRatio, useReduceMotion } from '../lib/theme'
import { Icon } from './Icon'
import './avatar.css'
import { AgentIcon } from './AgentIcon'
import { LeadAgentBadge } from './LeadAgentBadge'
import { CustomIcon } from './CustomIcon'

export function CharacterAvatar(props: CharacterProps) {
  return <CustomIcon icon={props.customIcon} size={props.size ?? 40} color={props.tint ?? avatarColor(props.color)}
    fallback={<GeneratedCharacterAvatar {...props} mood={props.customIcon ? 'idle' : props.mood} />} />
}

interface CharacterProps {
  customIcon?: import('@shared/custom-icons').CustomIcon
  shape: string
  /** An avatar palette id, or a CSS color with `tint`. */
  color: string
  tint?: string
  size?: number
  mood?: Mood
  /** Draws for a dark ground whatever the system appearance (the notch island is always black). */
  dark?: boolean
}

/**
 * Grok-Bot-style character drawn like the app icon: an even grid of dots shaded as if the
 * silhouette were a ball, with hollow eyes that glance while it works and blink now and then.
 */
const GeneratedCharacterAvatar = memo(function GeneratedCharacterAvatar({ shape, color, tint, size = 40, mood = 'idle', dark: forceDark }: CharacterProps) {
  const canvas = useRef<HTMLCanvasElement>(null)
  const dark = useDark() || forceDark === true
  const reduce = useReduceMotion()
  const ratio = usePixelRatio()
  const fill = tint ?? avatarColor(color)
  // A whole number of device pixels, so the bitmap shows 1:1 and drawCharacter's pixels are the screen's.
  const pixels = Math.max(1, Math.round(size * ratio))

  useEffect(() => {
    const el = canvas.current
    if (!el) return
    el.width = pixels
    el.height = pixels
    const scale = pixels / size
    const ctx = el.getContext('2d')!
    const still = mood === 'idle' || mood === 'failed' || reduce
    // A moving character draws at 30 fps (its light turns slowly), and only while on screen.
    let frame = 0
    let drawn = -Infinity
    let visible = true
    const draw = (time: number) => {
      frame = 0
      if (time - drawn >= 33) {
        drawn = time
        ctx.setTransform(scale, 0, 0, scale, 0, 0)
        ctx.clearRect(0, 0, size, size)
        drawCharacter(ctx, { shape, fill, size, mood, dark, t: still ? 0 : (time / 1000) % 3600, still })
      }
      if (!still && visible) frame = requestAnimationFrame(draw)
    }
    draw(performance.now())
    if (still) return
    const onScreen = new IntersectionObserver(([e]) => {
      visible = e!.isIntersecting
      if (visible && !frame) frame = requestAnimationFrame(draw)
    })
    onScreen.observe(el)
    return () => {
      onScreen.disconnect()
      cancelAnimationFrame(frame)
    }
  }, [shape, fill, size, mood, dark, reduce, pixels])

  return <canvas ref={canvas} aria-hidden style={{ width: pixels / ratio, height: pixels / ratio, display: 'block', flex: 'none' }} />
})

export function BotAvatar({ bot, size = 40, animated = true }: { bot: Bot; size?: number; animated?: boolean }) {
  return <CustomIcon icon={bot.customIcon} size={size} color={avatarColor(bot.avatarColor)} fallback={
    <CharacterAvatar shape={bot.avatarShape} color={bot.avatarColor} size={size} mood={moodOf(bot, animated && !bot.customIcon)} />
  } />
}

/**
 * A group's faces, clustered like iMessage: two tucked diagonally, three in a triangle, four in a 2×2 grid; past four
 * the last cell counts the rest. `cell` draws one face at a side length.
 */
function AvatarCluster<T>({ items, size, keyOf, cell }: { items: T[]; size: number; keyOf: (item: T, index: number) => string; cell: (item: T, side: number) => ReactNode }) {
  const place = (index: number, side: number, corner: CSSProperties) => (
    <div key={keyOf(items[index]!, index)} className="avatar-slot" style={corner}>
      {cell(items[index]!, side)}
    </div>
  )
  let content
  switch (items.length) {
    case 0:
      content = (
        <div className="avatar-empty">
          <Icon name="person.2" size={size * 0.4} />
        </div>
      )
      break
    case 1:
      content = cell(items[0]!, size)
      break
    case 2:
      content = [place(1, size * 0.66, { top: 0, right: 0 }), place(0, size * 0.66, { bottom: 0, left: 0 })]
      break
    case 3:
      content = [
        place(0, size * 0.55, { top: 0, left: (size - size * 0.55) / 2 }),
        place(1, size * 0.55, { bottom: 0, left: 0 }),
        place(2, size * 0.55, { bottom: 0, right: 0 }),
      ]
      break
    default:
      content = [
        place(0, size * 0.5, { top: 0, left: 0 }),
        place(1, size * 0.5, { top: 0, right: 0 }),
        place(2, size * 0.5, { bottom: 0, left: 0 }),
        items.length === 4 ? (
          place(3, size * 0.5, { bottom: 0, right: 0 })
        ) : (
          <div key="more" className="avatar-more" style={{ width: size * 0.5, height: size * 0.5, fontSize: size * 0.24 }}>
            +{items.length - 3}
          </div>
        ),
      ]
  }
  return <div aria-hidden className="avatar-frame" style={{ width: size, height: size }}>{content}</div>
}

/** A group chat's face: its members' characters in a cluster. */
export function GroupAvatar({ members, size = 40, animated = true }: { members: Bot[]; size?: number; animated?: boolean }) {
  return <AvatarCluster items={members} size={size} keyOf={(bot) => bot.id} cell={(bot, side) => <BotAvatar bot={bot} size={side} animated={animated} />} />
}

/** A bot's character, or a group's members (Android `BotAvatar`). */
export function BotOrGroupAvatar({ bot, members = [], size = 44, animated = true }: { bot: Bot; members?: Bot[]; size?: number; animated?: boolean }) {
  return isGroup(bot) && !bot.customIcon ? <GroupAvatar members={members} size={size} animated={animated} /> : <BotAvatar bot={bot} size={size} animated={animated} />
}

/** What a roster avatar shows as its face: the bot's character (a group's members), that with its agent's logo in the
 * corner, the agent's picture alone, or a group's members as their agents' pictures (registry ids). */
export type AvatarFace =
  | { kind: 'character' }
  | { kind: 'badge'; registry: string }
  | { kind: 'picture'; registry: string }
  | { kind: 'groupPictures'; registries: string[] }

const characterFace: AvatarFace = { kind: 'character' }

/** Avatar with the needs-you badge (the row's notification dot says what is unread), around its `face`. */
export function AvatarWithStatus({ bot, members = [], size = 44, face = characterFace }: { bot: Bot; members?: Bot[]; size?: number; face?: AvatarFace }) {
  return (
    <div className={`avatar-frame ${bot.lead ? 'lead-avatar' : ''}`} style={{ width: size, height: size }}>
      {face.kind === 'picture' ? (
        <AgentIcon registry={face.registry} size={size} />
      ) : face.kind === 'groupPictures' ? (
        <AvatarCluster items={face.registries} size={size} keyOf={(_, index) => String(index)} cell={(registry, side) => <AgentIcon registry={registry} size={side} />} />
      ) : (
        <BotOrGroupAvatar bot={bot} members={members} size={size} />
      )}
      {face.kind === 'badge' ? (
        <span className="avatar-agent" style={{ width: size * 0.4, height: size * 0.4 }}>
          <AgentIcon registry={face.registry} size={size * 0.28} />
        </span>
      ) : null}
      {bot.lead ? <LeadAgentBadge size={Math.max(12, size * 0.34)} /> : null}
      {outsideStatus(bot) === 'needsYou' ? (
        <div className="avatar-badge needs-you" style={{ width: size * 0.36, height: size * 0.36 }}>
          <Icon name="exclamationmark" size={size * 0.2} weight="black" scaled={false} />
        </div>
      ) : null}
    </div>
  )
}

/** Where a bot's face would be, for a thread without a bot: an empty dashed ring the size of an avatar. */
export function NoBotAvatar({ size = 40 }: { size?: number }) {
  // The system's empty-person mark: a conversation with no one's bot in it, only the agent.
  return (
    <span aria-hidden className="no-bot-avatar" style={{ width: size, height: size }}>
      <Icon name="app.dashed" size={size} color="var(--secondary)" scaled={false} />
    </span>
  )
}
