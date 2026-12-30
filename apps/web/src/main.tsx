import './platform/bridge'
import '@desktop/styles/theme.css'
import { render } from '@solidjs/web'
import { account } from '@desktop/store/account'
import { analytics } from '@desktop/store/analytics'
import { startAccount } from './platform/account'
import { reportChannels } from './platform/channels'
import { keepPairing } from './platform/pending-pairing'
import { model } from './store/web-model'
import { App } from './views/App'
// Last: it adjusts the desktop app's styles the views bring in.
import './components/ui.css'

keepPairing()
reportChannels((event) => analytics.track(event))
await account.start()
model.start()
render(() => <App />, document.getElementById('root')!)
void startAccount()
