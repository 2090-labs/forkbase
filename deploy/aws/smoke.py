#!/usr/bin/env python3
"""Run only on an isolated Linux Docker host. Creates and removes a private test registry."""
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.parse

from smoke_actions import exercise_actions

if not __debug__ or os.geteuid() != 0:
    sys.exit("Run with Python assertions enabled as root in a disposable Linux VM")
binary, image = sys.argv[1:]
assert re.fullmatch(r"sha256:[0-9a-f]{64}", image)
base = "app.localhost:29880"
origin = "http://" + base
issued = []
session = None


def request(path, data=None, token=None, host=base, expected=(200,), form=False):
    global session
    headers = {"Host": host}
    if form:
        headers.update({"Origin": origin, "Content-Type": "application/x-www-form-urlencoded"})
        if session:
            headers["Cookie"] = session
        if data is not None:
            data = urllib.parse.urlencode(data)
    elif data is not None:
        headers["Content-Type"] = "application/json"
        data = json.dumps(data)
    if token:
        headers["Authorization"] = "Bearer " + token
    conn = http.client.HTTPConnection("127.0.0.1", 29880, timeout=150)
    try:
        conn.request("GET" if data is None else "POST", path, data, headers)
        resp = conn.getresponse()
        content = resp.read().decode()
        assert resp.status in expected, (path, resp.status)
        if form and path == "/oauth/authorize" and resp.status == 303:
            return resp.getheader("Location")
        if form and resp.getheader("Set-Cookie"):
            session = resp.getheader("Set-Cookie").split(";")[0]
        return content
    finally:
        conn.close()


def console(path, data=None):
    return request(path, data, form=True, expected=(200, 303))


def rpc(token, method, **params):
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
    return json.loads(request("/mcp", body, token))


def call(token, name, **args):
    reply = rpc(token, "tools/call", name=name, arguments=args)
    assert not reply.get("error") and not reply["result"]["isError"], (name, reply.get("error") or reply["result"]["content"][0]["text"][:120])
    return reply["result"]["structuredContent"]


def api(token, ref, method, path, body=None, query=None):
    out = call(token, "api_request", project_ref=ref, method=method, path=path, body=body, query=query)
    assert 200 <= out["status"] < 300, (path, out["status"])
    return out["body"]


def operator(action, ref):
    assert ref in issued
    subprocess.run([binary, "-c", str(config), "saas", action, ref], check=True, stdout=subprocess.DEVNULL)


def start():
    global server
    server = subprocess.Popen([binary, "-c", str(config), "saas", "serve"], stdout=log, stderr=log)
    for _ in range(400):
        assert server.poll() is None, "Control plane stopped"
        try:
            request("/signin")
            return
        except OSError:
            time.sleep(.25)
    raise TimeoutError("Waiting for control plane")


def stop():
    if server.poll() is None:
        server.terminate()
        server.wait(timeout=30)


def provision(org):
    global session
    session = None
    console("/signup", dict(email=f"test{org}@example.test", password=secrets.token_hex(20)))
    csrf = re.search('name=csrf value="([^"]+)"', console("/projects"))[1]
    console("/organizations/new", dict(csrf=csrf, name=f"Team{org}"))
    launch = console("/projects", dict(csrf=csrf, org=org, name=f"Tenant{org}"))
    match = re.search(r'action="http://([a-z]{20})\.localhost', launch)
    assert match, "Project creation failed"
    ref = match[1]
    issued.append(ref)

    def grant(access):
        page = console("/account/mcp", dict(csrf=csrf, org=org, name="Smoke", access=access))
        return re.search('id=mcptoken value="([^"]+)"', page)[1]

    read, admin = grant("read"), grant("admin")
    assert call(read, "whoami")["read_only"]
    assert not call(admin, "whoami")["read_only"]
    assert len(rpc(read, "tools/list")["result"]["tools"]) == 7
    assert len(rpc(admin, "tools/list")["result"]["tools"]) == 9
    assert rpc(read, "tools/call", name="execute_sql", arguments={"project_ref": ref, "sql": "select 1"})["error"]["code"] == -32602
    assert call(read, "list_branches", project_ref=ref)["enabled"]
    assert not api(admin, ref, "GET", "/platform/v1/projects")["enabled"]
    request("/mcp/saas", {}, host=f"{ref}.localhost", expected=(404,))
    request("/health", host=f"{ref}.localhost")
    rt = api(admin, ref, "GET", "/jobs/v1/runtimes")
    assert rt["worker"] and rt["node"] and rt["python"], list(rt)
    print("Tenant", org, "ready with 7 metadata tools and 9 admin tools", flush=True)
    return ref, read, admin, csrf


