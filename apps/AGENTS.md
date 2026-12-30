# Apps

Rules for the iPhone and desktop apps and the site's pictures of them in `web/`, on top of the root [AGENTS.md](../AGENTS.md). They stand together because a UI change lands in every client at once.

## Structure

- `ios/`: iPhone app (SwiftUI); widgets in `ios/Widgets/`. Its Swift package `ios/Kit/` (iOS only): `CodyncKit` (models, client, theme, avatars, design primitives; also used by the widgets and the notification extension) + `CodyncUI` (`BotStore` + screens).
- `desktop/`: desktop app for macOS, Linux and Windows (Electron, React, TypeScript: menu bar/tray + chat window): [desktop app](../docs/architecture/desktop-app.md), styled per [desktop styles](../docs/guides/desktop-styles.md). `screen-macos` and `screen-linux`: remote screen helpers.
- `web/`: the browser app (SolidJS, Vite), meant to replace `desktop/`, which stays until every screen is ported. It reaches computers only through the end-to-end encrypted relay, as a device of its own.
- `companion/`: a small Rust app (egui, macOS and Linux) for what a browser can't do: install, start and update the host here and over SSH, and approve new browsers.
- `speech-apple/`: Apple's speech recognition, a Swift package the iPhone app and the Mac's speech helper share: [on-device speech](../docs/features/on-device-speech.md).
- Clients render host state and send intents through the host API; they keep only UI state and device-only work (mic/speech, Keychain, push decryption; desktop main process: host service, SSH, updates).

## Cross-platform UI changes

- Any UI change in any client must include the corresponding updates to the other clients in the same change: iOS (`apps/ios/`, `apps/ios/Kit/Sources/CodyncUI/`) and desktop (`apps/desktop/src/renderer/`, macOS, Linux and Windows). This applies in every direction.
- Keep shared features, actions, terminology, displayed information, and loading, empty, error, and permission states consistent. Adapt layout, controls, and input to each platform, while preserving the same user-facing behavior.
- Inspect every client's corresponding implementation before finishing a UI task. Implement applicable changes together; do not silently defer another client. For a platform-only change or an unsupported capability, document which clients are unaffected and the concrete reason in the change summary.
- Validate each affected client with its relevant build, lint and UI checks. Report any checks that could not run and why.
- The desktop app is one codebase for macOS, Linux and Windows: platform differences go through `window.codync.platform` checks or the main process, never a fork of a view.
- The website shows the apps too: update every place in `web/` that pictures the changed UI, in the same change ([web/AGENTS.md](../web/AGENTS.md)).
- When the iPhone app changes, its users' notes go under *What's New* in the pull request's description, never in a `WhatsNew.md`: only the release branch writes those ([versioning](../docs/guides/versioning.md#how)).

## UI on every client

