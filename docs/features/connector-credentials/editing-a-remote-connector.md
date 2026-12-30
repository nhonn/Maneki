---
description: Read before you change what happens when a custom remote connector's address or headers are edited.
---

# Editing a custom remote connector

`updateConnector` also accepts `name`, `description`, `url` and `headers` for a
custom URL connector. Omitted fields stay unchanged. At the same URL, headers
merge case-insensitively and `null` removes a header; OAuth sign-in is retained.
OAuth manages the Authorization header while a sign-in configuration exists.

Changing the URL requires an explicit `headers` object, which replaces all old
headers (`{}` clears them). The host clears OAuth registration and tokens,
invalidates pending sign-ins and refreshes, and checks the new endpoint's sign-in
requirements using only the newly supplied headers. Even changing away and back
requires fresh sign-in. When the endpoint revision changes, an existing proxy on
streamable HTTP sends its next request to the edited endpoint without the old HTTP
session (a new server that needs a session refuses it, and the proxy answers that the
tools reconnect from the next turn rather than trying the older transport), and one on
the older SSE transport refuses further requests, so an old SSE posting URL or HTTP
session never receives the replacement credentials. A fresh tool process uses the
edited endpoint: every bot with the connector on starts its agent again for its next
turn, and one that can't reopen its session is told the conversation so far. HTTPS is
required except for parsed loopback HTTP hosts; URLs with user information or fragments
and invalid headers are refused.

Discovery never overwrites a concurrent edit or credential refresh: the caller
must reread and retry. Verification checks the saved definition before and after
the handshake; another edit cannot supply its readiness result. Token refreshes
may advance the same grant, but sign-out or a new registration invalidates the check.
URL or header changes advance the revision, including when values are later restored. Remote URL or header changes are saved before
verification so OAuth can use the new endpoint. A failed check leaves them saved.
Existing proxies are already invalidated, so bots using the connector refresh their
tools whenever the revision moved, even when the check failed; their new proxies
reach the saved endpoint once sign-in or corrections let it answer. Local runtime edits instead check before saving.
Changing only a name or description performs no check and returns `verify: null`.
Explicit `url` or `headers` requests verification even when unchanged. After
sign-in, repeat `updateConnector` with the current URL to verify and refresh bots
without resending credential values. Registry
connectors are still managed through reinstall, pending the registry-input work.
