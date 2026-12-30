import type { AnalyticsEvent } from '@shared/analytics'
import { unb64url } from '@shared/bytes'
import { RelayChannel, subscription, unreachable, type ChannelError } from '@shared/channel/relay-channel'
import type { CodyncBridge, RelayPresence } from '@shared/ipc'
import { accountState, onAccount } from './account'
import { isAttended, onAttention, onWake } from './attention'
import { openRelay } from './cloud'
import { deviceKey } from './device-key'

// One end-to-end encrypted channel per computer over the relay, as the desktop app's main process keeps them.

const channels = new Map<string, Promise<RelayChannel>>()
const presences = new Set<(p: { computerId: string; presence: RelayPresence }) => void>()
let track: (event: AnalyticsEvent) => void = () => {}

export const reportChannels = (report: (event: AnalyticsEvent) => void) => void (track = report)

function channelFor(computerId: string, signKey: string): Promise<RelayChannel> {
  const user = accountState().user
  if (!user) return Promise.reject({ status: 0, message: 'Sign in again to reach your account.' } satisfies ChannelError)
  // The key is part of the name, so another key never reuses a channel.
  const key = `${user.userId}/${computerId}/${signKey}`
  const existing = channels.get(key)
  if (existing) return existing
  const made = open(user.userId, computerId, signKey, () => channels.get(key) === made && channels.delete(key))
  channels.set(key, made)
  made.catch(() => channels.delete(key))
  return made
}

async function open(userId: string, computerId: string, signKey: string, onRefused: () => void): Promise<RelayChannel> {
  const id = await deviceKey(userId)
  const channel = new RelayChannel({
    computerId,
    signKey,
    device: { pub: unb64url(id.publicKey), sign: id.sign },
    dial: () => openRelay(userId, computerId),
    onRefused,
    onPresence: (presence) => {
      for (const listener of presences) listener({ computerId, presence })
    },
    onDropped: (cause) => track({ event: 'relay_socket_dropped', cause }),
  })
  channel.setAttended(isAttended())
  return channel
}

/** Runs `action` on each channel that opened. */
function each(action: (channel: RelayChannel) => void) {
  for (const channel of channels.values()) void channel.then(action, () => {})
}

export const channel: CodyncBridge['channel'] = {
  call: async (computerId, signKey, method, body, timeoutMs) => (await channelFor(computerId, signKey)).call(method, body, timeoutMs),
  stream(computerId, signKey, path, onData, onEnd) {
    const wanted = subscription(path)
    if (!wanted) {
      onEnd({ status: 404, message: 'Not found' })
      return () => {}
    }
    let stopped = false
    let stop = () => {}
    const end = (error: ChannelError | null) => {
      if (stopped) return
      stopped = true
      onEnd(error)
    }
    channelFor(computerId, signKey).then(
      (open) => {
        if (!stopped) stop = open.subscribe(wanted.sub, wanted.body, (event) => !stopped && onData(JSON.stringify(event)), end)
      },
      (error: Partial<ChannelError>) => end(typeof error.status === 'number' ? (error as ChannelError) : unreachable()),
    )
    return () => {
      stopped = true
      stop()
    }
  },
  onPresence(listener) {
    presences.add(listener)
    return () => void presences.delete(listener)
  },
}

onAttention((on) => each((c) => c.setAttended(on)))
onWake(() => each((c) => c.wake()))

let user = accountState().user?.userId ?? null
onAccount((state) => {
  const now = state.user?.userId ?? null
  if (now === user) return
  user = now
  each((c) => c.close())
  channels.clear()
})
