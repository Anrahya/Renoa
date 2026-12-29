# VPS deployment

This directory contains the supplied service units and configuration examples for
the current deployment:

- `renoa-coordinator` carries RCP task continuity, the separate short-lived
  Host OAuth callback relay, and the Control Room panel, and relays the signed-in
  owner's Host control to the node; and
- `renoa-node` executes RCP tasks with the shared Host's agents, runs its
  automation schedule, and answers the owner's Host control; and
- `renoa-registry` shares immutable Agent Plugin packages between Hosts; and
- `renoa-discord` serves saved agent-channel bindings and private plugin approval; and
- `renoa-slack` and `renoa-telegram` expose the configured Host through their
  respective surfaces (`renoa-slack.service` and `renoa-slack-host.service` are
  alternative Slack deployment units); while
- `cloudflared` gives the loopback-only coordinator a public HTTPS route.

The coordinator and registry do not require each other. Both remain plaintext
and loopback-only. Cloudflare Tunnel terminates public TLS for the coordinator;
Tailscale Serve remains a private fallback and the registry's only remote
route. Neither transport is part of a Renoa protocol. Funnel is not used.

The Telegram surface is different: it makes outbound HTTPS requests to the
Telegram Bot API and opens no listener, so it does not use Tailscale Serve.

## Releases and deployment