- Buttons an icon can express are icon-only (with tooltip / accessibility label); text only where an icon would be ambiguous (approval choices). How things look (ink, fill steps, type roles, spacing, radius, the card's anatomy) follows [visual language](../docs/design/visual-language.md): a padding, margin, gap, corner, type size or color is a token, never a number of your own, and the lint names the one to use (desktop `npm run lint:css -- --fix`, phones `node tools/phone-design-values.mjs --fix` write it).
- Every tap that shows/hides something animates (`Motion`). Anything with a background fill gets no border line.
- Controls default to the shared custom components. The system menus, pickers, toggles, lists, dialogs, sheets, bars and loading indicators are out, except where the iPhone section names them: SwiftLint and ESLint reject them and name the component to use ([lint rules](../docs/guides/clean-code.md#lint-rules); a rule's `excluded` lists its exceptions).

## iPhone

- **Swift 6** strict concurrency with the latest syntax: SwiftUI lifecycle and modern APIs (`@Observable`, `@State`, `@Environment`), structured concurrency (`async/await`, `TaskGroup`) over Combine, `sending` / `nonisolated` / `@MainActor` per Swift 6 rules; no unchecked sendability. Four-space indentation; files named after their main `UpperCamelCase` type, role suffixes such as `View`, `Row`, `Store`.
- Shared components: `ios/Kit/Sources/CodyncUI/Controls.swift` + `Chrome.swift` (`.codyncSheet`, `ScreenHeader`, `.textPrompt`, `ToggleStyle.codync`) and CodyncKit's `Design/` (`ModalHeader`, `IconButton`, `CardSection`, `Spinner`; shared with the share extension).
- System by exception, as specified in [UI conventions](../docs/design/ui-conventions.md): BotListView, ChatView, the thread pages (ThreadChatView, NewThreadView), the folder picker (FolderPicker: a `NavigationStack` in its sheet, a searchable `List`, Cancel / Use this folder in the bar) and the model panel's bar (ModelPanel) use native navigation/toolbar items and automatic back navigation, and the root uses the system `TabView`, for system Liquid Glass; BotListView is a `List` with its styling removed and UsageView a grouped `List`, for system drag-to-reorder. Keep system authentication and widget containers native.
- **Menus are always the system ones**: tap menus through `DropdownMenu`/`ChoicePicker` (native `Menu`), long-press through `.contextActions` (native `contextMenu`). Never hand-build a dropdown: a custom overlay lands in the wrong place (sheets, scroll views, the composer's + menu).
- **Confirmations and notices are the system ones**: `.confirmation` (system action sheet) and `.notice` (system alert) in `SystemDialogs.swift`; the custom card stays only for a text field (`.textPrompt`). `.codyncSheet` presents the system sheet (grabber, swipe down) in a `NavigationStack` of its own, whose system bar holds the sheet's corner buttons: `ModalHeader` puts the system Close (`role: .close`) leading, the title in the middle and its actions trailing as system glass buttons.
- `iOS Dev` scheme to develop, `iOS` for production; edit `apps/project.yml` and run `xcodegen generate --spec apps/project.yml`, never `project.pbxproj` nor `CURRENT_PROJECT_VERSION`.
- In the main checkout, Apple builds go through `tools/xcodebuild.sh` ([shared compile cache](../docs/guides/xcode-build-cache.md)) to `build/dd` only (no other `-derivedDataPath`, no copies in scratchpads, `/tmp` or Xcode's DerivedData). A git worktree may keep its own single build inside that worktree.

## Desktop

- Strict TypeScript, two-space indentation, `kebab-case.ts`; state in `Observable` models (`src/renderer/store/`), host calls through the `window.codync` bridge (`src/shared/ipc.ts`), main-process code in `src/main/`; views style through `Text`, `HStack`/`VStack` and theme tokens, with no static inline styles ([desktop styles](../docs/guides/desktop-styles.md)).
- Shared components: `desktop/src/renderer/components/` (`Sheet`, `Dialog`, `AnchoredMenu`, `ModalHeader`, `Controls.tsx`, `Icon` for SF Symbols). The menu bar/tray menu is the system menu.
- `cd apps/desktop && npm ci && npm run dev` to develop and walk a change (renderer reloads on save, restart it after `src/main` or preload changes; nothing packaged or signed). In a linked worktree it runs a [sandbox](../docs/guides/dev-app.md#worktree-sandboxes) beside the main checkout's Codync Dev (own host build, port and data); `--sandbox` does the same from the main checkout when another session's Codync Dev is running. In the main checkout, after a host change run `node tools/native-host.mjs dev` there first: `npm run dev` prefers that build over `host/target/debug`.
- Package `npm run dist:mac:dev` (about 45 s) only for what an unpackaged run lacks (the bundled host install, Codync Screen / computer use, system permissions); `dist:*:main` (universal, timestamped, minutes) only to check the production app. CI: `npm run typecheck && npm run lint` and the builds.

## Web

- Solid 2, not React: signals, `<For>`/`<Show>` accessors, no destructured props. Read `node_modules/solid-js/CHEATSHEET.md` before writing a view.
- One set of logic: stores, models, words, crypto and CSS are the desktop app's, imported as `@desktop/*` and `@shared/*`. A module a view of both needs holds no React component: move the plain part into a file of its own. `src/platform/bridge.ts` is the browser's `window.codync`.
- The device key is a non-extractable WebCrypto key in IndexedDB. Nothing in a chat becomes HTML; links are http(s) or mailto. What the page may load or call is the policy in `vite.config.ts` (`_headers`): a new origin goes there and nowhere else.
- The origins it is served from are `WEB_ORIGINS` in `cloud/wrangler.toml`; every other origin is refused by `/v1` and the relay.
- `cd apps/web && npm ci && npm run dev`; checks: `npm run typecheck && npm run build`. CI deploys `dist/` (`wrangler.toml`), never a computer.

## Companion

- It manages; it never serves a page, opens a port of its own but a tunnel's, or gives a host's token to a browser: a browser pairs over the relay and is approved by its code.
- ssh is the system's, started with an argument list. The host key is confirmed by the user, the computer's identity is remembered, and the token goes into a tunnel only once our own ssh is shown to hold its port (`src/ssh/attach.rs`).
- One thread per computer (`src/computers.rs`); the window draws a copy of the cards and nothing in it waits.
- `cd apps/companion && cargo clippy && cargo run`; `MANEKI_ENV=main` builds the production one. `MANEKI_HOST_BIN`, `MANEKI_PORT` and `MANEKI_WEB_URL` point it at a development host and web app.

## Builds and environments

- `iOS Dev` / desktop `dist:*:dev` use the isolated Codync Dev app; `iOS` / `dist:*:main` retain production identities; stop only the variant being rebuilt: [Dev app isolation](../docs/guides/dev-app.md).
- **Kill the old build first**: always stop the old desktop app, host and iPhone process of the variant being rebuilt before running a new build (old host = old protocol, old app = old UI): [desktop app](../docs/guides/development.md#desktop-app), [iOS app](../docs/guides/development.md#ios-app). Keep only the latest build; delete any older Codync build right away, so macOS never launches a stale copy.
- iPhone build commands: [component checks](../docs/guides/development.md#component-checks). Then [walk the change](../docs/guides/walking-a-change.md).
