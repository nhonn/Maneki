// Whether someone looks at this tab: it's shown, and was used in the last 10 minutes. The relay channels stay open only
// then, since a connected device keeps a cloud computer awake (and billed).

const AWAY_MS = 600_000
const CHECK_MS = 30_000
const USED = ['pointerdown', 'pointermove', 'keydown', 'wheel', 'touchstart'] as const

const attention = new Set<(attended: boolean) => void>()
const wakes = new Set<() => void>()
let used = Date.now()
let attended = document.visibilityState === 'visible'
let checked = Date.now()

export const isAttended = () => attended

export function onAttention(listener: (attended: boolean) => void) {
  attention.add(listener)
  return () => void attention.delete(listener)
}

/** The computer slept, or its network came back: a socket from before may be half-open. */
export const onWake = (listener: () => void) => void wakes.add(listener)

function check() {
  const now = document.visibilityState === 'visible' && Date.now() - used < AWAY_MS
  if (now === attended) return
  attended = now
  for (const listener of attention) listener(now)
}

function wake() {
  for (const listener of wakes) listener()
}

function use() {
  used = Date.now()
  if (!attended) check()
}

for (const event of USED) addEventListener(event, use, { passive: true, capture: true })
document.addEventListener('visibilitychange', () => (document.visibilityState === 'visible' ? use() : check()))
addEventListener('online', wake)
setInterval(() => {
  // A hidden tab's timers run at most once a minute: a gap longer than that was a sleep.
  if (Date.now() - checked > CHECK_MS + 90_000) wake()
  checked = Date.now()
  check()
}, CHECK_MS)
