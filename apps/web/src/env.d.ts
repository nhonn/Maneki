import type { CodyncBridge } from '@shared/ipc'

declare global {
  const __VERSION__: string
  const __ACCOUNT__: { environment: 'dev' | 'main'; clerkPublishableKey: string; cloudURL: string }
  interface Window {
    codync: CodyncBridge
  }
}
