import { analytics } from '@desktop/store/analytics'
import { ChannelTransport, HostError } from '@desktop/client/host-client'
import { Observable } from '@desktop/lib/observable'
import { pref, type Pref } from '@desktop/lib/prefs'
import { trNow } from '@desktop/lib/tr-now'
import { account } from '@desktop/store/account'
import { BotStore } from '@desktop/store/bot-store'
import { appFloor, request, type CloudComputer } from '@desktop/store/cloud'
import { trackBody } from '@shared/analytics'
import { requestAccess } from '@shared/channel/access-request'
import { cloudRequest, leaveAccount } from '../platform/cloud'
import { deviceKey } from '../platform/device-key'
import { takePairing } from '../platform/pending-pairing'
import { checkCode, pair, PairingError, readPairing, type PairingLink } from '../platform/pairing'

// The account's computers in this browser: which ones let it in, one `BotStore` (the desktop app's own) for each that
// does, and what is open. An account never opens a computer by itself: each one approves this browser (spec §4.2).

/** Asking a computer for access: `code` once both sides can compare it. */
export interface Asking {
  code: string | null
}

export type Pairing =
  | { kind: 'reading' }
  | { kind: 'confirm'; link: PairingLink }
  | { kind: 'waiting'; link: PairingLink; code: string }

/** What is open beside the roster. */
export type Selection = { computerId: string; botId: string; taskId?: string } | null

const LIST_MS = 60_000
/** Kept at sign-out: nothing of an account. */
const DEVICE_PREFS = ['appLanguage', 'appearance']

export class WebModel extends Observable {
  computers: CloudComputer[] = []
  loaded = false
  error: string | null = null
  selection: Selection = null
  pairing: Pairing | null = null
  readonly stores = new Map<string, BotStore>()
  readonly asking = new Map<string, Asking>()
  private userId: string | null = null
  private paired: Pref<string[]> | null = null
  private registered = false
  private listing = false

  start() {
    account.subscribe(() => this.noteAccount())
    appFloor.subscribe(() => this.changed())
    window.codync.app.onAttended((on) => on && void this.refresh())
    setInterval(() => void this.isWatched().then((on) => (on ? this.refresh() : undefined)), LIST_MS)
    this.noteAccount()
  }

  private isWatched = () => window.codync.app.attended()

  computer = (id: string) => this.computers.find((c) => c.computerId === id)

  /** Every computer that let this browser in, in the account's order. */
  get openStores(): BotStore[] {
    return this.computers.flatMap((c) => this.stores.get(c.computerId) ?? [])
  }

  setError(message: string | null) {
    this.error = message
    this.changed()
  }

  private fail(error: unknown) {
    this.setError(error instanceof Error ? error.message : String(error))
  }

  // MARK: account

  private noteAccount() {
    const now = account.user?.userId ?? null
    if (!account.isReady || now === this.userId) return this.changed()
    if (this.userId) analytics.track({ event: 'signed_out' })
    this.closeStores()
    this.userId = now
    this.paired = now ? pref<string[]>(`pairedComputers.${now}`, []) : null
    this.computers = []
    this.loaded = this.registered = false
    this.selection = this.pairing = null
    this.asking.clear()
    this.changed()
    if (!now) return
    const link = takePairing()
    if (link) void this.readPairing(link)
    void this.refresh()
  }

  private closeStores() {
    analytics.connect(null)
    for (const store of this.stores.values()) store.retire()
    this.stores.clear()
  }

  /** This browser leaves the account: its access ends, and what it kept of the computers' chats goes. */
  async signOut() {
    const user = this.userId
    this.closeStores()
    // The cloud may be out of reach: signing out still goes on, and the device can be removed from another one.
    if (user) await leaveAccount(user).catch((error: unknown) => console.warn('sign-out: could not remove this browser', error))
    for (const key of Object.keys(localStorage)) {
      if (!DEVICE_PREFS.includes(key) && !key.startsWith('__clerk')) localStorage.removeItem(key)
    }
    for (const name of ['maneki-icons-v1', 'maneki-draft-files']) indexedDB.deleteDatabase(name)
    await account.signOut()
    // An open page still holds those stores, and they are only removed once it lets go.
    location.reload()
  }

  private async register() {
    if (this.registered) return
    await request('POST', 'v1/devices', { name: browserName(), platform: 'web' }, true)
    this.registered = true
  }

  // MARK: computers

  async refresh() {
    const user = this.userId
    if (!user || this.listing) return
    this.listing = true
    try {
      await this.register()
      const { computers } = await request<{ computers: CloudComputer[] }>('GET', 'v1/computers', undefined, true)
      if (user !== this.userId) return
      this.computers = computers
      this.loaded = true
      this.syncStores()
      this.changed()
    } catch (error) {
      if (user === this.userId) this.fail(error)
    } finally {
      this.listing = false
    }
  }

  private letsIn(c: CloudComputer) {
    return c.access === 'granted' || !!this.paired?.get().includes(c.computerId)
  }

  private syncStores() {
    const open = new Set(this.computers.filter((c) => this.letsIn(c)).map((c) => c.computerId))
    for (const [id, store] of this.stores) {
      if (open.has(id)) continue
      store.retire()
      this.stores.delete(id)
      if (this.selection?.computerId === id) this.selection = null
    }
    for (const c of this.computers) if (open.has(c.computerId) && !this.stores.has(c.computerId)) this.open(c)
    this.connectAnalytics()
  }