def oauth(ref, csrf):
    redirect = "http://127.0.0.1:49500/finish"
    client = json.loads(request("/oauth/register", {"redirect_uris": [redirect]}, expected=(201,)))["client_id"]
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    fields = dict(client_id=client, redirect_uri=redirect, code_challenge=challenge,
                  state="docker", scope="mcp:admin offline_access")
    params = urllib.parse.urlencode(dict(fields, response_type="code", code_challenge_method="S256"))
    page = console("/oauth/authorize?" + params)
    tag = re.search('name=consent value="([^"]+)"', page)[1]
    callback = console("/oauth/authorize", dict(fields, consent=tag, org_id=2,
                                                 access="admin", csrf=csrf, decision="approve"))
    code = urllib.parse.parse_qs(urllib.parse.urlsplit(callback).query)["code"][0]
    grant = json.loads(console("/oauth/token", dict(grant_type="authorization_code", client_id=client,
                                                      redirect_uri=redirect, code=code, code_verifier=verifier)))
    assert grant["scope"] == "mcp:admin offline_access"
    refreshed = json.loads(console("/oauth/token", dict(grant_type="refresh_token", client_id=client,
                                                          refresh_token=grant["refresh_token"])))
    token = refreshed["access_token"]
    assert call(token, "whoami")["organization_id"] == 2
    assert call(token, "execute_sql", project_ref=ref, sql="select 1")["status"] == 200
    console("/oauth/revoke", dict(token=token))
    request("/mcp", {}, token, expected=(401,))
    print("OAuth consent, PKCE, refresh and revocation passed", flush=True)


