import { For, onSettled, Show } from 'solid-js'
import { account } from '@desktop/store/account'
import googleLogo from '@desktop/assets/google.svg'
import type { SignInProvider } from '@shared/analytics'
import { Character } from '../components/Avatar'
import { HStack, Icon, Spinner, Text, VStack } from '../components/ui'
import { follow } from '../lib/follow'
import { tr } from '../lib/words'
import { pendingPairing } from '../platform/pending-pairing'

const PROVIDERS: { id: SignInProvider; label: string }[] = [
  { id: 'apple', label: 'Continue with Apple' },
  { id: 'google', label: 'Continue with Google' },
  { id: 'github', label: 'Continue with GitHub' },
]

/** Signing in: the way to a computer goes through its account and the relay, so there is nothing to see without one. */
export function Welcome() {
  const user = follow(account)
  onSettled(() => {
    // Back from a provider's page with the browser's Back button: the page is as it was, still waiting.
    const back = (e: PageTransitionEvent) => e.persisted && location.reload()
    addEventListener('pageshow', back)
    return () => removeEventListener('pageshow', back)
  })
  return (
    <div class="web-page">
      <VStack gap={24} class="web-welcome">
        <HStack gap={8} justify="center">
          <Character shape="blob" color="blue" size={56} mood="idle" />
          <Character shape="squircle" color="orange" size={72} mood="idle" />
          <Character shape="cloud" color="violet" size={56} mood="idle" />
        </HStack>
        <VStack gap={8}>
          <Text size="title2" weight="bold" tone="text">{tr('Your bots, in any browser')}</Text>
          <Text tone="secondary">
            {tr(pendingPairing() ? 'Sign in to pair with your computer.' : 'Sign in with the account your computer uses. Your chats stay encrypted between this browser and your computer.')}
          </Text>
        </VStack>
        <Show when={user().isConfigured} fallback={<Text tone="danger">{tr('This build has no account service.')}</Text>}>
          <VStack gap={8}>
            <For each={PROVIDERS}>
              {(provider) => (
                <button type="button" class="styled-button secondary web-provider" disabled={user().isBusy} onClick={() => void account.signIn(provider.id)}>
                  <Show when={provider.id === 'google'} fallback={<Icon name={provider.id === 'apple' ? 'apple.logo' : 'github.logo'} size={14} />}><img src={googleLogo} alt="" width="16" height="16" /></Show>
                  {tr(provider.label)}
                </button>
              )}
            </For>
          </VStack>
        </Show>
        <Show when={user().isBusy}><Spinner /></Show>
        <Show when={user().errorMessage}>{(message) => <Text size="footnote" tone="danger" class="selectable">{message()}</Text>}</Show>
      </VStack>
    </div>
  )
}
