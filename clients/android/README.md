# Renoa for Android

The Kotlin app shell. Three modules:

- `:rcp` is a client for the RCP JSON/WebSocket binding (`docs/rcp-json-ws-v0.md`, version 19)
  behind the `RcpSurface` interface: discovery with task status, each task's last sequence and
  agent names, a task's journal with optional live text, submitting (optionally as a steer) and
  stopping a command, and
  the device-key proof, and registering or clearing the device's push token; `PasskeySignIn`
  signs a device in over the coordinator's identity HTTP API (`docs/identity-v0.md`). The app
  passes the signing function; the key itself stays in the platform keystore. A device can
  revoke itself, which is how signing out ends its sign-in on Renoa; listing signed-in devices
  is not offered yet. It has no Android dependency and is tested
  against a fake coordinator that speaks the raw wire. Tests cross-check the pinned version and
  every frame shape against the worked examples in that document.
- `:design` is the look, adapted from Codync (`licenses/README.md`): the Tactile Studio Paper and
  Graphite palette, Inter type, critically damped 120 Hz motion springs, unified 24×24 vector UI
  icons (`RenoaIcons`), draw-phase shimmer and thinking orbs, single-pass hairline surfaces and
  2-state docked bottom rail (zero offscreen blur shaders), sheets, menus, dialogs, screen chrome
  and controls.
