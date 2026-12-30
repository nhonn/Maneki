// A pairing link opened before signing in: the sign-in leaves this page, so the link waits in this tab until it is read,
// for as long as its one-time code could last.

const KEY = 'pendingPairing'
const LASTS_MS = 600_000

/** Takes a link out of the address: the code stays in no history or bookmark. */
export function keepPairing() {
  const link = new URLSearchParams(location.hash.slice(1)).get('pair')
  if (!link) return
  history.replaceState(null, '', location.pathname)
  sessionStorage.setItem(KEY, JSON.stringify({ link, at: Date.now() }))
}

export function pendingPairing(): string | null {
  const saved = JSON.parse(sessionStorage.getItem(KEY) ?? 'null') as { link: string; at: number } | null
  return saved && Date.now() - saved.at < LASTS_MS ? saved.link : null
}

export function takePairing(): string | null {
  const link = pendingPairing()
  sessionStorage.removeItem(KEY)
  return link
}