  private open(c: CloudComputer) {
    const computer = { id: c.computerId, name: c.name, signKey: c.signKey, boxKey: c.boxKey, urls: [], device: c.device }
    const store = new BotStore(computer, false, () => new ChannelTransport(c.computerId, c.signKey), __VERSION__, this.userId!)
    if (c.cloud) store.setCloudHosting(c.cloud)
    store.onRosterChanged = () => this.changed()
    store.subscribe(() => this.changed())
    this.stores.set(c.computerId, store)
    store.start()
  }

  /** What happens here is counted through a computer that answers (its owner decides whether anything is sent). */
  private connectAnalytics() {
    const id = this.stores.keys().next().value
    const c = id ? this.computer(id) : undefined
    if (!c) return analytics.connect(null)
    const transport = new ChannelTransport(c.computerId, c.signKey)
    analytics.connect(async (event) => {
      try {
        await transport.call('track', trackBody(event, 'web'), 10_000)
      } catch (error) {
        // Unreachable: kept for the next try. Refused (a host without this event): dropped.
        if (error instanceof HostError && error.isTransient) throw error
        console.warn(`track ${event.event} failed`, error)
      }
    })
  }

  /** Asks a computer of the account to let this browser in; someone there compares the code. */
  async askAccess(c: CloudComputer) {
    const user = this.userId
    if (!user || this.asking.has(c.computerId)) return
    this.asking.set(c.computerId, { code: null })
    this.setError(null)
    let outcome: 'approved' | 'denied' | 'expired' | 'failed' = 'failed'
    try {
      const { publicKey } = await deviceKey(user)
      const res = await requestAccess({
        computerId: c.computerId,
        deviceKey: publicKey,
        request: cloudRequest,
        compare: {
          signKey: c.signKey,
          onCode: (code) => {
            // A new object: views hold on to the one they were given.
            this.asking.set(c.computerId, { code })
            this.changed()
          },
        },
      })
      if (user !== this.userId) return
      if (!res.ok) this.setError(res.error.message ?? trNow("Couldn't ask that computer."))
      else if (res.value.status === 'approved') outcome = 'approved'
      else {
        outcome = res.value.status === 'expired' ? 'expired' : 'denied'
        this.setError(outcome === 'expired' ? trNow('The request expired. Ask again.') : trNow('That computer turned this browser away.'))
      }
    } catch (error) {
      this.fail(error)
    } finally {
      this.asking.delete(c.computerId)
      this.changed()
    }
    analytics.track({ event: 'web_access_answered', outcome })
    await this.refresh()
  }

  // MARK: pairing

  /** Reads a link or short code; nothing is sent to its computer until the user confirms it. */
  async readPairing(text: string) {
    this.error = null
    this.pairing = { kind: 'reading' }
    this.changed()
    try {
      this.pairing = { kind: 'confirm', link: await readPairing(text) }
      this.changed()
    } catch (error) {
      this.pairing = null
      this.fail(error)
    }
  }

  cancelPairing() {
    this.pairing = null
    this.changed()
  }

  async confirmPairing() {
    const user = this.userId
    if (!user || this.pairing?.kind !== 'confirm') return
    const { link } = this.pairing
    let outcome: 'paired' | 'refused' | 'failed' = 'failed'
    try {
      const waiting: Pairing = { kind: 'waiting', link, code: await checkCode(user, link) }
      this.pairing = waiting
      this.changed()
      await this.register()
      await pair(user, link, browserName())
      outcome = 'paired'
      if (user !== this.userId) return
      if (this.paired && !this.paired.get().includes(link.computerId)) this.paired.set([...this.paired.get(), link.computerId])
    } catch (error) {
      if (error instanceof PairingError && error.refused) outcome = 'refused'
      this.fail(error)
    }
    this.cancelPairing()
    analytics.track({ event: 'web_pairing_ended', outcome })
    await this.refresh()
  }

  // MARK: what's open

  select(selection: Selection) {
    this.selection = selection
    for (const store of this.stores.values()) store.setSelection(store.computer.id === selection?.computerId ? selection.botId : null)
    if (selection && !selection.taskId) this.stores.get(selection.computerId)?.markRead(selection.botId)
    this.changed()
  }

  /** What to say in the error line, a computer's own included. */
  get shownError(): string | null {
    return this.error ?? this.openStores.find((s) => s.lastError)?.lastError ?? null
  }

  clearErrors() {
    this.error = null
    for (const store of this.stores.values()) store.setError(null)
    this.changed()
  }
}

/** This browser as a computer's device list names it. */
function browserName(): string {
  const agent = navigator.userAgent
  const browser = /Edg\//.test(agent) ? 'Edge' : /Firefox\//.test(agent) ? 'Firefox' : /Chrome\//.test(agent) ? 'Chrome' : /Safari\//.test(agent) ? 'Safari' : 'Browser'
  const system = { darwin: /iPhone|iPad/.test(agent) ? 'iOS' : 'Mac', win32: 'Windows', linux: /Android/.test(agent) ? 'Android' : 'Linux' }[window.codync.platform]
  return `${browser} on ${system}`
}

export const model = new WebModel()
