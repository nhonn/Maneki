import { useEffect, useState } from 'react'
import { fill } from '@shared/fill'
import { LINEAR_KEY_PAGE, linearProblem, type LinearStatus } from '@shared/linear'
import { Button, CardSection, Reveal, Spinner } from '../../components/Controls'
import { Action, TextInput } from '../../components/Primitives'
import { HStack, VStack } from '../../components/Stack'
import { Text } from '../../components/Text'
import { useModel } from '../../lib/observable'
import { useTr } from '../../lib/use-language'
import { openLink } from '../../store/analytics'
import type { BotStore } from '../../store/bot-store'
import { SwitchRow } from '../bots/parts'
import { errorText } from './parts'

/** The computer's Linear connection: the user's API key, which it keeps, and whether threads move their issues. */
export function LinearSection({ store }: { store: BotStore }) {
  const tr = useTr()
  useModel(store)
  /** null while loading, or on a host from before Linear, which shows nothing. */
  const [status, setStatus] = useState<LinearStatus | null>(null)
  const [key, setKey] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const online = store.connection.kind === 'online'

  /** Shows what `work` answers, or why it failed. */
  const run = async (work: () => Promise<LinearStatus>) => {
    setBusy(true)
    setError(null)
    try {
      setStatus(await work())
      setKey('')
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  useEffect(() => {
    if (store.hasLinear && online) void run(() => store.linearStatus())
  }, [store, store.hasLinear, online])

  if (!store.hasLinear || !status) return null
  const connect = () => {
    if (key.trim() && !busy) void run(() => store.setLinearKey(key.trim()))
  }
  const problem = error ?? linearProblem(status)
  return (
    <CardSection
      title="Linear"
      footer="Start threads from an issue, see a thread's issue beside it, and start routines when something happens in Linear."
    >
      {[
        status.connected ? (
          <HStack key="account" gap={8} className="settings-row settings-appear">
            <VStack grow="words" className="settings-stack">
              <Text tone="text" truncate>{status.workspace}</Text>
              <Text size="caption" tone="tertiary" truncate>{fill(tr('Connected as {name}'), { name: status.user ?? '' })}</Text>
            </VStack>
            <Button kind="secondary" disabled={busy || !online} onClick={() => void run(() => store.setLinearKey(''))}>Disconnect</Button>
          </HStack>
        ) : (
          <VStack key="key" gap={10} className="settings-appear">
            <HStack gap={8} className="settings-row">
              <TextInput
                type="password"
                aria-label={tr('Linear API key')}
                placeholder="lin_api_…"
                value={key}
                spellCheck={false}
                autoComplete="off"
                className="settings-key-input"
                onChange={(e) => setKey(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && connect()}
              />
              {busy ? <Spinner /> : <Button onClick={connect} disabled={!key.trim() || !online}>Connect</Button>}
            </HStack>
            <HStack gap={10} wrap className="settings-row">
              <Text size="footnote" tone="secondary" grow="words">{fill(tr('A personal API key, kept on {name}.'), { name: store.hostName })}</Text>
              <Action className="settings-link" onClick={() => openLink(LINEAR_KEY_PAGE, 'linear_key')}><Text size="footnote">{tr('Create a key in Linear')}</Text></Action>
            </HStack>
          </VStack>
        ),
        ...(status.connected ? [
          <SwitchRow
            key="sync"
            title="Move issues along with their threads"
            detail="In Progress when a thread starts on it, In Review with its pull request, Done once that is merged. Each pull request is linked in one comment."
            on={status.sync}
            disabled={busy || !online}
            onChange={(on) => void run(() => store.setLinearSync(on))}
          />,
        ] : []),
        ...(problem ? [
          <Reveal key="problem" show animateOnMount>
            <Text as="div" size="caption" tone="danger" role="alert" className="settings-row">{tr(problem)}</Text>
          </Reveal>,
        ] : []),
      ]}
    </CardSection>
  )
}
