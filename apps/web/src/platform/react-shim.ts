// The stores and rules shared with the desktop app (`@desktop`) import React for the hooks some of their files also
// export. This app draws with Solid and calls none of them: `lib/follow.ts` follows the same stores.

export type CSSProperties = Record<string, string | number | undefined>

function unused(..._: unknown[]): never {
  throw new Error('A React hook was called in the web app: follow the store with lib/follow.ts instead.')
}

export const useCallback = unused as <T>(callback: T, deps: unknown[]) => T
export const useEffect = unused as (effect: () => unknown, deps?: unknown[]) => void
export const useRef = unused as <T>(value: T) => { current: T }
export const useState = unused as <T>(value: T | (() => T)) => [T, (value: T) => void]
export const useSyncExternalStore = unused as <T>(subscribe: (listener: () => void) => () => void, get: () => T) => T
