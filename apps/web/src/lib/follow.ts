import { createSignal, onCleanup, type Accessor } from 'solid-js'
import type { Pref } from '@desktop/lib/prefs'

// Solid views follow the stores shared with the desktop app, which change in place and tell their listeners.

interface Followed {
  subscribe(listener: () => void): () => void
}

/** `model`, read again by whatever tracks it each time the model says it changed. */
export function follow<T extends Followed>(model: T): Accessor<T> {
  const [version, setVersion] = createSignal(0, { ownedWrite: true })
  onCleanup(model.subscribe(() => setVersion((v) => v + 1)))
  return () => (version(), model)
}

/** A stored preference as an accessor. */
export function followPref<T>(pref: Pick<Pref<T>, 'get' | 'subscribe'>): Accessor<T> {
  const [value, setValue] = createSignal<{ now: T }>({ now: pref.get() }, { ownedWrite: true })
  onCleanup(pref.subscribe(() => setValue({ now: pref.get() })))
  return () => value().now
}
