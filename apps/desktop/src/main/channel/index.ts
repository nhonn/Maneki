import { BrowserWindow, ipcMain, type WebContents } from 'electron'
import { unb64url } from '../../shared/bytes'
import { signatureHeader } from '../../shared/channel/cloud-call'
import { RelayChannel, subscription, unreachable, type ChannelError, type Socket } from '../../shared/channel/relay-channel'
import type { AccountService } from '../account'
import type { AnalyticsEvent } from '../../shared/analytics'
import { isAttended, onAttention, onWake } from '../attention'
import { appVersionHeader, identity } from '../cloud'
import { streamStamp } from '../stream-stamp'

// The renderer's way to account computers over the relay: the same calls and streams as the loopback proxy
// (`host-proxy.ts`), carried by one `RelayChannel` per computer, and each presence the relay tells one.

const channels = new Map<string, RelayChannel>()
const streams = new Map<string, () => void>()
/** Set by `registerChannels`. */
let track: (event: AnalyticsEvent) => void = () => {}

function closeAll() {
  for (const stop of streams.values()) stop()
  streams.clear()
  for (const channel of channels.values()) channel.close()
  channels.clear()
}

async function channelFor(account: AccountService, computerId: string, signKey: string): Promise<RelayChannel> {
  const base = account.state.cloudURL
  const user = account.state.user
  if (!base || !user) throw { status: 0, message: 'Sign in again to reach your account.' } satisfies ChannelError
  const key = `${user.userId}/${computerId}`
  const existing = channels.get(key)
  if (existing?.signKey === signKey) return existing
  existing?.close()
  const id = await identity(user.userId)
  const channel = new RelayChannel({
    computerId,
    signKey,
    device: { pub: unb64url(id.publicKey), sign: id.sign },
    dial: async () => {
      const url = new URL(`v1/relay/device/${computerId}?v=1`, `${base}/`)
      const headers = { 'Maneki-Sig': await signatureHeader(id, 'GET', url), 'Maneki-App': appVersionHeader() }
      url.protocol = url.protocol === 'http:' ? 'ws:' : 'wss:'
      // Node's WebSocket (undici) takes request headers in its init object.
      const socket = new WebSocket(url, { headers } as unknown as string[])
      socket.addEventListener('close', (e) => e.code !== 1000 && console.warn(`relay channel to ${computerId} closed (${e.code} ${e.reason})`))
      return socket as unknown as Socket
    },
    onRefused: () => channels.get(key) === channel && channels.delete(key),
    onPresence: (presence) => {
      for (const w of BrowserWindow.getAllWindows()) w.webContents.send('channel:presence', { computerId, presence })
    },
    onDropped: (cause) => track({ event: 'relay_socket_dropped', cause }),
  })
  channel.setAttended(isAttended())
  channels.set(key, channel)
  return channel
}

function openStream(account: AccountService, sender: WebContents, id: string, computerId: string, signKey: string, path: string) {
  const send = (channel: string, payload: unknown) => {
    if (!sender.isDestroyed()) sender.send(channel, id, payload, ...streamStamp())
  }
  const end = (error: ChannelError | null) => {
    if (!streams.delete(id)) return
    send('host:stream:end', error)
  }
  const sub = subscription(path)
  if (!sub) return send('host:stream:end', { status: 404, message: 'Not found' })
  let stop: (() => void) | null = null
  streams.set(id, () => stop?.())
  channelFor(account, computerId, signKey).then((channel) => {
    if (!streams.has(id)) return
    stop = channel.subscribe(sub.sub, sub.body, (event) => send('host:stream:data', JSON.stringify(event)), end)
  }, (error: ChannelError) => end(error))
}

export function registerChannels(account: AccountService, report: (event: AnalyticsEvent) => void) {
  track = report
  ipcMain.handle('channel:call', async (_e, computerId: string, signKey: string, method: string, body: unknown, timeoutMs: number) => {
    try {
      const channel = await channelFor(account, computerId, signKey)
      return { ok: true, value: await channel.call(method, body, timeoutMs) }
    } catch (error) {
      const e = error as Partial<ChannelError>
      return { ok: false, error: typeof e?.status === 'number' ? e : unreachable() }
    }
  })
  ipcMain.on('channel:stream:open', (e, id: string, computerId: string, signKey: string, path: string) => openStream(account, e.sender, id, computerId, signKey, path))
  ipcMain.on('channel:stream:close', (_e, id: string) => {
    const stop = streams.get(id)
    streams.delete(id)
    stop?.()
  })
  onAttention((on) => {
    for (const channel of channels.values()) channel.setAttended(on)
  })
  onWake(() => {
    for (const channel of channels.values()) channel.wake()
  })
  // Another account (or none): this one's channels go.
  let user = account.state.user?.userId ?? null
  account.on('change', () => {
    const now = account.state.user?.userId ?? null
    if (now === user) return
    user = now
    closeAll()
  })
}