- `:app` is the screens: theme (`System`, `Paper` and `Graphite`, on the design module's palette),
  bioluminescent liquid-glass squircle companion avatars (`CompanionPalette`, `Face`, `Badge`) and
  their state motions, Home with its Agents command board (starred primary hero + Up next routines),
  Library tab and boards (all 6 structured block types), Renoa tab (Feed, Routines, Apps with
  official service brand marks, Memory), and Settings tab (with Account), Agent Space (full-bleed
  editorial replies, native Compose inline visual cards and clickable Library cards, borderless live
  work marks with shimmer status, adaptive scroll island, on-demand Activity sheet, and live
  streaming Vertex dictation over `/v1/host/dictation/token`), modal create/edit agent sheets, and
  onboarding/sign-in.
  Settings checks `<origin>/app/android.json` on the connected Renoa server for a newer app, downloads it, checks its
  size and SHA-256, and hands it to the phone's installer; tagged releases build and attach the
  release-signed APK automatically in `.github/workflows/release.yml` (with `scripts/publish-android-app`
  for manual republishing; see `deploy/README.md`).
  Settings also signs in a computer: the owner types the code it shows and the app sends
  `approve_device` (`docs/identity-v0.md`).
  Sign-in is QR-first: scan a `renoa://pair?origin=…&code=…` QR code minted by
  `renoa-coordinator pair-device` or Control Room (either with the in-app Play services QR scanner
  or with the phone's stock camera, which opens a one-tap confirmation dialog) to bind a hardware
  P-256 device key in the Android Keystore to any self-hosted HTTPS origin, without `assetlinks.json`.
  Legacy passkey sign-in against `BuildConfig.RENOA_ORIGIN` remains available under the manual code
  toggle; the device credential and server origin are kept encrypted with a Keystore key. Once signed
  in, the screens run on `RcpAgentRepository`:
  chat over `:rcp`, and making an agent or reading its profile through the Host over the same
  connection. While an agent works, tapping Send steers: the message asks to join the running
  turn. Holding Send offers "Send when it's done", which waits for a turn of its own. Stop shows
  while nothing is typed. Tests use `FakeAgentRepository`. Passkeys need Android 9, so `minSdk` is 28. The
  licences of the fonts, icons and diagram renderer (`licenses/`) ship inside the APK as assets.

## Push wake-ups

Renoa wakes a closed app with a content-free Firebase Cloud Messaging message (issue #116,
`crates/renoa-control/src/fcm.rs`); what changed is read over RCP, so nothing an agent wrote
reaches Google. `PushMessages` takes `{"renoa": "changed"}` and `{"renoa": "ring"}`, ignores
anything else, and enqueues `WakeWork`, an expedited WorkManager job. A ring (#86, what an agent
needs from the owner now) first posts "Renoa needs you" on the "Needs you" channel, which sounds the
phone's ringtone and names no agent; a later ring replaces it, and opening the app takes it back.
Home lists the feed it rang for: the app reads it when it connects and on each roster check, not
from the wake job. Push registers while either channel may show
something. Jobs run one after another; one whose wake a later catch-up already covered ends without
connecting.

The job (`WakeUp`) connects with the device credential and key, registers the push token, lists the
tasks, attaches from its own cursor (`WakeCursors`, kept per sign-in in the app's storage) to each
task whose `throughSequence` passed it, closes the connection, and posts one notification per task:
the agent's latest reply as plain words (markdown marks removed, at most 1,000 characters, "New
reply" when no words are left), or that it got stuck, under the name Home keeps for it. A new reply
rings even over an unopened notice from the same chat; the same reply posted again, as on a retry,
does not. A task's cursor moves only once its notice is up. A notice from an agent's chat opens that
chat when tapped, through `NoticeTap`, which is not exported and hands the chat to the app in its
own process, so no other app can open a chat; one from another task, such as a routine's, opens the
app. A chat on screen gets no notice, opening a chat takes its notice back, and what the app had
applied of a chat when it came on screen or left it counts as read, so a later wake does not show
it again; the job checks that, and the screen, right before it posts. Nothing posts after sign-out.
A task, the token or the baseline that failed does not stop the rest; a task that ends the
connection, or finds it already gone, is tried once more on a new one that reads from the kept
cursors afresh, and is left for the next run if it ends that one too. The
job then runs again, a few times at most. A sign-in Renoa refused ends it; one the Keystore could
not read just now is retried.

The first registration of a sign-in records where every task stands, so a new phone is not told its
whole history. If a wake-up has to take it, because the app never could, what was there counts as
history too. A cursor file that does not parse counts as nothing kept: a new baseline is taken, and
records since the last good write are not shown, rather than every chat's history.

Every connection Renoa accepts, the app's own and each job's, sends `set_push_token` while
notifications are allowed and `clear_push_token` once they are not, one at a time so an older answer
never lands after a newer one; a new token from Firebase starts a job. Android 13 and later ask for
the notification permission the first time the owner sends a message. The app uses Firebase
registration tokens, which firebase-messaging 26 deprecates in favour of installation IDs; which of
the two FCM HTTP v1 takes is open in `docs/rcp-v0.md`.

`google-services.json` belongs to the owner's Firebase project and never enters the repository.
The build reads it from the Gradle property `renoa.googleServices`, else the environment
variable `RENOA_GOOGLE_SERVICES`, else `~/.config/renoa/google-services.json`, and writes the four
values Firebase needs as string resources, as the google-services plugin would. A named file that
does not exist is a warning; one that does not parse fails the build, naming the file and never
quoting it. Without the file the app builds, its tests pass, and push is off: the app clears its
token on every connection.

## Build

Needs JDK 21 and the Android SDK (platform `android-37.0`). From this directory:

```sh
./gradlew assembleDebug testDebugUnitTest :rcp:test lint
```

`:rcp:test` runs the RCP client's own tests; `testDebugUnitTest` covers only the app.

`./gradlew connectedDebugAndroidTest` runs the on-device tests (`app/src/androidTest`) on a
connected phone or emulator.

The screen tests run under Robolectric and write pictures to `app/build/screens`, so the
screens can be looked at without a phone or emulator.

Versions are pinned in `gradle/libs.versions.toml`. The app compiles against SDK 37 and still
targets 36, and some pinned AndroidX and OkHttp versions trail the newest releases; lint therefore
has the three "newer version available" checks switched off in `app/build.gradle.kts`.

Agent replies render as markdown through `multiplatform-markdown-renderer` (core and Material 3
modules only). An image shows as its description, and only web links are links, plus, in the chat,
the `/s/<share>` links an agent's `share_file` gives. A web link opens in the phone's browser. A
shared file opens over the chat, under a line naming the agent: the app asks the coordinator for a
one-time link (`share_link`) each time it opens one and loads it once in a web view that lends the
page no file, app content or new window. A web link the owner taps in the page opens in the
browser; the page never navigates on its own, and other links go nowhere. A file the web view
cannot show, as a PDF, is fetched with a second link into the cache's `shared/` folder, replacing
the one fetched before, checked against its stated length, and handed to an app that opens it,
typed by its extension when Renoa only knows it as bytes. The Compose BOM is kept on the Compose release that library is built against, so
the app carries one Compose version.

A fenced code block in the `mermaid` language draws as a diagram. Pele (`assets/diagram/`,
provenance in `licenses/README.md`) runs in a web view per diagram that blocks network loads,
reads no files and offers the app no bridge; the page carries Pele, Inter and the
diagram's source as escaped text, and takes its colours from the theme. It tells the app its
height, or that it cannot draw, through its title. A diagram Pele cannot draw, or one taller than
4,000 dp, shows as its code; one still arriving is a placeholder until its fence closes.
Robolectric runs no script, so the tests give the view the page's title themselves; the page's
own side, that it draws and sets that title, is checked by hand by opening the pages the tests
write to `app/build/diagrams` in Chrome.
