import type { CodyncBridge, PickedFile, UpdateState } from '@shared/ipc'
import { isWebLink } from '@shared/links'
import { accountState, deleteAccount, onAccount, sessionToken, signIn, signOut } from './account'
import { isAttended, onAttention } from './attention'
import { channel } from './channels'
import { cloudRequest } from './cloud'
import { pairScheme } from './config'

// `window.codync` in a browser, for the stores shared with the desktop app: the account, the relay's channels, the
// clipboard and file picker are real. What only an installed app has (this computer's host, SSH, the tray, updates,
// system notifications) answers as unavailable: the companion app has those. Imported before any store.

const none = () => () => {}
const nothing = async () => {}
const UNAVAILABLE = 'Only the Codync app on that computer can do this.'
const unavailable = () => Promise.reject(new Error(UNAVAILABLE))
const updates: UpdateState = {
  supported: false, checking: false, availableVersion: null, downloadPercent: null, staged: false, installing: false,
  autoCheck: false, autoDownload: false, lastCheck: null, error: null,
}

export const readFiles = (files: Iterable<File>): Promise<PickedFile[]> =>
  Promise.all([...files].map(async (file) => ({ name: file.name, data: new Uint8Array(await file.arrayBuffer()) })))

function pickFiles(): Promise<PickedFile[]> {
  const input = document.createElement('input')
  input.type = 'file'
  input.multiple = true
  return new Promise((resolve, reject) => {
    input.addEventListener('change', () => readFiles(input.files ?? []).then(resolve, reject))
    input.addEventListener('cancel', () => resolve([]))
    input.click()
  })
}

const platform = /Mac|iPhone|iPad/.test(navigator.userAgent) ? 'darwin' : /Windows/.test(navigator.userAgent) ? 'win32' : 'linux'

const bridge: CodyncBridge = {
  platform,
  appName: 'Codync',
  appScheme: pairScheme,
  hostPort: 0,
  appVersion: __VERSION__,
  computerName: 'Browser',
  openedAtLogin: false,
  debugOpen: null,
  host: {
    snapshot: async () => ({ state: { kind: 'notInstalled' }, local: null, dev: false, logPath: '' }),
    onChange: none,
    install() {},
    restart() {},
    call: unavailable,
    stream: (_url, _token, _onData, onEnd) => {
      onEnd({ status: 503, message: UNAVAILABLE })
      return () => {}
    },
  },
  channel,
  account: { state: async () => accountState(), onChange: onAccount, signIn, signOut, deleteAccount, token: sessionToken },
  speech: {
    available: false,
    languages: async () => ({ ids: [], picked: null }),
    start() {},
    stop() {},
    cancelDownload() {},
    onEvent: none,
    shortcut: async () => 'off',
    setShortcut: async () => 'off',
    setCalling() {},
  },
  ssh: {
    state: async () => ({ profiles: [], status: {}, attachments: [], needsLinger: [] }),
    onChange: none,
    save: unavailable,
    remove() {},
    connect() {},
    disconnect() {},
    trustHostKey() {},
    install() {},
    chooseKey: async () => null,
    configHosts: async () => ({ access: 'denied', hosts: [] }),
    setConfigAccess: async () => ({ access: 'denied', hosts: [] }),
  },
  notifications: { supported: false, level: async () => 'off', setLevel: async () => 'off', blocked: async () => false, openSettings: nothing, show() {} },
  island: {
    supported: false,
    enabled: async () => false,
    setEnabled: async () => false,
    setSummary() {},
    state: unavailable,
    onSummary: none,
    onScreen: none,
    onHover: none,
    setShape() {},
    setFocusable() {},
    setKeys() {},
    onKey: none,
    onVoiceKey: none,
    respond() {},
    send() {},
    openBot() {},
    newBot() {},
    openApp() {},
    track() {},
  },
  cloud: {
    request: (method, path, body, signed) => cloudRequest(method, path, body, signed),
    // Asked with its code (`WebModel.askAccess`), which this method can't show.
    requestAccess: unavailable,
  },
  updates: { state: async () => updates, onChange: none, check() {}, install() {}, setAutoCheck() {}, setAutoDownload() {} },
  artifacts: { show: unavailable, openInBrowser: unavailable },
  previews: { show: unavailable, hide: nothing },
  files: { begin: async () => null, write: nothing, finish: nothing, cancel: nothing },
  textMenu: { onOpen: none, edit() {}, learn: async () => false },
  app: {
    attended: async () => isAttended(),
    onAttended: onAttention,
    reportError() {},
    async openExternal(url) {
      if (!isWebLink(url)) return false
      // With `noopener` the page gets no handle back, so a blocked one can't be told.
      window.open(url, '_blank', 'noopener,noreferrer')
      return true
    },
    copy: (text) => void navigator.clipboard.writeText(text).catch((error: unknown) => console.warn('copy refused', error)),
    remoteKeyboard() {},
    pickFiles,
    pickExport: async () => null,
    saveExport: async () => null,
    readClipboardFiles: async () => [],
    setTraySummary() {},
    showWindow() {},
    onCommand: none,
    resetAllData: nothing,
    setLaunchAtLogin: async () => false,
    appearance: async () => 'system',
    setAppearance: async () => 'system',
    showInDock: async () => false,
    setShowInDock: async () => false,
    launchAtLogin: async () => false,
    openSettings() {},
    authenticate: unavailable,
    screenAgentState: async () => ({ available: false, needsApproval: false, registered: false }),
    setScreenAgent: unavailable,
    syncScreenAgent: async () => ({ needsApproval: false }),
  },
}

window.codync = bridge
