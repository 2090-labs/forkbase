"""Local fake providers for smoke.py. Never contact an external service."""
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
import hashlib
import hmac
import json
import secrets
import subprocess
import time


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        key = self.headers.get("Idempotency-Key")
        auth = self.headers.get("Authorization", "")
        retry = self.path == "/retry" and not any(r[0] == "/retry" for r in self.server.calls)
        # Only keep a boolean for credentials. Simulate a provider reflecting them in its response.
        self.server.calls.append((self.path, hmac.compare_digest(auth, self.server.credential),
                                  key, body, self.headers.get("forkbase-signature")))
        self.send_response(429 if retry else 200)
        if retry:
            self.send_header("Retry-After", "1")
        self.end_headers()
        self.wfile.write(auth.encode())


def receiver(stack, bridge):
    server = stack.enter_context(ThreadingHTTPServer((bridge, 0), Receiver))
    server.credential = "Bearer " + secrets.token_hex(24)
    server.calls = []
    server.url = f"http://{bridge}:{server.server_port}"
    Thread(target=server.serve_forever, daemon=True).start()
    stack.callback(server.shutdown)
    return server


def exercise_actions(first, second, api, call, rpc, operator, start, stop, config):
    projects = (first, second)
    connections = "/gateway/v1/connections"

    def route(p, method, path, **kw):
        return api(p[2], p[0], method, path, **kw)

    def deny(p, method, path, body):
        response = rpc(p[2], "tools/call", name="api_request",
                       arguments=dict(project_ref=p[0], method=method, path=path, body=body))["result"]
        assert response["isError"] and response["content"][0]["text"].startswith("400:"), (method, path)

    def switch(text):
        for p in projects:
            operator("sleep", p[0])
        stop()
        config.write_text(text)
        start()

    def stage(p, path, agent="dispatcher"):
        run = route(p, "POST", "/agents/v1/runs", body={"agent": agent})["id"]
        effect = dict(connection="orders", method="POST", path=path, body=dict(project=p[0]))
        query = "notify on merge \"http.request\", '" + json.dumps(effect) + "'"
        route(p, "POST", f"/agents/v1/runs/{run}/sql", body={"sql": query})
        return run

    def decide(p, run, action, status):
        body = {"reason": "smoke test"} if action == "reject" else None
        out = route(p, "POST", f"/agents/v1/runs/{run}/{action}", body=body)
        assert out["status"] == status, (action, status, out.get("status"))

    def actions(p, run):
        return route(p, "GET", "/gateway/v1/actions", query={"run": run})["actions"]

    def completed(p, run, tries=1):
        for _ in range(100):
            found = actions(p, run)
            if found and found[0]["status"] == "done":
                assert len(found) == 1 and found[0]["attempts"] == tries
                assert found[0]["result"] == {"status": 200}, "HTTP response data entered the ledger"
                return found[0]["id"]
            time.sleep(.2)
        raise AssertionError(("action missing or failed", [a["status"] for a in found]))

    original = config.read_text()
    assert 'FORKBASE_GATEWAY_ACTIONS = "auto"' in original
    private = 'FORKBASE_ALLOW_PRIVATE_URLS = "false"'
    assert original.count(private) == 1
    for p, other in (projects, projects[::-1]):
        for meta in [dict(base_url="https://127.0.0.1"), dict(base_url="https://example.test", allow_private=True),
                     dict(base_url="http://example.test")]:
            deny(p, "POST", connections, dict(name="blocked", kind="http", meta=meta,
                                              secret={"header_value": "test"}))
        deny(p, "POST", connections, dict(name="mail", kind="smtp", meta=dict(
            host="example.test", port=25, tls="none", **{"from": "test@example.test"}), secret={}))
        assert rpc(p[2], "tools/call", name="api_request", arguments=dict(
            project_ref=other[0], method="GET", path=connections))["result"]["isError"]
        assert rpc(p[1], "tools/call", name="api_request", arguments=dict(
            project_ref=p[0], method="GET", path=connections))["error"]["code"] == -32602
    print("Hosted network restrictions and cross-project connection denial passed", flush=True)

    # The only network exception is for this disposable loopback registry and its Docker bridge mocks.
    bridge = subprocess.check_output(["docker", "network", "inspect", "bridge", "--format",
                                      "{{(index .IPAM.Config 0).Gateway}}"], text=True).strip()
    with ExitStack() as stack:
        receivers = [receiver(stack, bridge) for _ in projects]
        local = original.replace(private, 'FORKBASE_ALLOW_PRIVATE_URLS = "true"')
        switch(local)
        for p, mock in zip(projects, receivers):
            assert route(p, "GET", connections)["connections"] == []
            route(p, "POST", connections, body=dict(name="orders", kind="http", meta=dict(base_url=mock.url),
                                                    secret=dict(header_value=mock.credential)))
            listed = route(p, "GET", connections)["connections"]
            assert len(listed) == 1 and listed[0]["meta"]["base_url"] == mock.url
            assert all(m.credential not in json.dumps(listed) for m in receivers)
            deny(p, "PATCH", connections + "/orders", {"meta": {"base_url": "https://example.test"}})
            policy = 'max_rows = 5\n[forkbase.actions]\n"http.request" = ["orders:POST /deliver", "orders:POST /retry"]'
            route(p, "PUT", "/agents/v1/policies/dispatch", body={"toml": policy})
            route(p, "POST", "/agents/v1/agents", body=dict(name="dispatcher", policy="dispatch"))

        # Reopen both encrypted credentials from disk after a restart.
        switch(local)
        runs = [stage(p, "/deliver") for p in projects]
        assert not any(m.calls for m in receivers)
        for p, run in zip(projects, runs):
            decide(p, run, "propose", "merged")
        for p, run, mock in zip(projects, runs, receivers):
            effect = completed(p, run)
            assert len(mock.calls) == 1
            path, valid, key, body, _ = mock.calls[0]
            assert (path, valid, key, json.loads(body)) == ("/deliver", True, effect, {"project": p[0]})
        assert not actions(second, runs[0]) and not actions(first, runs[1])
        print("Two isolated same-name connections delivered after merge and restart", flush=True)

        route(first, "PUT", "/agents/v1/policies/review", body={"toml": "max_rows = 5\n"})
        route(first, "POST", "/agents/v1/agents", body=dict(name="reviewer", policy="review"))
        held = stage(first, "/deliver", "reviewer")
        decide(first, held, "propose", "held")
        decide(first, held, "reject", "rejected")
        held = stage(second, "/review")
        decide(second, held, "propose", "held")
        assert [len(m.calls) for m in receivers] == [1, 1]
        decide(second, held, "approve", "merged")
        completed(second, held)
        assert receivers[1].calls[-1][:2] == ("/review", True)
        retry = stage(first, "/retry")
        decide(first, retry, "propose", "merged")
        key = completed(first, retry, 2)
        assert [r[:3] for r in receivers[0].calls[1:]] == [("/retry", True, key)] * 2
        print("Policy hold, rejection, approval and retry with unchanged idempotency key passed", flush=True)

        receivers[0].credential = "Bearer " + secrets.token_hex(24)
        route(first, "PATCH", connections + "/orders",
              body={"secret": {"header_value": receivers[0].credential}})
        for p, mock in zip(projects, receivers):
            run = stage(p, "/deliver")
            decide(p, run, "propose", "merged")
            completed(p, run)
            assert mock.calls[-1][:2] == ("/deliver", True)
        assert [len(m.calls) for m in receivers] == [4, 3]
        print("Rotating the first credential left the second one unchanged", flush=True)

        # auto mode delegates a subscribed effect to the webhook instead of sending twice.
        hook = route(second, "POST", "/agents/v1/webhooks",
                     body={"url": receivers[1].url + "/hook", "events": ["effect.http.request"]})
        delegated = stage(second, "/deliver")
        decide(second, delegated, "propose", "merged")
        for _ in range(100):
            if len(receivers[1].calls) >= 4:
                break
            time.sleep(.2)
        assert len(receivers[1].calls) == 4
        path, valid, _, body, signature = receivers[1].calls[-1]
        event = json.loads(body)
        assert path == "/hook" and not valid and event["type"] == "effect.http.request"
        assert event["data"]["world"] == delegated.replace("run_", "world_", 1)
        assert event["data"]["payload"]["body"] == {"project": second[0]}
        stamp, digest = signature.split(",v1=")
        expected = hmac.new(hook["secret"].encode(), stamp[2:].encode() + b"." + body, hashlib.sha256)
        assert hmac.compare_digest(digest, expected.hexdigest())
        assert not actions(second, delegated)
        route(second, "DELETE", "/agents/v1/webhooks/" + hook["id"])
        for p in projects:
            # The disposable dispatch policy still references this temporary connection.
            route(p, "DELETE", connections + "/orders", query={"force": "true"})
        switch(original)
        assert [len(m.calls) for m in receivers] == [4, 4]
        print("Signed webhook delivered once, duplicate action suppressed, strict plan restored", flush=True)
