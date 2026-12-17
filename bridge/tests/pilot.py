"""Loopback-only SimpleFIN consumer, with synthetic financial data."""
import base64
import contextlib
import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
from urllib.parse import urlsplit

BIN = Path(__file__).resolve().parents[1] / "target/debug/bourso-simplefin-bridge"
SAMPLE = [
    {"account": {"id": "test-a", "name": "Demo A", "balance": 12345, "kind": "Banking"},
     "transactions": [
         {"date_op": "2025-01-03", "amount": 43.45, "label": "Synthetic credit"},
         {"date_op": "2025-01-02", "amount": -10.0, "label": "Synthetic debit"},
         {"date_op": "2025-01-02", "amount": -10.0, "label": "Synthetic debit"}]},
    {"account": {"id": "test-b", "name": "Demo B", "balance": -1, "kind": "Banking"},
     "transactions": []},
]


def pilot(root):
    state = root / "state"
    token_file = root / "pair.token"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    addr = f"127.0.0.1:{port}"
    args = [BIN, "--state", state, "--key-file", root / "test.key", "--url", "http://" + addr]
    env = {"PATH": os.defpath, "HOME": str(root)}

    def run(*cmd, data=None, ok=True):
        result = subprocess.run([*args, *cmd], input=json.dumps(data).encode(), env=env,
                                capture_output=True, timeout=10)
        assert (result.returncode == 0) == ok, cmd[0]
        assert not result.stdout

    @contextlib.contextmanager
    def server():
        p = subprocess.Popen([*args, "serve", "--listen", addr], env=env, stderr=subprocess.PIPE)
        try:
            assert p.stderr.readline().startswith(b"listening")
            yield
        finally:
            p.terminate()
            p.wait(timeout=5)

    def request(method, path, status=200, auth=None):
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            c.request(method, path, headers={"Authorization": auth} if auth else {})
            response = c.getresponse()
            assert response.status == status, (method, response.status, status)
            assert response.getheader("Cache-Control") == "no-store"
            return response.read()
        finally:
            c.close()

    run("init")
    run("pair", "--out", token_file)
    assert token_file.stat().st_mode & 0o077 == 0
    claim = urlsplit(base64.b64decode(token_file.read_bytes()).decode())
    assert claim.netloc == addr
    with server():
        assert "2" in json.loads(request("GET", "/info"))["versions"]
        access = urlsplit(request("POST", claim.path).decode())
        request("POST", claim.path, 403)
        auth = "Basic " + base64.b64encode(f"{access.username}:{access.password}".encode()).decode()
        path = access.path + "/accounts?version=2"
        request("GET", path, 403)
        request("GET", path, 403, "Basic invalid")
        request("GET", path, 503, auth)
        run("ingest", data=SAMPLE)
        encrypted = (state / "snapshot").read_bytes()
        assert b"Synthetic" not in encrypted and b"Demo A" not in encrypted
        def get(query=""):
            result = json.loads(request("GET", path + query, auth=auth))
            assert result["errlist"] == []
            assert result["connections"][0]["conn_id"] == result["accounts"][0]["conn_id"]
            return result["accounts"]
        first = get()
        a, b = first
        assert [a["balance"], b["balance"]] == ["123.45", "-0.01"]
        assert a["id"] != "test-a"
        assert "transactions" not in get("&balances-only=1")[0]
        assert len(get("&account=" + b["id"])) == 1
        tx = a["transactions"]
        assert [v["amount"] for v in tx] == ["-10.00", "-10.00", "43.45"]
        assert len({v["id"] for v in tx}) == 3
        low, high = tx[0]["posted"], tx[2]["posted"]
        assert get(f"&start-date={low}&end-date={high}&pending=1")[0]["transactions"] == tx[:2]
        assert get(f"&start-date={high}")[0]["transactions"] == tx[2:]
        request("GET", path + "&start-date=bad", 400, auth)
        run("ingest", data=SAMPLE[:1], ok=False)
        run("ingest", data=[], ok=False)
        run("refresh", "--cli", "/usr/bin/false", "--from-date", "01/01/2025", ok=False)
        assert (state / "snapshot").read_bytes() == encrypted
        assert get() == first

    with server():
        request("POST", claim.path, 403)
        fake = root / "mock-cli"
        fake.write_text("#!/bin/sh\n[ \"$*\" = \"history --verify-ofx --from-date 01/01/2025 --to-date $(date -u +%d/%m/%Y)\" ] || exit 1\ncat <<'EOF'\n" + json.dumps(SAMPLE) + "\nEOF\n")
        fake.chmod(0o700)
        run("refresh", "--cli", fake, "--from-date", "01/01/2025")
        second = get()
        assert second[0]["transactions"] == tx
        # Simulate upserts by the consumer's (account, source, external_id) key.
        keys = {(ac["id"], "simplefin", t["id"]) for batch in (first, second)
                for ac in batch for t in ac["transactions"]}
        assert len(keys) == 3
        if os.environ.get("SURE_PROVIDER_DIR"):
            another = root / "sure.token"
            run("pair", "--out", another)
            subprocess.run(["ruby", Path(__file__).with_name("sure_client.rb"), another],
                           check=True, timeout=30)
            request("GET", path, 403, auth)
        (state / "snapshot").write_bytes(encrypted[:-1])
        if not os.environ.get("SURE_PROVIDER_DIR"):
            request("GET", path, 503, auth)
        run("revoke")
        request("GET", path, 403, auth)
    print("PASS: claim, authentication, filters, encrypted snapshot, refresh, replay, revocation")
    print("2 synthetic accounts, 2 syncs, 3 unique transactions, including 2 identical debits")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        pilot(Path(tmp))