def exercise():
    first, second = provision(1), provision(2)
    oauth(second[0], second[3])
    for (ref, read, admin, _), other in [(first, second[0]), (second, first[0])]:
        assert [p["project_ref"] for p in call(read, "list_projects")["projects"]] == [ref]
        for t, name in [(read, "describe_schema"), (admin, "execute_sql")]:
            args = {"project_ref": other, "sql": "select 1"}
            assert rpc(t, "tools/call", name=name, arguments=args)["result"]["isError"]
        assert call(read, "api_reference", project_ref=ref)["reference"]
        assert call(admin, "execute_sql", project_ref=ref, sql="select 42 as answer")["status"] == 200
    print("Separate organizations, SQL, read-only policy and tenant routing passed", flush=True)

    def concurrent_check(index):
        project, metadata, _, _ = (first, second)[index % 2]
        assert call(metadata, "list_projects")["projects"][0]["project_ref"] == project
        assert call(metadata, "list_branches", project_ref=project)["enabled"]

    began = time.monotonic()
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(concurrent_check, range(20)))
    print(f"40 MCP requests across both organizations passed in {time.monotonic()-began:.2f}s", flush=True)
    exercise_actions(first, second, api, call, rpc, operator, start, stop, config)
    ref, read, admin, _ = first
    def route(method, path, **kw):
        return api(admin, ref, method, path, **kw)
    branch = route("POST", "/platform/v1/branches", body={"name":"preview", "from":"migrations"})
    assert branch["name"] == "preview"
    assert route("GET", "/platform/v1/branches/preview")["status"] == "running"
    assert call(read, "list_branches", project_ref=ref)["branches"][0]["name"] == "preview"
    assert not call(second[1], "list_branches", project_ref=second[0])["branches"]
    route("DELETE", "/platform/v1/branches/preview")
    print("Branch created, isolated and deleted", flush=True)
    for name, entry, source in [
        ("twice", "index.mjs", "export default p => p.n * 2"),
        ("typed", "index.ts", "export default (p: {n: number}) => p.n * 2"),
        ("py", "main.py", "def main(p):\n    return p['n'] * 2\n"),
    ]:
        route("POST", "/jobs/v1/functions", body=dict(name=name, entry=entry, source=source))
        result = route("POST", f"/jobs/v1/functions/{name}/invoke", body={"payload":{"n":21}}, query={"wait":"20"})
        assert result["status"] == "succeeded" and result["result"] == 42, (name, result["status"], result.get("error"))
        print(entry, "returned 42", flush=True)
    functions = call(read, "list_functions", project_ref=ref)["functions"]
    assert len(functions) == 3 and all("source" not in f for f in functions)
    assert not call(second[1], "list_functions", project_ref=second[0])["functions"]
    sched = route("POST", "/jobs/v1/schedules", body={"function":"twice", "cron":"@every 1m", "payload":{"n":6}})
    route("POST", "/jobs/v1/schedules/" + sched["id"] + "/run")
    job = route("POST", "/jobs/v1/functions/twice/invoke", body={"delay_s":3,"payload":{"n":33}})
    time.sleep(5)
    assert route("GET", "/jobs/v1/jobs/" + job["id"])["result"] == 66
    assert len(call(read, "list_jobs", project_ref=ref)["jobs"]) >= 5
    print("Worker, schedule and delayed job passed", flush=True)
    operator("sleep", ref)
    stop()
    start()
    # A request could wake the worker and hide a broken boot-time restart.
    assert subprocess.check_output(
        ["docker", "inspect", "--format", "{{.State.Running}}", "fb-" + ref], text=True
    ).strip() == "true"
    # Let the next UTC minute fire after startup without a request to the project.
    due = (int(time.time()) // 60 + 1) * 60
    print("Waiting for automatic schedule after restart", flush=True)
    time.sleep(max(0, due + 15 - time.time()))
    jobs = route("GET", "/jobs/v1/jobs")["jobs"]
    fired = [j for j in jobs if j["source"] == "schedule:" + sched["id"]
             and due * 1000 <= j["created_at"] < (due + 60) * 1000]
    assert len(fired) == 1 and fired[0]["result"] == 12, "schedule did not execute once after restart"
    assert not call(second[1], "list_jobs", project_ref=second[0])["jobs"]
    print("Automatic schedule returned 12 with no tenant requests", flush=True)
    assert call(read, "list_functions", project_ref=ref)["functions"]
    operator("pause", ref)
    operator("restore", ref)
    assert len(call(read, "list_functions", project_ref=ref)["functions"]) == 3
    page = console("/account?org=2")
    row = re.search('name=token value="([0-9]+)"', page)[1]
    console("/account/mcp/revoke", dict(org=2, csrf=second[3], token=row))
    request("/mcp", {}, second[2], expected=(401,))
    print("Restart, local archive restore and token revocation passed", flush=True)


with tempfile.TemporaryDirectory(prefix="forkbase-docker-test-") as directory:
    root = Path(directory)
    token_path = root / "admin"
    token_path.write_text(secrets.token_hex(32))
    config = root / "test.toml"
    plan = Path(__file__).with_name("saas.toml").read_text().split("[plans.free]")[1]
    config.write_text(f'''runtime = "docker"
image = "{image}"
base_domain = "localhost"
url_scheme = "http"
url_port = 29880
console_url = "{origin}"
listen = "127.0.0.1:29880"
admin_listen = "127.0.0.1:29881"
hooks_listen = "127.0.0.1:29882"
hooks_url = "http://host.docker.internal:29882"
admin_token_file = "{token_path}"
data_root = "{root}/data"
state_db = "{root}/registry.db"
port_base = 29890
port_count = 4
[archive]
kind = "dir"
dir = "{root}/archives"
[plans.free]
{plan}''')
    with (root / "smoke.log").open("w") as log:
        try:
            start()
            exercise()
        except Exception:
            for line in (root / "smoke.log").read_text().splitlines()[-25:]:
                if "WARN" in line or "ERROR" in line:
                    print(line[:260], file=sys.stderr)
            raise
        finally:
            if "server" in globals():
                for ref in issued:
                    if server.poll() is None:
                        try:
                            operator("delete", ref)
                        except subprocess.CalledProcessError:
                            print("Test project cleanup failed", file=sys.stderr)
                stop()
