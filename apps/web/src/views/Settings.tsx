import { createSignal, For, Show } from 'solid-js'
import { prefs } from '@desktop/lib/prefs'
import { account } from '@desktop/store/account'
import { appLanguages, languageTitle, savedLanguage, systemLanguage, type AppLanguage } from '@shared/l10n'
import { Confirm } from '../components/Confirm'
import { Button, Field, HStack, Icon, Sheet, Switch, Text, VStack } from '../components/ui'
import { follow, followPref } from '../lib/follow'
import { tr } from '../lib/words'
import { model } from '../store/web-model'

const SIZES = [12, 14, 16, 18, 20]

/** This browser's own settings, and its account. A computer's are changed in the Codync apps. */
export function SettingsSheet(props: { close: () => void }) {
  const user = follow(account)
  const size = followPref(prefs.textSize)
  const runs = followPref(prefs.routineRuns)
  const [leaving, setLeaving] = createSignal(false)
  return (
    <Sheet title={tr('Settings')} onClose={() => props.close()}>
      <div class="web-form">
        <HStack gap={10} class="web-computer">
          <Icon name="person.crop.circle" size={20} color="var(--secondary)" />
          <VStack grow><Text tone="text" truncate>{user().user?.email ?? tr('Signed in')}</Text></VStack>
          <Button onClick={() => setLeaving(true)}>{tr('Sign out')}</Button>
        </HStack>
        <Field label={tr('Language')}>
          <select class="web-input" onChange={(e) => {
            prefs.appLanguage.set(e.currentTarget.value as AppLanguage)
            // Every word on the page is read once: a reload shows them all in the new language.
            location.reload()
          }}>
            <For each={appLanguages}>{(id) => <option value={id} selected={id === prefs.appLanguage.get()}>{languageTitle(id, savedLanguage(), systemLanguage())}</option>}</For>
          </select>
        </Field>
        <Field label={tr('Text size')}>
          <select class="web-input" onChange={(e) => prefs.textSize.set(Number(e.currentTarget.value))}>
            <For each={[...new Set([...SIZES, size()])].sort((a, b) => a - b)}>{(px) => <option value={px} selected={px === size()}>{px}</option>}</For>
          </select>
        </Field>
        <Switch label={tr('Show routine runs')} on={runs()} onChange={(on) => prefs.routineRuns.set(on)} />
        <Text size="caption" tone="tertiary">{`Codync ${__VERSION__}`}</Text>
      </div>
      <Show when={leaving()}>
        <Confirm title={tr('Sign out?')} action={tr('Sign out')} close={() => setLeaving(false)} run={() => void model.signOut()}>
          {tr('This browser loses its access, and what it kept of your chats is removed from it. Your bots keep running.')}
        </Confirm>
      </Show>
    </Sheet>
  )
}
