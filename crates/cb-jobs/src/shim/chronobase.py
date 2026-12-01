"""The `chronobase` module a function imports: its job's context, a step journal (a step that finished in an earlier
attempt returns its saved result instead of running again), durable sleeps, and SQL in its world."""
import json, os, time, urllib.error, urllib.parse, urllib.request

_env = os.environ


class Suspend(Exception):
    """Raised by `sleep` to end this attempt until the sleep is over; Chronobase starts the job again then."""

    def __init__(self, until):
        super().__init__(f"sleeping until {until}")
        self.until = until


def _call(method, path, body=None, token=None):
    token = token or _env.get("CHRONOBASE_JOB_TOKEN", "")
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(
        _env["CHRONOBASE_URL"] + path,
        data=data,
        method=method,
        headers={"authorization": f"Bearer {token}", "content-type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            text = r.read().decode()
            return r.status, (json.loads(text) if text else None)
    except urllib.error.HTTPError as e:
        text = e.read().decode()
        try:
            v = json.loads(text)
        except ValueError:
            v = text
        if e.code == 404:
            return 404, v
        msg = v.get("message") if isinstance(v, dict) else v
        raise RuntimeError(f"chronobase: {method} {path}: {e.code} {msg}") from None


def _q(s):
    return urllib.parse.quote(s, safe="")


def step(name, fn):
    """Runs `fn` once per job: on a retry, a step that finished returns what it returned then. Results must be JSON."""
    path = f"/jobs/v1/self/steps/{_q(name)}"
    status, got = _call("GET", path)
    if status == 200:
        return got["result"]
    result = fn()
    _call("PUT", path, {"result": result})
    return result


def sleep(name, seconds):
    """Ends this attempt and starts the job again after `seconds` (no process waits meanwhile)."""
    path = f"/jobs/v1/self/steps/{_q('sleep:' + name)}"
    status, got = _call("GET", path)
    if status == 200:
        until = got["result"]["until"]
    else:
        until = int(time.time() * 1000) + int(max(0, seconds) * 1000)
        _call("PUT", path, {"result": {"until": until}})
    if time.time() * 1000 < until:
        raise Suspend(until)


def sql(query, params=None):
    """SQL in the job's world (functions deployed with an agent): {"columns", "rows", ...}."""
    run = _env.get("CHRONOBASE_RUN_ID")
    if not run:
        raise RuntimeError("sql() needs a function deployed with an agent: its jobs work in a world")
    status, v = _call("POST", f"/agents/v1/runs/{_q(run)}/sql", {"sql": query, "params": params or []}, _env.get("CHRONOBASE_RUN_TOKEN"))
    if status == 404:
        raise RuntimeError(f"chronobase: run {run}: {v}")
    return v


class Context:
    def __init__(self):
        with open(_env["CHRONOBASE_PAYLOAD_FILE"], encoding="utf-8") as f:
            self.payload = json.loads(f.read() or "null")
        self.job = {"id": _env.get("CHRONOBASE_JOB_ID"), "attempt": int(_env.get("CHRONOBASE_ATTEMPT", "1")), "function": _env.get("CHRONOBASE_FUNCTION")}
        self.run = (
            {"id": _env["CHRONOBASE_RUN_ID"], "database_url": _env.get("DATABASE_URL"), "token": _env.get("CHRONOBASE_RUN_TOKEN")}
            if _env.get("CHRONOBASE_RUN_ID")
            else None
        )
        self.url = _env.get("CHRONOBASE_URL")
        self.step = step
        self.sleep = sleep
        self.sql = sql


def context():
    return Context()


def _limit_memory():
    mb = int(_env.get("CHRONOBASE_MEMORY_MB", "0") or 0)
    if mb <= 0:
        return
    try:
        import resource, sys

        if sys.platform.startswith("linux"):
            resource.setrlimit(resource.RLIMIT_AS, (mb * 1024 * 1024, mb * 1024 * 1024))
    except Exception:  # noqa: BLE001
        pass
