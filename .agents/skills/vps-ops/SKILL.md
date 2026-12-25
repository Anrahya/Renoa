---
name: vps-ops
description: Deploy releases, check live service health, read journalctl logs, restart allowlisted Renoa units, and update renoa.browse on the Renoa VPS from cloud Remote Agent sessions via the authenticated HTTPS ops bridge (https://ops.renoa.live). Use whenever deploying or inspecting the live Renoa VPS without local SSH access.
---

# Renoa VPS Ops Bridge (`https://ops.renoa.live`)

Use this skill from Antigravity Remote Agent cloud sessions (or anywhere HTTPS access to `ops.renoa.live` is configured via Antigravity **Network Secrets**).

## How auth works

Do **not** pass an `Authorization` header manually and never print or look for the token. Antigravity's outbound Network Secrets proxy automatically injects `Authorization: Bearer <token>` on HTTPS requests to `ops.renoa.live`.

If a request returns `401 Unauthorized`, tell the user to check the **Network Secret** for `ops.renoa.live` (Bearer token matching `/etc/renoa/ops-token` on the VPS) under **Project Settings → Environment → Network secrets**.

## Endpoints

Base URL: `https://ops.renoa.live` (override with `$RENOA_OPS_URL` only if explicitly instructed).

### 1. Check live VPS status (release, systemd units, Host agents, browse, disk/load)

```bash
curl -fsS https://ops.renoa.live/v1/status
```

### 2. Deploy a published GitHub release tag (`vX.Y.Z`)

Always wait for `.github/workflows/release.yml` to finish publishing the GitHub Release for `vX.Y.Z` first, then start the async deploy job and poll until `status` is `succeeded` or `failed`:

```bash
# Start deploy (returns 202 Accepted immediately with job_id; idempotent for same tag)
job_id=$(curl -fsS -X POST https://ops.renoa.live/v1/deploy \
  -H 'Content-Type: application/json' \
  -d '{"tag":"v0.55.0"}' | python3 -c 'import json,sys; print(json.load(sys.stdin)["job_id"])')

# Poll job until completion (avoids Cloudflare 100s timeout during turn drain)
curl -fsS "https://ops.renoa.live/v1/deploy/$job_id"
```

Check the latest deploy job at any time with:

```bash
curl -fsS https://ops.renoa.live/v1/deploy
```

### 3. Read service logs (`journalctl`)

Allowed units: `renoa-coordinator`, `renoa-registry`, `renoa-node`, `renoa-discord`, `renoa-cloudflared`, `renoa-cli-node`, `renoa-ops`.
`lines`: `1..500` (default `100`). Optional `since`: e.g. `15m`, `2h`, `1d`.

```bash
curl -fsS 'https://ops.renoa.live/v1/logs?unit=renoa-node&lines=100&since=30m'
```

### 4. Restart an allowlisted Renoa service

Restartable units: `renoa-coordinator`, `renoa-registry`, `renoa-node`, `renoa-discord`, `renoa-cli-node` (`renoa-cloudflared` and `renoa-ops` are intentionally refused so a remote agent cannot lock itself out).

```bash
curl -fsS -X POST https://ops.renoa.live/v1/restart \
  -H 'Content-Type: application/json' \
  -d '{"unit":"renoa-node"}'
```

### 5. Trigger immediate `renoa.browse` binary update

```bash
curl -fsS -X POST https://ops.renoa.live/v1/browse/update \
  -H 'Content-Type: application/json' \
  -d '{}'
```

## Monty Code Mode tests in cloud sessions

`.agents/setup.sh` stages the verified Monty `1.7.0` binary at `$HOME/.cache/renoa/monty/1.7.0/monty`. Export it when running real Monty tests:

```bash
export RENOA_TEST_MONTY_WORKER="$HOME/.cache/renoa/monty/1.7.0/monty"
```