CI builds every release in parallel: the server archive (Debian 13 container, matching the VPS's glibc), the Linux desktop `.deb` (Ubuntu 24.04), and the release-signed Android APK (with Firebase push config and R8 minification), then publishes all artifacts in one atomic GitHub Release with a unified `SHA256SUMS` and build provenance.
`.github/workflows/ci.yml` runs the `AGENTS.md` gates on every pull request.
Pushing a `v*` tag runs `.github/workflows/release.yml`:

```sh
git tag v0.56.0 && git push origin v0.56.0
```

GitHub Actions reads the Android signing keystore and Firebase client config from repository secrets (`ANDROID_RELEASE_KEYSTORE_BASE64`, `ANDROID_RELEASE_STORE_PASSWORD`, `ANDROID_RELEASE_KEY_ALIAS`, `ANDROID_RELEASE_KEY_PASSWORD`, `ANDROID_GOOGLE_SERVICES_JSON_BASE64`), computes `versionCode = MAJOR * 1,000,000 + MINOR * 1,000 + PATCH`, verifies the APK signature with `apksigner`, and includes `renoa-<tag>-android.apk` and `renoa-<tag>-android.json` in `SHA256SUMS` automatically. To republish the Android APK manually from a local machine holding `~/.config/renoa/release-keystore.env`, run:

```sh
scripts/publish-android-app v0.56.0
```

The Mac app ships the same way, from the Mac holding the owner's `Renoa Dev`
signing identity, which an installed app requires of its updates:

```sh
scripts/publish-mac-app v0.2.0
```

It adds `renoa-<tag>-mac.zip` and `renoa-<tag>-mac.json` (version, digest and
size).

`deploy/release.json` is the single definition of a release: the binaries to
build, the Node adapters to ship, and each service with the binaries it runs,
whether it runs the adapters, and its companion units. `deploy/package-release` builds the archive from it; the archive's own
`release.json` adds the tag, commit, build time and each binary's SHA-256.

On the VPS, `renoa-deploy` installs a release:

```sh
renoa-deploy install v0.2.0
renoa-deploy status
```

It downloads the archive, checks it against `SHA256SUMS` and every binary
against the manifest, then unpacks it into `/opt/renoa/releases/<tag>/`. It
refuses a release that lacks a binary of an installed service. Only services
whose unit is installed on this host are updated, and only those whose
binaries, unit files or adapters changed are restarted, in the order
`release.json` lists them. A new Control Room restarts nothing: the coordinator
reads `/opt/renoa/control-room` for every request. Restarting a running
`renoa-node` first waits for running agent turns to finish (`--drain-timeout`,
600 s by default), then stops the node before switching and starts it after.
The node drains as it stops: it finishes the turns it took, and a command that
arrives meanwhile waits at the coordinator for the new release. Once the node
has stopped, the coordinator answers a new command `node_offline` until the new
release starts it; the Android app keeps such a message and sends it again.
A turn is pinned to the runtime it was admitted under, so if any session the
Host can read still holds an unfinished turn, the deploy names the session and
switches nothing; a node it stopped is started again on the running release.
The deploy warns about a session the Host cannot read, which it does not check.
Before switching, it snapshots the Host, coordinator, node and Discord SQLite
databases with SQLite's backup API, and copies `config/`, into the release
being replaced. It then carries that release's own hashed Control Room assets
forward, so a browser holding the previous page still loads, installs changed
unit files, and switches. For each app `SHA256SUMS` lists, Android or Mac,
the deploy downloads it, checks it against `SHA256SUMS` and its own
description, and places it in the Control Room's `app/`: `renoa-<version>.apk`
with `android.json`, or `renoa-mac-<version>.zip` with `mac.json`. renoa.live
then serves it to anyone, and an older app offers it. A release without one of
them, or one installed with `--archive`, keeps serving the one the running
release serves.

`/opt/renoa/current` points at the running release and `/opt/renoa/previous`
at the one backup: the release it replaced, with its snapshot. The binaries in
`/usr/local/bin`, `/opt/renoa/adapters` and `/opt/renoa/control-room` are
symlinks through `current`, so a switch is one rename. The first install adopts
a hand-installed layout as `releases/legacy` without changing what runs.

After the switch it checks that every service that was running stays active
through a ten-second settle window, that the coordinator answers an
unauthenticated Host request with 401 and a foreign origin with 403, and that
the Host inspects. Then it deletes every other release and the old
`/opt/renoa/previous-release`, writes `/opt/renoa/current-release.json`, and
installs its own new copy at `/usr/local/sbin/renoa-deploy`. A failed check
leaves the new release running, keeps every release and backup, and prints the
failures. There is no automatic rollback: recovery is an explicit owner action,
pointing `current` back at `previous` and restoring its snapshot. Live
conversation history, credentials and current Host databases are application
data, not release backups.

The first deploy with this tool runs it from the archive, since
`/usr/local/sbin/renoa-deploy` does not exist yet:

```sh
curl -fsSLO https://github.com/Anrahya/Renoa/releases/download/v0.2.0/renoa-v0.2.0-linux-x86_64.tar.gz
tar xzf renoa-v0.2.0-linux-x86_64.tar.gz renoa-v0.2.0/renoa-deploy
./renoa-v0.2.0/renoa-deploy install v0.2.0
```

Installing a service for the first time, enrolling it, and writing its
configuration stay manual steps; the sections below describe them.

## Optional MCP Code Mode worker

Code Mode is enabled Host-wide by its worker configuration. It uses the Node.js
MCP adapter for remote calls and one
exact Monty subprocess binary; it does not download a runtime during a turn.
This release uses `monty-pool`/`monty-types` `1.7.0` and the Monty
upstream [commit `46a2daa`](https://github.com/pydantic/monty/commit/46a2daa8a6273216bd3969d23576bfcfa998b460)
(MIT license). The official Linux x86-64 `manylinux_2_28` worker comes from
`pydantic-monty-runtime==1.7.0`. Its wheel SHA-256 is
`e7636925b62abb56d411ca49c9be243858e2725c70658d8bd8bd87414901024a`; the extracted
`monty` executable SHA-256 is
`8b82cdca3d0caf1be04df071f4fa349e7d033cff83393cc7fc850ac2b59fd4ba`.
The Host verifies the executable hash before opening mutable Host state and
refuses a different worker. `rust-toolchain.toml` pins the build to Rust 1.98.1;
rustup installs it on the first `cargo` command in the checkout.

Stage and verify the worker before setting a Host configuration field:

```sh
monty_stage=$(mktemp -d)
python3 -m pip download --no-deps --only-binary=:all: \
  --dest "$monty_stage" 'pydantic-monty-runtime==1.7.0'
monty_wheel="$monty_stage/pydantic_monty_runtime-1.7.0-py3-none-manylinux_2_28_x86_64.whl"
sha256sum "$monty_wheel"
unzip -j "$monty_wheel" \
  'pydantic_monty_runtime-1.7.0.data/scripts/monty' -d "$monty_stage"
sha256sum "$monty_stage/monty"
sudo install -D -o root -g root -m 0755 "$monty_stage/monty" \
  /opt/renoa/libexec/monty/8b82cdca3d0caf1be04df071f4fa349e7d033cff83393cc7fc850ac2b59fd4ba/monty
```

Compare both printed hashes with the values above before installing. Use an
app-owned immutable path; do not replace that executable in place while work
is active. Set `code_mode_worker` to the installed absolute path in a Host,
Slack, or Discord JSON configuration; use `adapters.codeModeWorker` in the
RCP node JSON, or `RENOA_CODE_MODE_WORKER` for ACP, Telegram, and the local CLI.
Configuring the worker enables Code Mode for every agent and hides direct
`tool_execute` behind its durable invocation boundary. An MCP adapter is required
for remote MCP calls; Host plugin calls work without it. Without a worker, agents
use direct `tool_execute`.
Drain active work before upgrading the worker, and retain only the immediately
previous release's consolidated backup as described above.

## Discord and owner onboarding

Use one canonical Host home, defaulting to `~/.renoa`; the supplied owner-panel
and Discord examples use `/home/renoa/.renoa` with the `renoa` service account.
Point every worker and the panel at that same home and enabled provider set.
The owner panel's `models` configuration names its existing credential store.
Keep browser identity storage through a Host reset so login survives.
The supplied
coordinator unit uses `state/coordinator.sqlite3` in this same home; an existing
installation must move its identity database with SQLite backup before switching
that unit.

The Discord worker runs no agents. Each channel's conversation is an RCP task,
executed by the `renoa-node` that advertises the channel's agent (see
[RCP execution node](#rcp-execution-node)); install that node first. Build the
worker and install its service and path units:

```sh
cargo build --locked --release -p renoa-discord
cp deploy/renoa-discord.service deploy/renoa-discord.path /etc/systemd/system/
systemctl daemon-reload
```

Enroll the worker as a surface of the Host's owning principal, the same
principal that owns the node, and exchange the token once:

```sh
install -d -m 0700 -o renoa -g renoa /run/renoa
umask 077
sudo -u renoa /usr/local/bin/renoa-coordinator enroll-surface \
  /home/renoa/.renoa <owner-principal-uuid> discord > /run/renoa/discord-enrollment.json
chown renoa: /run/renoa/discord-enrollment.json
sudo -u renoa /usr/local/bin/renoa-node enroll \
  ws://127.0.0.1:7818/connect \
  /run/renoa/discord-enrollment.json \
  /home/renoa/.renoa/credentials/discord-rcp-device.json
rm /run/renoa/discord-enrollment.json
```

Save `renoa-discord.config.example.json` as `config/discord.json` (owner-only).
It names the home, the loopback coordinator endpoint, and that credential file;
it holds no Discord identity and no model or adapter settings. Enable the path
unit, not the service: it starts `renoa-discord.service` once the owner connects
a bot.

```sh
systemctl enable --now renoa-discord.path
```

Create the agent through Agents → Create agent in the Control Room. No native
machine grants are selected by default. Every agent gets plugin management and
discovery. Its Configure page shows the saved instructions and model selection.

Create a bot in the Discord Developer Portal, turn on Message Content Intent on its
Bot page, and copy its token. On the agent's Configure page, paste the token and
check it. Invite the bot with the offered Administrator link, check again, choose
the server and connect. Renoa requires Administrator in that server. Management
commits the token, server, application owner and this default agent once, to the
owner-only `credentials/discord.json`; the browser never stores the token. That
file's appearance starts the worker. Then choose channels for each agent.

A saved binding proves channel validation and durable routing, not present bot
connectivity or send permission. New messages in that channel route to the
selected agent without a mention; reassignment starts a new task and preserves
earlier admitted work. The default agent answers direct messages and mentions
elsewhere. A message whose agent's node is offline is answered as not sent and
must be resent; it is never held. Replies to commands submitted to the same task
from another surface are posted to the channel with their origin.

While a command runs, the channel shows the bot typing. Once the agent calls a
tool, one progress message answers the command and is edited in place, listing
each tool call and the intermediate messages that led to it. The answer itself
arrives as the reply, and the progress message is then deleted; so is the
message of a command idle for 20 minutes. Progress is transient: only the posted
message's identity is stored, a command that calls no tool only shows typing,
and after a restart progress resumes from the next task record in the same
message, or the message is deleted if its command finished meanwhile.

OAuth and credential links for a command from Discord go to the application
owner's DM. The executing node sends them directly with the Host's Discord
connection, never through the RCP task journal, because a credential-setup link
carries the key that keeps the relayed credential unreadable to the
coordinator. A command from the app gets its links sealed to the owner's
signed-in apps instead; Discord is not a fallback. Enable DMs before requesting
plugin authorization. Unknown delivery is not automatically repeated; check the
DM before restarting setup.

The connection cannot be changed from the Control Room. To connect a different bot,
server or default agent, stop `renoa-discord.path` and `renoa-discord.service`,
then remove `credentials/discord.json` and `state/surfaces/discord`; the latter
pins the previous identity and holds its bindings and task cursors.

Owner Host control now runs through the coordinator and the node rather than a
separate panel service (see [Personal control panel](#personal-control-panel)).
Agents can message other agents of the same owner through RCP: a node advertises
each agent's name, may list its owner's agents, and sends a message that arrives
as a command with an `origin` in a thread task of the receiving agent. This
release moves RCP to binding version 14, so the coordinator, node, Pi node, and
every surface must be upgraded together.

Discord store schema 7 records whether each queued message is the operator's
or a guest's, so a guest's message is submitted as a guest's. Upgrading from
schema 6 marks queued messages from anyone but the operator as a guest's.
Messages already submitted keep their stored command, without an author, so a
member's message submitted before the upgrade and not yet run would still run
as the owner's: let active Discord work finish before stopping the services.
This release moves RCP to binding version 13, so the coordinator, node, Pi
node, and every surface must be upgraded together.

Discord store schema 6 keeps the server's channel directory, so a thread
answers as its parent channel's agent, and each queued message's context.
Upgrading from schema 5 adds an empty directory; it fills from gateway events
and from a lookup the first time a turn, or any message in a thread, comes from
a channel it has not seen. A failed lookup is retried after a minute. Messages queued before the upgrade are
submitted without context. This release also moves RCP to binding version 12,
so the coordinator, node, and every surface must be upgraded together.

Discord store schema 5 records posted progress messages, so a restart still
deletes them; upgrading from schema 4 adds the empty table.

Discord store schema 4 moved conversations into RCP tasks. Upgrading keeps the
identity, channel bindings, gateway cursor, and message deduplication, and drops
in-process sessions, queued turns, replies, and setup-delivery records.

An installation configured before Control Room onboarding must replace
`config/discord.json` with the runtime-only example, delete
`credentials/discord-bot-token`, and connect again.
If the new connection names a different server, application owner or default agent,
the worker refuses the stored identity; remove `state/surfaces/discord` as above.

## Personal Host observation

To inspect the existing personal Host without starting models or acquiring agent
execution ownership, run the current binary as the Host's OS user:

```sh
sudo -u renoa /usr/local/bin/renoa-host inspect /home/renoa/.renoa
```

This command emits metadata JSON only; it does not serve a public endpoint or
change deployment configuration. Use the actual shared Host data root, not the
separate RCP node's root. The command fails for absent/incompatible catalogs and
reports individual unreadable sessions without inventing idle states.

## Personal control panel

The coordinator serves the Control Room panel and relays the signed-in owner's
Host control to the node; no separate panel service runs. The browser's calls
under `/v1/host` are authenticated by the coordinator (the remembered session
cookie, and for a change exactly one `Origin` equal to its passkey origin) and
sent over the node's existing link to the one node of that owner that serves
Host control. The node answers from the Host's own records, so the coordinator
neither reads the Host nor holds a Host credential. The Discord bot token typed
into the panel passes through the coordinator's memory on its way to the node and
is not written to its database. With `model` configured the node queries the
provider catalog for owner creation. The panel observes agents, sessions,
schedules and shared inventory; owners can pause and resume automations, create
agents with explicit instructions, models and native grants, connect the Discord
bot, then save Discord channel bindings. Full definition and automation editors
remain subsequent work.

Build the coordinator and the production assets:

```sh
cargo build --locked --release -p renoa-control --bin renoa-coordinator
npm --prefix surfaces/control-room run build
```

The release archive carries `surfaces/control-room/dist/client/` as
`control-room/`, and `renoa-deploy` links it at `/opt/renoa/control-room`. It is
a dedicated public asset directory, never the Host data root or source checkout.
The coordinator's last argument names it (`renoa-coordinator serve <home> <port>
<rp-id> <origin> [<control-room-directory>]`, absolute); it must hold an
`index.html` when the coordinator starts, and a later release switch is served
without a restart. Retain hashed assets for the current and immediately previous
release so an already-open browser can finish loading its version; `renoa-deploy`
carries them. The `?preview` example-data route is development-only; `?tasks`
retains the earlier RCP task surface.

There is no panel configuration file. The owner is the principal that owns the
Host's enrolled node (`enroll-node ... <owner-principal-uuid>`, below); the login
page learns it from `GET /v1/host/access` while exactly one principal owns
enrolled nodes. A node is enrolled once its enrollment was claimed and until
its device is revoked; an enrollment nobody claimed names no owner. Two nodes of
one owner connected at once make Host control
ambiguous: the coordinator refuses the call until one disconnects. The
`initial_reasoning` the panel's creation form offered moves to the node as the
optional `model.defaultReasoning` in `config/node.json`.

A host that ran the retired `renoa-management` service before this release must
remove it by hand first, because the release no longer ships its binary. If its
`config/management.json` set `initial_reasoning`, first copy that value into
`config/node.json` as `model.defaultReasoning`, then:

```sh
systemctl disable --now renoa-management.service
rm /etc/systemd/system/renoa-management.service /home/renoa/.renoa/config/management.json
systemctl daemon-reload
```

Once the release is live, `curl -s http://127.0.0.1:7818/v1/host/access` must
answer 200 with the owner's `owner_principal_id`; the Control Room cannot sign
anyone in without it. A 503 `owner_unknown` means no node is enrolled yet, or
enrolled nodes belong to more than one principal.

The deploy health check asks the coordinator at `127.0.0.1:7818` for
`/v1/host/discord` without a login (expecting 401) and
`POST /v1/host/discord/inspection` from a foreign origin (expecting 403).

This release requires Host schema 57. A schema 28–56 catalog upgrades in place
when the Host opens it: it drops the retired GitHub review tables, renames the
routine tables and `renoa.routines` plugin activations to automations, moves
automation runs onto RCP tasks (see
[RCP execution node](#rcp-execution-node)), adds the record of a failing
shared-registry synchronization, gives finished automation runs a status, and
moves automations to cron schedules, bounds automation run history, and moves
each agent's turn timing onto the `renoa.time` plugin, marks the Host's main
agent, admits the `renoa.memory` plugin, on by default for every agent, and
adds the tables for plugin-owned triggers, `renoa.memory`'s job receipts and
memory session generations, and its note pass's conversations and passes,
adds the owner's feed and `renoa.memory`'s reminders, admits the
`renoa.owner` plugin, gives feed items an urgency, records each item's
acknowledged wake and lets every compiled plugin keep settings and triggers,
for `renoa.owner`'s heartbeat, off until set, adds the mark of
`follow_up`'s automations, adds the `plugin_manage` calls waiting on the
person, adds the files agents share, gives every agent a look and adds
the pictures, adds the static sites agents publish, empty, and adds the
supervised live apps (`host_apps`), empty, and the launch settings of
stdio MCP servers; it refuses to upgrade
while a daily or interval automation remains. The first
scheduler pass then creates `renoa.memory`'s nightly run: 11:00 (Mnem's pass day start) in the main
agent's `renoa.time` zone, or else the Host's, compacting each person's
notebook and writing their `MIND.md`. It runs in the main agent's memory
session, apart from its conversations; inventory shows its next due time and the last
run's summary, and each job logs a `memory_job` telemetry line. A job that
cannot run is counted once per distinct run that failed it; after three runs
it is abandoned and the agent moves to a new memory session
(`memory_session_moved` in the log, the reason in `host_memory_sessions`).
A stored memory session that cannot open is counted the same way and moved
past after three runs; the earlier session directory stays under
`sessions/`. A warn-level `memory_turn_cut` line means a memory reply hit
the output limit: three cut Dream nights in a row make Mnem skip those notes
for `MIND.md`. The note pass follows the main agent's conversations from the
person's next message after the upgrade: once one has been quiet for 15
minutes with enough new text, a pass reviews it, two hours apart and at most four times a pass day
plus the nightly sweep, which runs before compaction. Its timer shows in
inventory as `renoa.memory note pass`, each pass logs a `memory_pass` line
(`memory_pass_decision` and `memory_pass_cancelled` too, and
`memory_pass_delays_command` while an automation run, or a cancelled
command the kernel admitted, waits for a pass slow to stop), and
inspection's
`memory_passes` shows each person's passes today. A pass is an operation of
the conversation it reviews: a draining node cancels the running pass, which
settles as not run with its notes kept, starts no other pass and no further
nightly memory job, and waits for the run, which the next node resumes, so a
deploy that drains within the stop timeout leaves no pass unfinished; one a crash left is an
unfinished operation like a turn, and the deploy names its session. `renoa.time`
shows the time in an agent's `timezone` setting, or else in the zone `TZ` sets
for the service that runs the Host (`renoa-node.service` sets `Asia/Kolkata`).
Drain active turns before the upgrade: the plugin API, the `agent_manage`
schema, and the agent loop revision changed, so an operation started by the
previous release cannot resume under this one. Each session's
`trace.sqlite3` drops its stored requests, responses and tool content the first
time it opens (the owner's main Discord session shrinks from about 200 MB), so
the first start after the upgrade takes a few seconds longer. An earlier
data root cuts agent-owned storage over to the canonical agent definition. That
cutover is not a migration: it discards the previous agent rows, automations and
sessions, and it runs only through the explicit reset described in
[`docs/renoa-host-v0.md`](../docs/renoa-host-v0.md). Starting a normal Host
process against an earlier data root fails closed with the reset command in the
error, so stop all readers/writers of the shared Host catalog, including
the node, Slack and Telegram workers, then run:

```sh
renoa-host /home/renoa/.renoa/config/host.json reset /opt/renoa/previous-release-staging/host
```

The reset copies the whole data root to that directory first (refusing a
non-empty backup, or one inside the data root), then applies the cutover. Host
identity, MCP integrations, connections, catalogs, authorizations and
credentials, installed plugins, immutable skill revisions and sources, the
shared registry, and every workspace file are preserved; agent-owned rows, the
session directories, and the agent document roots are not.
Provision the configured agent again after the reset:

```sh
renoa-host /home/renoa/.renoa/config/host.json provision /etc/renoa/bootstrap-agent.json
```

Observation and owner-control modules deliberately do not migrate or reset
storage themselves. The node daemon runs in the shared Host and keeps only its
derived ledger at `state/node.sqlite3`; its device credential and the
coordinator's task bindings live outside the reset roots and
survive. Each surface store is its own step, as listed in
`docs/renoa-host-v0.md`. The previous binaries and matching database snapshot
are the single backup at `/opt/renoa/previous` described above. Browser login
storage is separate and does not need to be reset for this Host cutover.

Back up the coordinator SQLite database with SQLite's backup API before installing
the new coordinator binary. It upgrades the identity database to schema 13 and
keeps passkeys and hashed remembered sessions there. Schema 12 records each
node's owning principal: the upgrade adopts the owner of a node whose existing
tasks all belong to one principal, and a node shared by several principals keeps
serving its tasks without an owner. Schema 13 adds the device keys of signed-in
apps and the record of stopped commands, and leaves every existing device as it
was. A pre-upgrade binary cannot open schema 13; any owner-requested recovery
requires the matching identity snapshot and binary from that same backup. The
supplied `renoa-coordinator.service` passes the Control Room directory as its
last argument; reload systemd and restart the coordinator after installing it.
It runs as the existing Host OS user, `renoa`; use the actual Host owner
on another machine.

The tunnel needs no panel routes: the coordinator catch-all serves `/`,
`/index.html`, `/assets/*`, `/v1/host*`, `/v1/identity/*`, `/connect`, `/s/*`,
credential intake and OAuth callbacks. Remove the four path rules the retired
panel service needed (`^/v1/host(/.*)?$`, `^/$`, `^/index\\.html$` and
`^/assets/.*$`, all to `http://127.0.0.1:7819`) so nothing routes to a port
nothing listens on. The listener remains plaintext and loopback-only behind the
HTTPS origin. Cloudflare's
[tunnel configuration API](https://developers.cloudflare.com/api/resources/zero_trust/subresources/tunnels/subresources/cloudflared/subresources/configurations/methods/update/)
replaces the full configuration, so read and preserve the current rules first.

The panel defaults to direct browser pairing. Use `pair-browser` in place of
`bootstrap-passkey` in the systemd wrapper below, with the configured owner
principal. Capture its 30-minute output in an owner-only file; enter the code at
`https://renoa.live` → “Pair this browser.” For a phone or another browser with a
passkey provider, use `bootstrap-passkey` and “Set up a passkey on this device.”
The two codes authorize different operations and cannot substitute for each other.
Do not put bootstrap tokens in URLs, Git, logs or chat. Each browser signs in once;
the `__Host-renoa_session` cookie is Secure, HTTP-only, same-site and remembered
for 180 days, renewed after half that lifetime during use. The server stores only
its hash. Ordinary restarts and source-IP changes do not invalidate it. A revoked,
expired or deleted cookie requires another pairing code or a passkey sign-in. The existing Slack/Telegram
credentials are independent and require no new enrollment for this panel.

To revoke all remembered browser sessions and existing pairing codes for the owner
through trusted local administration, run `renoa-coordinator revoke-browser-logins <renoa-home>
<principal-uuid>` as the identity store's OS owner using the same systemd wrapper
as enrollment. Revocation includes unused codes and commits atomically with
session removal; fresh codes can be issued afterward. Other owners are unaffected.
The panel's sign-out revokes only its current browser. Neither
operation revokes native devices, an already-open RCP WebSocket, or an already
issued transport ticket; unused tickets expire after 60 seconds.

Verify the public shell and login prompt, anonymous inventory rejection, initial
enrollment, refresh/restart without another ceremony, logout rejection, and the
real Host UUID/counts. Network/storage failures must show a stale view and retry,
not become a successful empty inventory or an invalid-password screen. Replacing
the machine requires restoring both Host state/credentials and identity state,
and retaining the passkey origin; a DNS name alone does not preserve the system.

## Signed-in apps

An app signs in with a passkey and a key generated on the device (see
`docs/identity-v0.md`, "App sign-in and device keys"). This release moves RCP to
binding version 14 and the coordinator database to schema 13, so the
coordinator, node, Pi node, and every surface must be upgraded together. Back
up the coordinator database with SQLite's backup API first: schema 13 adds the
`device_keys` and `device_sign_ins` tables (and the stop records described
below), existing devices keep working
unchanged as bearer-only devices, and a pre-upgrade binary cannot open schema 13.

Android asks the relying party before it offers an app a passkey, and an
assertion made by an app carries its own origin. To trust an app, copy
`renoa-android-apps.example.json` to
`/home/renoa/.renoa/config/android-apps.json`, owned by `renoa` (the
account the coordinator runs as, which cannot read the root-only `/etc/renoa`)
with mode `0600`. Replace the package name and list the SHA-256 fingerprint of
every certificate the app is signed with (`keytool -list -v -keystore
<keystore>`; a debug and a release build differ), then point the coordinator at
it with a drop-in so the packaged unit stays unchanged:

```sh
install -m 0600 -o renoa -g renoa \
  renoa-android-apps.example.json /home/renoa/.renoa/config/android-apps.json
# edit the package name and fingerprints in that file, then:
systemctl edit renoa-coordinator.service
# [Service]
# Environment=RENOA_ANDROID_APPS_FILE=/home/renoa/.renoa/config/android-apps.json
systemctl restart renoa-coordinator.service
```

The file holds public data. An invalid or unreadable file stops the coordinator
at startup with the entry or error that is wrong; unset trusts no app. The tunnel's catch-all rule
already sends `/.well-known/assetlinks.json` to the coordinator. Check it after
the restart with
`curl -s https://renoa.live/.well-known/assetlinks.json`: it must list the
package, every fingerprint, and both `handle_all_urls` and `get_login_creds`. An owner without a passkey that reaches the phone
creates one with `renoa-coordinator bootstrap-passkey` and enters the token in
the app's first sign-in; the token is single-use and 30 minutes long.

An owner revokes a signed-in app from another app or the Control Room
(`revoke_device`). The operator can still revoke any device through
`Coordinator::revoke_device`; revocation ends the device's open connections and
rejects its next one.

## RCP execution node

The node executes RCP tasks with the shared Host's agents. It runs as the Host
account against `/home/renoa/.renoa`, the same installation root as
`renoa-host` and the Discord surface, so an agent keeps its
plugins, credentials, and workspace whichever surface reaches it.

Build and install the binary:

```sh
cargo build --locked --release -p renoa-node --bin renoa-node
install -m 0755 target/release/renoa-node /usr/local/bin/renoa-node
```

Create `/home/renoa/.renoa/config/node.json` owned by `renoa` with mode
`0600`. It is local Host configuration, not RCP wire data. Its model and adapter
settings must match the Host's other services:

```json
{
  "schemaVersion": 5,
  "endpoint": "wss://renoa.live/connect",
  "automationCredentials": "/home/renoa/.renoa/credentials/automations-rcp-device.json",
  "model": {
    "bridge": "/opt/renoa/adapters/model-provider-node/dist/src/main.js",
    "credentialStore": "/home/renoa/.renoa/credentials/models.sqlite3",
    "providers": ["opencode-go"],
    "defaultProvider": "opencode-go",
    "defaultModel": "<model-id>",
    "defaultReasoning": "high"
  },
  "adapters": {
    "mcp": "/opt/renoa/adapters/mcp-client-node/dist/src/main.js",
    "mcpRegistry": "/opt/renoa/adapters/mcp-registry-node/dist/src/main.js",
    "sharedPluginRegistry": "http://127.0.0.1:7820/",
    "oauthRelay": {
      "origin": "https://renoa.live",
      "credentials": "/home/renoa/.renoa/credentials/oauth-relay-device"
    }
  }
}
```

Every configured adapter and credential file must already exist at its
absolute path. Omit any optional adapter field that this Host does not use.
`defaultReasoning` is optional: it is the reasoning level a new session starts
with and the one the Control Room offers when the owner creates an agent; omit
it to take the model's own default.

An optional `siteGateway` turns on the site gateway, which serves the static
sites agents publish with `site_manage` and reverse-proxies the supervised live
apps agents start with `app_manage`:

```json
  "siteGateway": {
    "listen": "127.0.0.1:7840",
    "origin": "https://<vps-magic-dns-name>:8445"
  }
```

The node binds `listen` before it connects and refuses to start when it cannot,
or when the address is not loopback: the gateway asks no one to sign in, so it
is reached only through the owner's tailnet. Serve nothing that signs the owner
in to Renoa on the same tailnet hostname: cookies are not kept apart by port,
so a site's scripts could then reach it. `origin` is the bare origin the
owner's devices open, and every site link an agent writes is under it. Put one
Tailscale Serve entry in front of the gateway, once, as root:

```sh
tailscale serve --bg --yes --https=8445 http://127.0.0.1:7840
```

Without HTTPS certificates on the tailnet, use `--http=8084` and an `http://`
origin instead. Never run `tailscale serve` or `tailscale funnel` as `renoa`,
and never make `renoa` the Tailscale operator: an agent could then publish to
the internet. Each static site is served from its snapshot under `state/sites/`
at `<origin>/sites/<name>/`; a site whose files link from the root (`/assets/…`)
must be built with relative paths (Vite: `base: './'`). Each live app is
served at `<origin>/apps/<name>/` and receives `$PORT` (`127.0.0.1`-only),
`$BASE_PATH` (`/apps/<name>`), and `HOST=127.0.0.1` (`BIND`, `HOSTNAME`) in a
`bwrap` + `slirp4netns` sandbox supervised by `systemd-run --user` (install
`bubblewrap`, `slirp4netns`, and Python 3.12 or later on the host and run
`loginctl enable-linger renoa` once so user units survive `renoa-node`
restarts). `deploy/renoa-node.service` orders the node after `user@299.service`,
the `renoa` user's manager on the VPS (uid 299); change the uid there for
another service user. Without `siteGateway`,
`site_manage` and `app_manage` refuse and tell the agent the gateway is off.

The node also answers the owner's Host control (the Control Room's calls under
`/v1/host`, relayed by the coordinator over this same link). It says so when it
connects, and no other configuration is involved: the owner is the principal the
node was enrolled for.

There is no target list. The node advertises every agent in its Host as the
target `agent:<agent-uuid>` and polls the Host every five seconds, so an agent
created in the Control Room becomes available without a restart. Each task
runs in its agent's own Host workspace and receives its own Host session the
first time it executes; the node ledger (`state/node.sqlite3`) records that
session for the task's later commands. A recorded task whose target no longer
names an agent workspace refuses startup. A task whose agent was removed fails
its next command instead of stopping the node.

Schema 5 added the required `automationCredentials`; schema 4 removed `targets`;
schema 3 had removed each target's `sessionId`. A document of an earlier schema
is refused and names what changed.

The node runs the Host's automation schedule; one process at a time owns it,
through `state/.automations.lock`. Each due run becomes a command, under the
run's identity, submitted through a second RCP link: a surface named
`automations`, enrolled for the Host's owner and named by
`automationCredentials`. An automation its own agent created in a conversation
runs in that conversation's task, so its Discord channel shows the run and its
result. Any other automation runs in a task of its own, whose identity is the
automation's. The result is also recorded on the run for `automation_results`
and the Control Room, with a status: succeeded, failed, or skipped. A recurring
run more than half its period late is skipped without executing, and the node
logs `automation_skipped`. A run stays admitted until its result is recorded,
so a restart submits the same command again and the coordinator keeps one
copy. A busy Host catalog does not stop the schedule: the node logs
`automation_schedule_unavailable` and asks again a second later. No
scheduler failure ends the node or its turns. From five other Host failures
in a row the schedule is failing: the node logs `automation_schedule_failing`
at error level, writes no heartbeat, and asks again after a wait that doubles
to a minute; the first tick that goes well logs
`automation_schedule_recovered` and writes the heartbeat again. One
automation whose row cannot be read is skipped and logged as
`automation_unschedulable`, at most every ten minutes. While the node owns
the schedule and it is not failing, it writes a heartbeat every 30 seconds,
which Host inspection reports as `automation_scheduler.heartbeat_ms`. Neither
`renoa-deploy health` nor the Control Room reads the heartbeat's age, so a
failing scheduler shows only in the node's log and as a heartbeat that stops
advancing in Host inspection.

On the coordinator host, create the node identity for its owning principal, the
only principal that may open new tasks on the node, and exchange the
five-minute enrollment token once:

```sh
install -d -m 0700 -o renoa -g renoa /run/renoa
umask 077
sudo -u renoa /usr/local/bin/renoa-coordinator enroll-node \
  /home/renoa/.renoa <node-uuid> <owner-principal-uuid> > /run/renoa/node-enrollment.json
chown renoa: /run/renoa/node-enrollment.json
sudo -u renoa /usr/local/bin/renoa-node enroll \
  wss://renoa.live/connect \
  /run/renoa/node-enrollment.json \
  /home/renoa/.renoa/credentials/node-device.json
rm /run/renoa/node-enrollment.json
```

The output credential file is created as mode `0600` and is never overwritten.
The command prints only `{"status":"enrolled"}`. Enroll the automation surface
for the same owner the same way:

```sh
install -d -m 0700 -o renoa -g renoa /run/renoa
umask 077
sudo -u renoa /usr/local/bin/renoa-coordinator enroll-surface \
  /home/renoa/.renoa <owner-principal-uuid> automations > /run/renoa/automations-enrollment.json
chown renoa: /run/renoa/automations-enrollment.json
sudo -u renoa /usr/local/bin/renoa-node enroll \
  wss://renoa.live/connect \
  /run/renoa/automations-enrollment.json \
  /home/renoa/.renoa/credentials/automations-rcp-device.json
rm /run/renoa/automations-enrollment.json
```

Then install the unit:

```sh
cp deploy/renoa-node.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now renoa-node.service
journalctl -u renoa-node.service -f -o cat
```

The unit passes the config and device secret through systemd credentials, whose
runtime directory is available as `%d`, and grants writes only to the Host
root. Node/V8 needs writable executable memory, so `MemoryDenyWriteExecute`
remains off. Network loss is retried internally with bounded exponential
backoff; systemd restarts only fatal process exits.

Before node config schema 5, `renoa-host.service` ran the schedule; releases no
longer ship it. Before installing such a release, stop and remove that unit so
the node can take the schedule, enroll the automation surface as above, and
move `node.json` to schema 5:

```sh
systemctl disable --now renoa-host.service
rm /etc/systemd/system/renoa-host.service
systemctl daemon-reload
```

## Arcee Telegram surface

Build and install the service binary:

```sh
cargo build --locked --release -p renoa-telegram
install -m 0755 target/release/renoa-telegram /usr/local/bin/renoa-telegram
```

Install `ripgrep` on the runtime host. Renoa uses `rg` for deterministic skill
and workspace discovery; the service fails clearly instead of silently changing
that behavior when it is unavailable. On Debian:

```sh
apt-get install ripgrep
```

Create a dedicated unprivileged account and workspace. Do not add this account
to `sudo`, `docker`, or service-management groups.

```sh
useradd --system --home-dir /var/lib/renoa-telegram \
  --shell /usr/sbin/nologin renoa
install -d -m 0700 -o renoa -g renoa /srv/renoa/arcee
install -d -m 0700 -o root -g root /etc/renoa
```

Place the BotFather token in `/etc/renoa/telegram-bot-token`, owned by root with
mode `0600`. Put the remaining explicit settings in
`/etc/renoa/telegram.env`; that file must not contain the bot token:

```text
RENOA_TELEGRAM_ALLOWED_USER_ID=123456789
RENOA_TELEGRAM_AGENT_ID=<provisioned-agent-uuid>
RENOA_TELEGRAM_IPV4_ONLY=1
RENOA_MODEL_BRIDGE=/opt/renoa/adapters/model-provider-node/dist/src/main.js
RENOA_MODEL_AUTH_STORE=/var/lib/renoa-telegram/model-auth.sqlite
RENOA_MODEL_PROVIDER=opencode-go
RENOA_MODEL=your-model-id
RENOA_MODEL_REASONING=high
RENOA_MCP_ADAPTER=/opt/renoa/adapters/mcp-client-node/dist/src/main.js
TZ=Asia/Kolkata
```

The model credential store and compiled Node adapter must already exist at
those paths. The adapter tree must be readable by `renoa`; the credential
store must be owned by and writable only to that account so OAuth refresh can
rotate safely. `RENOA_TELEGRAM_AGENT_ID` is required and names the provisioned
agent Arcee executes: the `id` that the shared Host's provision command
printed. Without it the unit restart-loops at startup. The Telegram surface
store binds that agent and refuses an older surface schema by name, so after a
Host cutover delete `/var/lib/renoa-telegram/surfaces/telegram/` (the model
credential store outside it is not derived and must survive) and pair the bot
again. `TZ` selects the local clock Arcee sees on each turn and may be
changed to any valid IANA time-zone name. Optional MCP adapter and shared
registry settings use the same environment names documented in
[`renoa-telegram`](../crates/renoa-telegram/README.md).

Give the Telegram Host its own Node identity for callback-relay management.
This identity grants no task access and is not shared with `renoa-node`. Create
and consume the short-lived enrollment without printing either secret:

```sh
install -d -m 0700 -o root -g root /run/renoa
umask 077
sudo -u renoa /usr/local/bin/renoa-coordinator enroll-node \
  /home/renoa/.renoa <oauth-relay-node-uuid> <owner-principal-uuid> \
  > /run/renoa/arcee-oauth-relay-enrollment.json
/usr/local/bin/renoa-node enroll \
  wss://renoa.live/connect \
  /run/renoa/arcee-oauth-relay-enrollment.json \
  /etc/renoa/arcee-oauth-relay-device
rm /run/renoa/arcee-oauth-relay-enrollment.json
```

The unit supplies that file through systemd credentials and pins the relay
origin to `https://renoa.live`. When an MCP requires OAuth, Arcee sends a
permanent Telegram message with a provider-login button; the temporary thinking
draft contains no URL. The callback lands at the public origin, while PKCE state
and tokens stay in `/var/lib/renoa-telegram`. If an MCP needs an API token or
pre-registered OAuth client, Arcee instead sends a permanent encrypted setup
link. The coordinator sees only ciphertext; the plaintext is stored by Arcee's
Host before the MCP connection is published.

Install the unit and start it:

```sh
cp deploy/renoa-telegram.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now renoa-telegram.service
journalctl -u renoa-telegram.service -f -o cat
```

The unit gives Arcee a writable private state directory and dedicated workspace,
outbound network access, and a private temporary directory. The rest of the
host filesystem is read-only, Linux capabilities are removed, and the service
account cannot use privileged service or Docker control. Node/V8 requires
writable executable memory, so `MemoryDenyWriteExecute` is deliberately absent.
This is the first operational boundary, not the final Renoa permission model.

## RCP coordinator

Build the Linux binary with the workspace's locked dependencies:

```sh
cargo build --locked --release -p renoa-control --bin renoa-coordinator
```

Install `target/release/renoa-coordinator` at
`/usr/local/bin/renoa-coordinator`, copy `renoa-coordinator.service` to
`/etc/systemd/system/`, then enable the service:

```sh
systemctl daemon-reload
systemctl enable --now renoa-coordinator.service
```

Expose the loopback listener on a private tailnet HTTPS port:

```sh
tailscale serve --bg --yes --https=8443 http://127.0.0.1:7818
```

RCP peers then connect to:

```text
wss://<vps-magic-dns-name>:8443/connect
```

If tailnet certificate issuance is temporarily unavailable, a private HTTP
Serve endpoint can prove continuity without exposing a public port:

```sh
tailscale serve --bg --yes --http=8081 http://127.0.0.1:7818
```

Peers then use `ws://<vps-magic-dns-name>:8081/connect`. Tailscale still
encrypts the network path, but browser secure-context rules may require WSS;
the HTTP endpoint is a temporary fallback, not the target deployment.

Verify both layers independently:

```sh
systemctl status renoa-coordinator.service
tailscale serve status
```

Coordinator schema 13 also adds the table of recorded stops and a view that
decides whether a command has settled. Opening an older database creates both and
leaves its rows alone. RCP binding version 14 adds the status in the task
directory, stopping a command, and live text from a running turn, besides the
device-key sign-in and device operations described above, so the
coordinator, node, Pi node, and every surface must be upgraded together; a
peer still on version 13 is refused at authentication.

### Push wakes

Coordinator schema 14 adds the `push_tokens` and `push_wakes` tables; opening
an older database creates them and leaves its rows alone, and a pre-upgrade
binary cannot open schema 14. RCP binding version 15 adds push-token
registration and each task's `throughSequence` in the task directory, so the
coordinator, node, Pi node, Android app and every surface must be upgraded
together; a peer still on version 14 is refused at authentication.

Coordinator schema 15 gives each wake row the generation of its latest ring and
adds `push_wake_requests`, the wake identities nodes sent in the last day;
opening a schema 14 database adds both and rings none of its stored wakes, and
a pre-upgrade binary cannot open schema 15. RCP binding version 16 adds a
node's `request_wake`, so the coordinator, node, Pi node, Android app and every
surface must again be upgraded together; a peer still on version 15 is refused
at authentication.

Coordinator schema 16 adds `notice_keys` and `setup_notices`, which hold only
device keys and sealed ciphertext; opening a schema 15 database creates them,
and a pre-upgrade binary cannot open schema 16. RCP binding version 17 adds the
setup notice frames, so the coordinator, node, Pi node, Android app and every
surface must again be upgraded together; a peer still on version 16 is refused
at authentication. A setup link for a command from any surface but Discord
reaches only an app that registered a notice key, so until the Android app does,
such a link stops its turn: release the app with this version.

RCP binding version 18 adds text input's `attachments`, so the coordinator, node,
Pi node, Android app and every surface must again be upgraded together; a peer
still on version 17 is refused at authentication. The node keeps uploads under
`state/uploads` in the Renoa home; nothing removes them yet.

Coordinator schema 17 adds `share_tickets`, which holds only the digests of
one-time links to shared files, until each is used or, once expired, the next
is issued; opening a schema 16
database creates it, and a pre-upgrade binary cannot open schema 17. Its
`share_link` request is a compatible addition to RCP binding 18, so an app that
does not send it needs no upgrade. `/s/{share}` serves a shared file to a browser
signed in to the Host.

RCP binding version 19 adds the ephemeral `activity` live frame variant and the
optional `activity` field on `tool_started`, so the coordinator, node, Pi node,
Android app and every surface must upgrade together; a peer still on version 18
is refused at authentication.

Without a service account push is off: apps still register tokens, owed wakes
are dropped, and the coordinator logs `push_disabled` once. Turning it on later
needs no app change. Provisioning is manual and outside the repository:

1. In the Firebase console, create a project (or add Firebase to a Google Cloud
   project) and check that the Firebase Cloud Messaging API is enabled under
   Project settings, Cloud Messaging.
2. Register the Android app with its package name and the SHA-1 and SHA-256 of
   every certificate it is signed with (`keytool -list -v -keystore
   <keystore>`; a debug and a release certificate differ, and the same
   certificate's hash forms the passkey origin `android:apk-key-hash:...`).
   Download its `google-services.json` and keep it out of the public
   repository; the app build reads it from outside the checkout, by default
   from `~/.config/renoa/google-services.json` (`clients/android/README.md`).
3. Under Project settings, Service accounts, generate a private key for a
   service account that may send FCM messages (the Firebase Admin SDK account
   does). Install the downloaded JSON file root-only on the VPS:

   ```sh
   install -m 0600 -o root -g root <downloaded-key>.json /etc/renoa/fcm-service-account.json
   ```

4. Hand it to the coordinator with a drop-in, so the packaged unit, which must
   start before any key exists, stays unchanged:

   ```sh
   systemctl edit renoa-coordinator.service
   # [Service]
   # LoadCredential=fcm-service-account:/etc/renoa/fcm-service-account.json
   # Environment=RENOA_FCM_SERVICE_ACCOUNT_FILE=%d/fcm-service-account
   systemctl restart renoa-coordinator.service
   ```

The unit already allows `AF_INET` and `AF_INET6`, which the requests to
`oauth2.googleapis.com` and `fcm.googleapis.com` need. The key file must be a
regular file of at most 16 KiB that neither group nor other users can read,
unless systemd supplied it in `CREDENTIALS_DIRECTORY`; a missing, readable or
malformed file stops `serve` at startup with the reason, never the key. The
key never enters the database, the journal, the logs or any `Debug` output, and
no request to Google carries a task, principal, agent or text. Check the
journal after a reply for `push_wake_sent`, and for `push_wake_failed` with
`SENDER_ID_MISMATCH` (a token from another project) or a rejected service
account (a revoked or wrong key; after a rejection the token endpoint is asked
again at most once a minute, and after it fails on its side at most once a
second). A `push_wake_failed` with a `retry_after_ms`, such as a rejected
service account or an FCM outage that outlasted a send's retries, says nothing
about the device: it stays owed and is sent again after that delay, which
doubles from two seconds up to ten minutes until a send is delivered or the
device registers another token; a lasting fault is logged with each retry,
every ten minutes per device once the delay reaches its cap. A
`push_token_dropped` warning names a device whose token FCM called dead, which
it does only with `UNREGISTERED` or a `BadRequest` violation on
`message.token`; its `deleted` field is false when the device had already
registered another token, and null when the deletion failed. That device is not
woken until it registers a new one. A `push_dispatcher_failed` error means the
dispatcher stopped and is started again after `restart_after_ms`: a second
after the first failure, doubling with each of its `consecutive_failures` up to
a minute.

### Public RCP route

Install `cloudflared` from Cloudflare's signed package repository. Create a
remotely managed tunnel whose public hostname is `renoa.live` and whose service
is `http://127.0.0.1:7818`. Its ingress configuration must end with a catch-all
`http_status:404` rule. The coordinator remains unreachable on a public TCP
port; the tunnel connector initiates the network connection from the VPS.

Store the tunnel token—not an RCP device credential—at
`/etc/renoa/cloudflare-tunnel-token`, owned by root with mode `0600`. Install the
unit and start the connector:

```sh
cp deploy/renoa-cloudflared.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now renoa-cloudflared.service
```

The Cloudflare DNS zone needs one proxied CNAME at the apex:

```text
renoa.live -> <tunnel-id>.cfargotunnel.com
```

RCP peers then connect to `wss://renoa.live/connect`. Verify the origin and the
connector separately before enrolling a device:

```sh
systemctl status renoa-coordinator.service
systemctl status renoa-cloudflared.service
journalctl -u renoa-cloudflared.service -n 50 -o cat
```

The tunnel token authorizes only this connector. RCP devices still authenticate
independently inside the WebSocket protocol, and provider, MCP, and tool secrets
remain on their execution Host.

The coordinator runs as the Host OS account and uses the same private Renoa home.
Create that home with mode `0700`; the service umask keeps SQLite journals
owner-only. Run local bootstrap commands as that account:

```sh
sudo -u renoa /usr/local/bin/renoa-coordinator enroll-surface \
  /home/renoa/.renoa <principal-uuid> <surface-name>
```

Its JSON output contains a single-use secret that expires after five minutes.
Create the first browser passkey bootstrap through the same local boundary:

```sh
sudo -u renoa /usr/local/bin/renoa-coordinator bootstrap-passkey \
  /home/renoa/.renoa <principal-uuid>
```

The browser bootstrap has a 30-minute window for first-time setup and is consumed
when a registration ceremony starts. That token is entered only into the same-origin browser passkey
registration flow. The service unit pins the WebAuthn relying party to
`renoa.live` and its exact `https://renoa.live` origin.

For direct browser pairing, run the same command with `pair-browser` instead of
`bootstrap-passkey`. Pairing requires existing, migrated identity storage. A code
admits one browser; a retry from that same page can recover a lost response without
creating another login. Keep the page open when retrying. Revoked/logged-out sessions
cannot be restored by replaying their pairing code.

Use the same OS account to enroll the execution node and create its task binding:

```sh
sudo -u renoa /usr/local/bin/renoa-coordinator enroll-node \
  /home/renoa/.renoa <node-uuid> <owner-principal-uuid>

sudo -u renoa /usr/local/bin/renoa-coordinator create-task \
  /home/renoa/.renoa \
  <task-uuid> <principal-uuid> <node-uuid> <target>
```

Enrollment output is secret. Capture it directly into an owner-only file and
exchange it immediately. These local commands do not create a remote
administration protocol.

## Current proof status

The dated paragraphs below are deployment receipts, not declarations of the wire
version compiled by the current checkout. Current code requires RCP JSON/WebSocket
binding version 19; the recorded version-8 proof establishes only the deployment
state observed on 2026-09-01.

On 2026-09-01, `renoa.live` resolved through public recursive DNS and served a
valid Cloudflare-managed certificate. The remotely managed `renoa-control`
tunnel routes only that hostname to `http://127.0.0.1:7818`, followed by a 404
catch-all. The coordinator and registry still expose no public listener.

Coordinator binary
`bbb3dfe19eb4a63750f42cf03c84a7625e948aaa516bf6d4ad727dae335a58b4`
was deployed with the hardened connection limits documented in
[`rcp-json-ws-v0.md`](../docs/rcp-json-ws-v0.md). A disposable surface enrolled,
authenticated as RCP binding version 8, and completed `list_tasks` through
`wss://renoa.live/connect`. Its plaintext credential was neither printed nor
saved; the coordinator retained only the unusable digest after the client
exited.

The same public origin then carried a complete Rust Host proof. Alpha used
OpenCode Go with GLM-5.3-Flash to call `read_file` on a unique local value and
completed at task cursor 6. A separately enrolled second surface replayed the
exact first turn, submitted the next command into the same Host session, and
completed at cursor 11. The first surface reauthenticated with its own
credential and replayed that exact five-event continuation from cursor 6. All
three one-time enrollments were consumed, credentials remained process-local,
and the private disposable runner directory was removed after success.

The production node binary
`ccb0b30aef70feeb082349c191391e8a2e53b65f3c65427a43ba721034c02f06`
then replaced the disposable runner under `renoa-node.service`. It runs as its
own unprivileged account and scored `1.5 OK` under `systemd-analyze security`.
Surface A completed a real Alpha `read_file` turn at cursor 6. After a clean
service restart, independently enrolled Surface B replayed all seven existing
records, continued the same durable Host session without repeating the tool,
and completed at cursor 11. Surface A then reattached from cursor 6 and received
exactly the five-record suffix. The two disposable surface credentials and
their local cursor stores were deleted; the service's owner-protected node
credential and durable session remain deployed.

On 2026-08-12, coordinator binary
`3918d12d6ee2f40307b3a7177227e243d2add2afdec67144ee8d31cf9d8cb557`
was deployed. A trusted bootstrap created a fresh principal, Pi node, and task.
The Mac node used Pi SDK, SuperGrok, and `grok-4.5` to read and edit one confined
workspace file. The attached TypeScript surface disconnected immediately after
command admission and reconnected only after the node had durably published its
terminal event. It received a contiguous 13-event task history, 12 events by
replay, one command admission, and one completed terminal. The coordinator
remained loopback-only, and the proof used the tailnet-only port above.

## Shared Host schema readers

The Arcee preset is now `renoa.personal.arcee.v7` and the app preset
`renoa.app.v9`; the Host no longer creates agents from an earlier Arcee or app
preset id. Existing agents keep their own snapshot until the owner runs
`renoa-host <config> move-to-preset <agent-id> <preset-id>` for each one. An
Android build that still sends `renoa.app.v8` gets "unknown preset" when it makes
an agent, so the app and the Host ship together.

This release puts `memory_note`, `memory_recall`, `memory_zoom` and
`agent_documents` in an agent's own tool list for a turn that talks to a person,
and their descriptions now send
everything worth knowing next time to the notebook, keeping only facts unlikely
to change soon in `USER.md`. An existing agent's stored prompt still draws the
older line until it moves. `renoa.app.v4` began compacting an app agent's chat at
457,000 input tokens down to 40,000; under `renoa.app.v3` it compacted only near
the model's own limit. `renoa.app.v5` asks for replies sized to the message instead
of always short, and for a check of the agent's tools before it
says it cannot do something. `renoa.app.v6` compacts the chat at 150,000 input
tokens, Anthropic's default trigger for server-side compaction, instead of
457,000. `renoa.app.v7` compacts it at 400,000 down to 40,000. `renoa.app.v8` and `renoa.personal.arcee.v6` compact at 400,000 down to 128,000 (allowing checkpoints up to 32,000 tokens). `renoa.app.v9` and `renoa.personal.arcee.v7` keep that compaction policy and add one plain-sentence progress note at real turning points. After the new Host passes its health checks, move
each app agent and each Arcee agent:

```sh
renoa-host <config> move-to-preset <agent-id> renoa.app.v9
renoa-host <config> move-to-preset <agent-id> renoa.personal.arcee.v7
```

Build all readers of the shared Host schema together:

```sh
cargo build --release -p renoa-local -p renoa-slack -p renoa-telegram --bin renoa-host --bin renoa-slack --bin renoa-telegram
pnpm --dir adapters/model-provider-node build
```

Stop the node, Slack and Telegram services and back up the consistent Host data
root before the new Host brings it to schema 45. Install the new binaries
atomically and replace the model adapter's built `dist` files. Do not resume an
older reader against the upgraded database. Keep the matching database snapshot and binaries
inside the single previous-release backup. Any owner-requested recovery must
use that matching set; do not restore binaries automatically or retain older sets.

## Shared Agent Plugin registry

The registry is not a remote Host or an Agent runtime. It stores only immutable
package archives and their ordered revisions. Credentials, MCP connections and
their agent bindings, workspaces, and sessions remain on each Host.

Build its Linux binary from the locked workspace:

```sh
cargo build --locked --release -p renoa-registry --bin renoa-registry
```

Install `target/release/renoa-registry` at
`/usr/local/bin/renoa-registry`, copy `renoa-registry.service` to
`/etc/systemd/system/`, and enable it. `serve` takes a Renoa home and keeps its
store in that home's `state/registry`; it creates no other directory there:

```sh
systemctl daemon-reload
systemctl enable --now renoa-registry.service
```

Expose only its loopback listener to the private tailnet. Use private HTTPS when
certificate issuance works:

```sh
tailscale serve --bg --yes --https=8444 http://127.0.0.1:7820
```

The current private HTTP fallback is:

```sh
tailscale serve --bg --yes --http=8082 http://127.0.0.1:7820
```

The registry v1 intentionally has no second application login. Tailnet
membership and ACLs are its first deployment boundary, so do not expose this
port through Funnel or a public reverse proxy. Verify service and route before
configuring a Host:

```sh
systemctl status renoa-registry.service
tailscale serve status
curl --fail --show-error http://<vps-magic-dns-name>:8082/v1/status
```

Then add the origin—not `/v1`—to every trusted Host process. `renoa-agent
plugins sync` assembles the full ACP launch configuration from the environment,
so it needs the Host data root, the provider settings, and the provisioned
agent id alongside the registry origin:

```sh
export RENOA_HOME=/var/lib/renoa-telegram
export RENOA_MODEL_BRIDGE=/opt/renoa/adapters/model-provider-node/dist/src/main.js
export RENOA_MODEL_AUTH_STORE=/var/lib/renoa-telegram/model-auth.sqlite
export RENOA_MODEL_PROVIDER=opencode-go
export RENOA_MODEL=your-model-id
export RENOA_AGENT_ID=<provisioned-agent-uuid>
export RENOA_SHARED_PLUGIN_REGISTRY='http://<vps-magic-dns-name>:8082/'
renoa-agent plugins sync
```

`RENOA_AGENT_ID` is the same provisioned agent id the Telegram service runs.
Run the command as the account that owns the Host data directory; it fails
closed when any required setting above is absent.

The sync command's JSON reports local publications, downloads, and the durable
applied revision. The first successful response binds that Host data directory
to the registry's stable UUID. Changing the URL is safe when it routes to the
same registry state; pointing it at another registry fails closed.

On 2026-08-31, registry binary
`384752de4a643b6f6da0ae66828a45bcfb50cf816f07ebcd5ed167fd16dee9e2`
was built with Rust 1.95 on Debian Bookworm and deployed beside the existing
coordinator. The service remained IPv4-loopback-only on port `7820`; Tailscale
Serve exposed the tailnet-only HTTP fallback on port `8082`. A forced service
restart preserved the registry identity and empty revision log before its first
Host sync. The existing laptop Host then published eight immutable package
revisions; a fresh second Host pulled all eight over the tailnet and durably
advanced to revision `8`. The hardened systemd unit scored `1.3 OK` under
`systemd-analyze security` on that host.

## Loopback ops bridge for cloud sessions (`renoa-ops`)

`deploy/renoa-ops` exposes a strictly allowlisted loopback HTTP API on
`127.0.0.1:7845` for deploying published releases (`POST /v1/deploy` + async
status polling), checking service/Host/browse health (`GET /v1/status`),
reading `journalctl` logs (`GET /v1/logs`), restarting allowlisted Renoa units
(`POST /v1/restart`), and triggering `browse update` (`POST /v1/browse/update`).
It never executes arbitrary shell commands and refuses non-loopback bind
addresses.

Install it on the VPS:

```sh
sudo install -D -o root -g root -m 0755 deploy/renoa-ops /usr/local/sbin/renoa-ops
sudo install -D -o root -g root -m 0644 deploy/renoa-ops.service /etc/systemd/system/renoa-ops.service
sudo sh -c 'umask 077 && openssl rand -hex 32 > /etc/renoa/ops-token'
sudo systemctl daemon-reload
sudo systemctl enable --now renoa-ops.service
curl -fsS http://127.0.0.1:7845/healthz
```

Then publish `ops.renoa.live` -> `http://127.0.0.1:7845` in the existing
Cloudflare Tunnel (`renoa-cloudflared.service`), and add the token as an
Antigravity Remote Agents **Network Secret** (Allowed hosts: `ops.renoa.live`,
Auth format: `Bearer`, Placeholder env var: `RENOA_OPS_TOKEN`) so the outbound
proxy swaps the placeholder for the real secret only on requests to
`ops.renoa.live` without exposing it inside the cloud container. Repository
setup lives in `.agents/environment.json`, `.agents/setup.sh`, and
`.agents/skills/vps-ops/SKILL.md`.
