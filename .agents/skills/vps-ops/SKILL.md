---
name: vps-ops
description: Deploy releases, check live service health, read journalctl logs, restart allowlisted Renoa units, and update renoa.browse on the Renoa VPS from cloud Remote Agent sessions via the authenticated HTTPS ops bridge (https://ops.renoa.live). Use whenever deploying or inspecting the live Renoa VPS without local SSH access.
---

# Renoa VPS Ops Bridge (`https://ops.renoa.live`)

Use this skill from Antigravity Remote Agent cloud sessions where the `ops.renoa.live` **Network Secret** is configured.

## How auth works

Antigravity Network Secrets exposes a **fake placeholder** in `$RENOA_OPS_TOKEN` inside the cloud environment. Pass `-H "Authorization: Bearer $RENOA_OPS_TOKEN"` on requests to `https://ops.renoa.live` — Google's outbound proxy swaps in the real secret on the wire only for `ops.renoa.live`. Never print `$RENOA_OPS_TOKEN` or send it to any other host.

If a request returns `401 Unauthorized` (or `$RENOA_OPS_TOKEN` is unset), tell the user to check the **Network Secret** under **Project Settings → Environment → Network secrets**:
- Allowed hosts: `ops.renoa.live`
- Auth format: `Bearer`
- Placeholder env var: `RENOA_OPS_TOKEN`

## Endpoints

Base URL: `https://ops.renoa.live` (override with `$RENOA_OPS_URL` only if explicitly instructed).

### 1. Check live VPS status (release, systemd units, Host agents, browse, disk/load)

```bash
curl -fsS -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  https://ops.renoa.live/v1/status
```

### 2. Cut a release and deploy (`vX.Y.Z`, including Android in-app update)

Pushing a `vX.Y.Z` tag triggers `.github/workflows/release.yml`, which builds the VPS archive, Linux `.deb`, and release-signed Android APK + `android.json` in parallel and publishes one atomic GitHub Release with unified `SHA256SUMS`. Wait for the Release workflow to complete before calling `/v1/deploy`:

```bash
# 1. Tag main and push (triggers Release workflow: server + Linux .deb + signed Android APK)
git tag v0.56.0 && git push origin v0.56.0

# 2. Wait for the Release workflow run to finish
gh run list --workflow=release.yml --limit 1
gh run watch <run-id>

# 3. Start async VPS deploy (returns 202 Accepted with job_id; idempotent for same tag)
#    renoa-deploy also places renoa-X.Y.Z.apk + android.json at https://renoa.live/app/android.json
job_id=$(curl -fsS -X POST \
  -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"tag":"v0.56.0"}' \
  https://ops.renoa.live/v1/deploy | python3 -c 'import json,sys; print(json.load(sys.stdin)["job_id"])')

# 4. Poll job until completion (avoids Cloudflare 100s timeout during turn drain)
curl -fsS -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  "https://ops.renoa.live/v1/deploy/$job_id"

# 5. Confirm the Android app update endpoint serves the new version
curl -fsS https://renoa.live/app/android.json
```

Check the latest deploy job at any time with:

```bash
curl -fsS -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  https://ops.renoa.live/v1/deploy
```

### 3. Read service logs (`journalctl`)

Allowed units: `renoa-coordinator`, `renoa-registry`, `renoa-node`, `renoa-discord`, `renoa-cloudflared`, `renoa-cli-node`, `renoa-ops`.
`lines`: `1..500` (default `100`). Optional `since`: e.g. `15m`, `2h`, `1d`.

```bash
curl -fsS -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  'https://ops.renoa.live/v1/logs?unit=renoa-node&lines=100&since=30m'
```

### 4. Restart an allowlisted Renoa service

Restartable units: `renoa-coordinator`, `renoa-registry`, `renoa-node`, `renoa-discord`, `renoa-cli-node` (`renoa-cloudflared` and `renoa-ops` are intentionally refused so a remote agent cannot lock itself out).

```bash
curl -fsS -X POST \
  -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"unit":"renoa-node"}' \
  https://ops.renoa.live/v1/restart
```

### 5. Trigger immediate `renoa.browse` binary update

```bash
curl -fsS -X POST \
  -H "Authorization: Bearer $RENOA_OPS_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{}' \
  https://ops.renoa.live/v1/browse/update
```

## Monty Code Mode tests in cloud sessions

`.agents/setup.sh` stages the verified Monty `1.7.0` binary at `$HOME/.cache/renoa/monty/1.7.0/monty`. Export it when running real Monty tests:

```bash
export RENOA_TEST_MONTY_WORKER="$HOME/.cache/renoa/monty/1.7.0/monty"
```
