"""Unit tests for deploy/renoa-ops against a real loopback HTTP server with
mocked system commands."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import subprocess
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "renoa-ops"
_loader = importlib.machinery.SourceFileLoader("renoa_ops", str(SCRIPT))
_spec = importlib.util.spec_from_loader("renoa_ops", _loader)
assert _spec is not None
ops = importlib.util.module_from_spec(_spec)
_loader.exec_module(ops)

TOKEN = "a" * 48


class FakeOpsHost(ops.OpsHost):
    def __init__(self, opt_renoa: Path):
        super().__init__(opt_renoa)
        self.commands: list[list[str]] = []
        self.deploy_gate = threading.Event()
        self.deploy_gate.set()
        self.deploy_started = threading.Event()
        self.deploy_exit = 0

    def run(self, argv: list[str], *, timeout: int = 30) -> subprocess.CompletedProcess[str]:
        self.commands.append(argv)
        if argv[:2] == [ops.RENOA_DEPLOY_BIN, "install"]:
            self.deploy_started.set()
            self.deploy_gate.wait(timeout=5)
            out = f"installed {argv[2]}; health ok\n" if self.deploy_exit == 0 else ""
            err = "" if self.deploy_exit == 0 else "health checks failed\n"
            return subprocess.CompletedProcess(argv, self.deploy_exit, out, err)
        if argv[:2] == ["systemctl", "is-active"]:
            return subprocess.CompletedProcess(argv, 0, "active\n", "")
        if argv[:2] == ["systemctl", "restart"]:
            return subprocess.CompletedProcess(argv, 0, "", "")
        if argv[:1] == ["journalctl"]:
            return subprocess.CompletedProcess(argv, 0, "Dec 25 log line 1\n", "")
        if ops.RENOA_HOST_BIN in argv:
            payload = {
                "host_id": "host-1",
                "agents": [{"id": "a1", "name": "Renoa", "preset_id": "renoa.app.v8"}],
                "sessions": [{"id": "s1", "active_operation": None}],
            }
            return subprocess.CompletedProcess(argv, 0, json.dumps(payload), "")
        if ops.BROWSE_BIN in argv:
            if argv[-1] == "status":
                return subprocess.CompletedProcess(argv, 0, "Version: 0.5.2\nExtension: connected\n", "")
            return subprocess.CompletedProcess(argv, 0, "browse 0.5.2 is up to date\n", "")
        return subprocess.CompletedProcess(argv, 1, "", f"unexpected command: {argv}")


class RenoaOpsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.opt = Path(self.tmp.name) / "opt-renoa"
        (self.opt / "releases" / "v0.54.0").mkdir(parents=True)
        (self.opt / "current").symlink_to("releases/v0.54.0")
        (self.opt / "current-release.json").write_text(json.dumps({"tag": "v0.54.0", "health": "ok"}))
        self.host = FakeOpsHost(self.opt)
        self.state = ops.OpsState(self.host, TOKEN)
        self.server = ops.build_server("127.0.0.1", 0, self.state)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.host.deploy_gate.set()
        self.server.shutdown()
        self.server.server_close()
        self.tmp.cleanup()

    def request(
        self,
        method: str,
        path: str,
        body: bytes | dict | None = None,
        *,
        token: str | None = TOKEN,
        content_type: str = "application/json",
    ) -> tuple[int, dict]:
        headers: dict[str, str] = {}
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        data: bytes | None
        if isinstance(body, dict):
            data = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = content_type
        elif isinstance(body, bytes):
            data = body
            headers["Content-Type"] = content_type
        else:
            data = None
        req = urllib.request.Request(f"http://127.0.0.1:{self.port}{path}", data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=5) as resp:
                return resp.status, json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as error:
            return error.code, json.loads(error.read().decode("utf-8"))

    def test_refuses_non_loopback_bind(self) -> None:
        with self.assertRaises(ValueError):
            ops.build_server("0.0.0.0", 0, self.state)

    def test_load_token_enforces_mode_and_length(self) -> None:
        token_path = Path(self.tmp.name) / "tok"
        token_path.write_text("short\n")
        os.chmod(token_path, 0o600)
        with self.assertRaises(RuntimeError):
            ops.load_token(token_path)

        token_path.write_text(TOKEN + "\n")
        os.chmod(token_path, 0o644)
        with self.assertRaises(RuntimeError):
            ops.load_token(token_path)

        os.chmod(token_path, 0o600)
        self.assertEqual(ops.load_token(token_path), TOKEN)

    def test_healthz_is_open_and_v1_requires_exact_bearer_token(self) -> None:
        code, body = self.request("GET", "/healthz", token=None)
        self.assertEqual(code, 200)
        self.assertEqual(body, {"ok": True})

        for bad in (None, "", "wrong", TOKEN[:-1]):
            code, _ = self.request("GET", "/v1/status", token=bad)
            self.assertEqual(code, 401)
            code, _ = self.request("POST", "/v1/deploy", {"tag": "v0.55.0"}, token=bad)
            self.assertEqual(code, 401)

    def test_status_returns_deploy_services_host_and_browse(self) -> None:
        code, body = self.request("GET", "/v1/status")
        self.assertEqual(code, 200)
        self.assertEqual(body["deploy"]["links"]["current"], "v0.54.0")
        self.assertEqual(body["services"]["renoa-node.service"], "active")
        self.assertTrue(body["host"]["ok"])
        self.assertEqual(body["host"]["agents"][0]["name"], "Renoa")
        self.assertIn("0.5.2", body["browse"]["output"])

    def test_deploy_validates_tag_and_runs_async_idempotently(self) -> None:
        for bad_tag in ("", "0.55.0", "v1.0.0; rm -rf /", "../v1.0.0", "v1.0"):
            code, _ = self.request("POST", "/v1/deploy", {"tag": bad_tag})
            self.assertEqual(code, 400, f"expected 400 for tag {bad_tag!r}")

        code, _ = self.request("POST", "/v1/deploy", {"tag": "v0.55.0", "extra": True})
        self.assertEqual(code, 400)

        self.host.deploy_gate.clear()
        code1, job1 = self.request("POST", "/v1/deploy", {"tag": "v0.55.0"})
        self.assertEqual(code1, 202)
        self.assertEqual(job1["status"], "running")
        self.assertTrue(self.host.deploy_started.wait(timeout=2))

        # Exact retry for the same running tag converges on the same job_id.
        code2, job2 = self.request("POST", "/v1/deploy", {"tag": "v0.55.0"})
        self.assertEqual(code2, 202)
        self.assertEqual(job2["job_id"], job1["job_id"])

        # A different tag while one is running is rejected with 409.
        code3, _ = self.request("POST", "/v1/deploy", {"tag": "v0.56.0"})
        self.assertEqual(code3, 409)

        self.host.deploy_gate.set()
        deadline = time.monotonic() + 3
        final = {}
        while time.monotonic() < deadline:
            code, final = self.request("GET", f"/v1/deploy/{job1['job_id']}")
            self.assertEqual(code, 200)
            if final["status"] != "running":
                break
            time.sleep(0.01)
        self.assertEqual(final["status"], "succeeded")
        self.assertEqual(final["exit_code"], 0)
        self.assertIn("installed v0.55.0", final["stdout"])

    def test_logs_and_restart_enforce_strict_allowlists(self) -> None:
        code, body = self.request("GET", "/v1/logs?unit=renoa-node&lines=50&since=15m")
        self.assertEqual(code, 200)
        self.assertEqual(body["unit"], "renoa-node.service")
        self.assertIn(["journalctl", "-u", "renoa-node.service", "-n", "50", "--no-pager", "--since=-15m"], self.host.commands)

        for bad_url in (
            "/v1/logs?unit=sshd",
            "/v1/logs?unit=renoa-node&lines=9999",
            "/v1/logs?unit=renoa-node&since=15m;id",
        ):
            code, _ = self.request("GET", bad_url)
            self.assertEqual(code, 400, f"expected 400 for {bad_url}")

        # Must refuse restarting tunnel or ops bridge itself.
        for forbidden in ("renoa-cloudflared", "renoa-ops", "sshd"):
            code, _ = self.request("POST", "/v1/restart", {"unit": forbidden})
            self.assertEqual(code, 400, f"expected 400 for restart {forbidden}")

        code, body = self.request("POST", "/v1/restart", {"unit": "renoa-node"})
        self.assertEqual(code, 200)
        self.assertEqual(body["active"], "active")

    def test_browse_update_endpoint(self) -> None:
        code, body = self.request("POST", "/v1/browse/update", {})
        self.assertEqual(code, 200)
        self.assertEqual(body["exit_code"], 0)
        self.assertIn("up to date", body["stdout"])

    def test_service_unit_grants_wal_read_write_paths_for_deploy_and_inspect(self) -> None:
        """SQLite WAL readers (renoa-deploy snapshot & renoa-host inspect) must
        open -shm read-write even with ?mode=ro, so ProtectHome=read-only needs
        ReadWritePaths covering every renoa-deploy database and sessions."""
        deploy_loader = importlib.machinery.SourceFileLoader(
            "renoa_deploy", str(SCRIPT.parent / "renoa-deploy")
        )
        deploy_spec = importlib.util.spec_from_loader("renoa_deploy", deploy_loader)
        assert deploy_spec is not None
        deploy = importlib.util.module_from_spec(deploy_spec)
        deploy_loader.exec_module(deploy)

        unit_text = (SCRIPT.parent / "renoa-ops.service").read_text(encoding="utf-8")
        rw_paths: list[Path] = []
        umask: str | None = None
        for line in unit_text.splitlines():
            stripped = line.strip()
            if stripped.startswith("ReadWritePaths="):
                rw_paths.extend(Path(p.lstrip("-")) for p in stripped.split("=", 1)[1].split())
            elif stripped.startswith("UMask="):
                umask = stripped.split("=", 1)[1].strip()

        # renoa-deploy extracts /opt/renoa/releases/<tag> as root for user renoa
        # to execute, so UMask=0077 would make release dirs 0700 and lock renoa out.
        self.assertEqual(umask, "0022", "renoa-ops.service must use UMask=0022 for extracted releases")

        def covered(target: Path) -> bool:
            return any(target == rw or rw in target.parents for rw in rw_paths)

        home = Path(deploy.HOME)
        for relative in deploy.DATABASES:
            db_dir = (home / relative).parent
            self.assertTrue(
                covered(db_dir),
                f"ReadWritePaths in renoa-ops.service does not cover WAL database dir {db_dir}",
            )
        self.assertTrue(covered(home / "sessions"), "ReadWritePaths must cover sessions dir")
        self.assertTrue(
            covered(home / "plugin-data" / "renoa.browse"),
            "ReadWritePaths must cover renoa.browse plugin data",
        )
        self.assertFalse(
            covered(home / "credentials"),
            "ReadWritePaths must not expose credentials dir writable",
        )


if __name__ == "__main__":
    unittest.main()
