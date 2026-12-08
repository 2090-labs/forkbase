"""Forkbase for Python, standard library only.

- ``create_client(url, key)``: agents' runs (each a world of its own; propose; review) and jobs. The key is the
  service_role key (servers only) or an agent's ``fba_`` token. Tables, auth, storage and realtime speak Supabase's
  APIs: ``client.supabase()`` gives a supabase-py client for them (``pip install supabase``).
- ``client.chat``: threads with a declared agent, as a person (their access token, with the anon key) or for one
  (``user_id=``, with the service key).
- Inside a job (a function Forkbase runs), ``step``, ``sleep``, ``sql`` and ``context`` are the job's own helpers.
"""
import json, os, time, urllib.error, urllib.parse, urllib.request

__all__ = ["create_client", "Client", "Run", "ForkbaseError", "Memory", "Suspend", "step", "sleep", "sql", "context", "respond"]
__version__ = "0.10.0"

_env = os.environ


class ForkbaseError(Exception):
    def __init__(self, status, code, message, body=None):
        super().__init__(message)
        self.status = status
        self.code = code
        self.body = body


def _q(s):
    return urllib.parse.quote(str(s), safe="")


def _request(base, token, method, path, body=None, headers=None, timeout=120):
    h = {"authorization": f"Bearer {token}", **(headers or {})}
    if token and not str(token).startswith("fb"):
        h["apikey"] = token
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        h["content-type"] = "application/json"
    req = urllib.request.Request(base + path, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            text = r.read().decode()
            status = r.status
    except urllib.error.HTTPError as e:
        text = e.read().decode()
        status = e.code
    try:
        v = json.loads(text) if text else None
    except ValueError:
        v = text
    return status, v


def _fail(method, path, status, v):
    d = v if isinstance(v, dict) else {}
    msg = d.get("message") or d.get("error_description") or (v if isinstance(v, str) else "")
    return ForkbaseError(status, d.get("code") or d.get("error") or "error", f"{method} {path}: {status} {msg}".strip(), v)


def _compact(d):
    return {k: v for k, v in d.items() if v is not None}


def _query(d):
    d = {k: ("true" if v is True else v) for k, v in d.items() if v is not None and v is not False}
    return "?" + urllib.parse.urlencode(d) if d else ""


class Memory:
    """``/memory/v1``: facts an agent learns about people and work, found again later, corrected and forgotten, each
    change a version. ``client.memory`` acts with the client's key (service key: everything; an agent's ``fba_`` token:
    reads); ``run.memory`` acts as the run, whose adds, changes and forgets are staged until the run merges.
    A ``scope`` is ``{"user_id", "thread", "agent", "app"}``, at least one.
    """

    def __init__(self, client, token=None):
        self._c = client
        self._token = token

    def _do(self, method, path, body=None):
        token = self._token() if callable(self._token) else self._token
        return self._c._do(method, "/memory/v1" + path, body, token)

    def add(self, content, scope, kind=None, source=None, tags=None, entities=None, importance=None, embedding=None, dedup=None):
        """Remembers one fact. ``dedup``: ``add`` (default), ``skip`` (only if no near memory says the same) or
        ``check`` (write nothing). Answers ``{"written", "memory", "version", "near", "suggestion"}`` (``staged`` in a run).
        """
        body = {"content": content, "scope": scope, "kind": kind, "source": source, "tags": tags, "entities": entities}
        body.update(importance=importance, embedding=embedding, dedup=dedup)
        return self._do("POST", "/memories", _compact(body))

    def search(self, query=None, scope=None, k=None, tags=None, entities=None, kind=None, since=None, until=None,
               min_importance=None, include_forgotten=False, as_of=None, embedding=None):
        """The best memories for ``query`` (words) and/or ``embedding`` in a scope: ``{"memories"}``, each with
        ``score`` and ``signals``."""
        body = {"query": query, "scope": scope, "k": k, "tags": tags, "entities": entities, "kind": kind, "since": since}
        body.update(until=until, min_importance=min_importance, include_forgotten=include_forgotten or None, as_of=as_of, embedding=embedding)
        return self._do("POST", "/search", _compact(body))

    def profile(self, scope, kind=None, limit=None, as_of=None):
        """A scope's active memories, most important first: ``{"memories"}``."""
        return self._do("GET", "/profile" + _query({**scope, "kind": kind, "limit": limit, "as_of": as_of}))

    def list(self, scope=None, kind=None, limit=None, before=None, include_forgotten=False, as_of=None):
        """A scope's memories, newest first: ``{"memories", "next"}``; pass ``next`` as ``before`` for the next page."""
        q = {**(scope or {}), "kind": kind, "limit": limit, "before": before, "include_forgotten": include_forgotten, "as_of": as_of}
        return self._do("GET", "/memories" + _query(q))

    def get(self, memory_id, as_of=None):
        """One memory (as it was at ``as_of``, milliseconds, when given)."""
        return self._do("GET", f"/memories/{_q(memory_id)}" + _query({"as_of": as_of}))

    def update(self, memory_id, **fields):
        """Changes ``content``, ``embedding``, ``tags``, ``entities``, ``importance``, ``kind`` or ``source``."""
        return self._do("PATCH", f"/memories/{_q(memory_id)}", fields)

    def forget(self, memory_id, reason=None, hard=False):
        """Hides a memory (kept in history, restorable); ``hard=True`` deletes it."""
        return self._do("POST", f"/memories/{_q(memory_id)}/forget", _compact({"reason": reason, "hard": hard or None}))

    def restore(self, memory_id, version=None):
        """Brings back a version's content and fields; with no version, makes a forgotten memory active again."""
        return self._do("POST", f"/memories/{_q(memory_id)}/restore", _compact({"version": version}))

    def history(self, memory_id, limit=None):
        """Every version, newest first: ``{"id", "versions": [{"version", "op", "memory", "run", "actor", "at"}]}``."""
        return self._do("GET", f"/memories/{_q(memory_id)}/history" + _query({"limit": limit}))

    def extract(self, messages, scope, model, dedup=None):
        """Asks ``model`` (``connection/model``) for the durable facts in ``messages`` and adds each: ``{"facts"}``."""
        return self._do("POST", "/extract", _compact({"messages": messages, "scope": scope, "model": model, "dedup": dedup}))

    def erase_user(self, user_id):
        """Erases everything remembered about a person, history included (service key)."""
        return self._do("DELETE", f"/users/{_q(user_id)}")

    def settings(self):
        """``{"model", "dimension"}``: the embedding model."""
        return self._do("GET", "/settings")

    def set_settings(self, model, dimension=None):
        """Sets the embedding model (``connection/model``, or None for words only) and optionally its dimension."""
        return self._do("PUT", "/settings", {"model": model, **({"dimension": dimension} if dimension else {})})


class Run:
    """A run: a world of its own where an agent reads and writes; nothing reaches the data until ``propose()``."""

    def __init__(self, client, data):
        self._client = client
        self.token = None
        self.database_url = None
        self._set(data)
        #: Memory as this run: its writes are staged and merge with it.
        self.memory = Memory(client, self._memory_token)

    def _memory_token(self):
        if not self.token:
            raise ValueError("run.memory: this run has no token (a run from agents.run() has one)")
        return self.token

    def _set(self, data):
        self.data = data
        self.id = data["id"]
        self.status = data.get("status")
        if data.get("token"):
            self.token = data["token"]
        if data.get("database_url"):
            self.database_url = data["database_url"]

    def _call(self, method, path, body=None):
        return self._client._do(method, f"/agents/v1/runs/{_q(self.id)}{path}", body, self.token)

    def sql(self, query, params=None):
        """One SQL statement in this run's world: ``{"columns", "rows", ...}``."""
        return self._call("POST", "/sql", {"sql": query, "params": params or []})

    def changes(self, limit=None):
        return self._call("GET", f"/changes?limit={int(limit)}" if limit else "/changes")

    def propose(self):
        """``{"status": "merged"}``, ``{"status": "held", "reasons": [...]}`` or ``{"status": "conflict"}``.

        A run already decided answers ``{"status": <its status now>, "code": "not_open"}``; any other refusal raises.
        """
        path = f"/agents/v1/runs/{_q(self.id)}/propose"
        status, v = self._client._raw("POST", path, None, self.token)
        d = v if isinstance(v, dict) else {}
        if status == 409 and d.get("code") in ("conflict", "stale_reads"):
            return {**d, "status": "conflict"}
        if status == 409 and d.get("code") == "not_open":
            self.status = d.get("run_status") or self.refresh().status
            return {**d, "status": self.status}
        if status >= 400:
            raise _fail("POST", path, status, v)
        self.status = v.get("status")
        return v

    def discard(self):
        return self._call("POST", "/discard")

    def refresh(self):
        data = self._client._do("GET", f"/agents/v1/runs/{_q(self.id)}", None, self.token)
        self._set({**data, "token": self.token, "database_url": self.database_url})
        return self


class _RunScope:
    def __init__(self, agents, intent, kw):
        self._agents, self._intent, self._kw = agents, intent, kw
        self.run = None
        self.outcome = None

    def __enter__(self):
        self.run = self._agents.run(self._intent, **self._kw)
        return self.run

    def __exit__(self, kind, err, tb):
        if kind is not None:
            try:
                self.run.discard()
            except Exception:  # noqa: BLE001
                pass
            return False
        self.outcome = self.run.propose()
        return False


class Agents:
    def __init__(self, c):
        self._c = c

    def create(self, name, policy=None):
        """Makes an agent (service key): its ``fba_`` token is shown once."""
        return self._c._do("POST", "/agents/v1/agents", {"name": name, "policy": policy})

    def list(self):
        return self._c._do("GET", "/agents/v1/agents")

    def run(self, intent, agent=None, ttl_seconds=None, meta=None, act_as=None, policy=None):
        """Starts a run. With the service key, ``agent`` names whose run it is."""
        body = {"intent": intent}
        if agent:
            body["agent"] = agent
        if ttl_seconds:
            body["ttl_seconds"] = ttl_seconds
        if meta:
            body["meta"] = meta
        if act_as:
            body["act_as"] = {"user_token": act_as} if isinstance(act_as, str) else act_as
        if policy:
            body["policy"] = policy
        return Run(self._c, self._c._do("POST", "/agents/v1/runs", body))

    def with_run(self, intent, **kw):
        """``with client.agents.with_run("...") as run:`` proposes on success, discards on an error.
        The scope's ``outcome`` holds what ``propose()`` answered."""
        return _RunScope(self, intent, kw)

    def get(self, run_id):
        return Run(self._c, self._c._do("GET", f"/agents/v1/runs/{_q(run_id)}"))

    def list_runs(self, status=None, limit=None):
        q = {k: v for k, v in {"status": status, "limit": limit}.items() if v}
        return self._c._do("GET", "/agents/v1/runs" + (f"?{urllib.parse.urlencode(q)}" if q else ""))

    def approve(self, run_id):
        return self._c._do("POST", f"/agents/v1/runs/{_q(run_id)}/approve")

    def reject(self, run_id, reason=None):
        return self._c._do("POST", f"/agents/v1/runs/{_q(run_id)}/reject", {"reason": reason})

    def undo(self, run_id, skip_changed=False):
        return self._c._do("POST", f"/agents/v1/runs/{_q(run_id)}/undo", {"skip_changed": bool(skip_changed)})


class Jobs:
    def __init__(self, c):
        self._c = c

    def deploy(self, **fn):
        """``deploy(name=..., files={"main.py": ...} or source=..., entry=..., env=..., agent=..., ...)``."""
        return self._c._do("POST", "/jobs/v1/functions", fn)

    def functions(self):
        return self._c._do("GET", "/jobs/v1/functions")

    def invoke(self, name, payload=None, delay_s=None, run_at=None, idempotency_key=None, wait=None):
        body = {"payload": payload}
        if delay_s is not None:
            body["delay_s"] = delay_s
        if run_at is not None:
            body["run_at"] = int(run_at.timestamp() * 1000) if hasattr(run_at, "timestamp") else run_at
        if idempotency_key:
            body["idempotency_key"] = idempotency_key
        path = f"/jobs/v1/functions/{_q(name)}/invoke" + (f"?wait={int(wait)}" if wait else "")
        return self._c._do("POST", path, body, timeout=max(120, (wait or 0) + 30))

    def get(self, job_id):
        return self._c._do("GET", f"/jobs/v1/jobs/{_q(job_id)}")

    def list(self, function=None, status=None, before=None, limit=None):
        q = {k: v for k, v in {"function": function, "status": status, "before": before, "limit": limit}.items() if v}
        return self._c._do("GET", "/jobs/v1/jobs" + (f"?{urllib.parse.urlencode(q)}" if q else ""))

    def cancel(self, job_id):
        return self._c._do("POST", f"/jobs/v1/jobs/{_q(job_id)}/cancel")

    def retry(self, job_id):
        return self._c._do("POST", f"/jobs/v1/jobs/{_q(job_id)}/retry")

    def schedule(self, function, cron, payload=None):
        return self._c._do("POST", "/jobs/v1/schedules", {"function": function, "cron": cron, "payload": payload})


class Chat:
    """Threads with a declared agent whose file says ``chat:``. Each call is as a person (``token=``: their access
    token, with the client's anon key) or for one (``user_id=``, with the service key)."""

    def __init__(self, c):
        self._c = c

    def _call(self, method, path, body=None, token=None, user_id=None, stream=False):
        h = {"apikey": self._c.key, "authorization": f"Bearer {token or self._c.key}", **self._c._headers}
        if user_id and method in ("GET", "DELETE"):
            path += ("&" if "?" in path else "?") + f"user_id={_q(user_id)}"
        if user_id and isinstance(body, dict):
            body = {**body, "user_id": user_id}
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            h["content-type"] = "application/json"
        if stream:
            h["accept"] = "text/event-stream"
        req = urllib.request.Request(self._c.url + path, data=data, method=method, headers=h)
        try:
            r = urllib.request.urlopen(req, timeout=660 if stream else 120)
        except urllib.error.HTTPError as e:
            text = e.read().decode()
            try:
                v = json.loads(text) if text else None
            except ValueError:
                v = text
            raise _fail(method, path, e.code, v) from None
        if stream:
            return r
        with r:
            text = r.read().decode()
        return json.loads(text) if text else None

    def create_thread(self, agent, title=None, token=None, user_id=None):
        return self._call("POST", "/chat/v1/threads", {"agent": agent, "title": title}, token, user_id)

    def threads(self, agent=None, token=None, user_id=None):
        return self._call("GET", "/chat/v1/threads" + (f"?agent={_q(agent)}" if agent else ""), None, token, user_id)

    def thread(self, thread_id, token=None, user_id=None):
        """A thread with its messages."""
        return self._call("GET", f"/chat/v1/threads/{_q(thread_id)}", None, token, user_id)

    def delete_thread(self, thread_id, token=None, user_id=None):
        return self._call("DELETE", f"/chat/v1/threads/{_q(thread_id)}", None, token, user_id)

    def send(self, thread_id, content, token=None, user_id=None, on_event=None):
        """Sends a message. Without ``on_event``: ``{message, reply}`` at once (the reply is ``working``; read it from
        the thread). With ``on_event(name, data)``: the turn streams (``message``, ``text``, ``tool``, ``done``) and
        this returns the reply as ``done`` gave it."""
        path = f"/chat/v1/threads/{_q(thread_id)}/messages"
        if on_event is None:
            return self._call("POST", path, {"content": content}, token, user_id)
        last = None
        with self._call("POST", path, {"content": content}, token, user_id, stream=True) as r:
            name, data = "message", ""
            for raw in r:
                line = raw.decode().rstrip("\r\n")
                if line.startswith("event:"):
                    name = line[6:].strip()
                elif line.startswith("data:"):
                    data += line[5:].lstrip()
                elif line == "" and data:
                    try:
                        v = json.loads(data)
                    except ValueError:
                        v = data
                    on_event(name, v)
                    if name == "done":
                        last = v
                    if name == "error":
                        raise ForkbaseError(500, "stream", v.get("message") if isinstance(v, dict) else str(v), v)
                    name, data = "message", ""
        return last


class Client:
    def __init__(self, url, key, headers=None):
        if not url:
            raise ValueError("create_client: the server's URL")
        if not key:
            raise ValueError("create_client: a key (service_role, an agent's fba_ token, or anon for chat)")
        self.url = str(url).rstrip("/")
        self.key = key
        self._headers = headers or {}
        self.agents = Agents(self)
        self.jobs = Jobs(self)
        self.chat = Chat(self)
        self.memory = Memory(self)

    def _raw(self, method, path, body=None, token=None, timeout=120):
        return _request(self.url, token or self.key, method, path, body, self._headers, timeout)

    def _do(self, method, path, body=None, token=None, timeout=120):
        status, v = self._raw(method, path, body, token, timeout)
        if status >= 400:
            raise _fail(method, path, status, v)
        return v

    def request(self, method, path, body=None):
        """Any route: ``request("GET", "/platform/v1/project")``."""
        return self._do(method, path, body)

    def supabase(self, **options):
        """A supabase-py client for tables, auth, storage and realtime (``pip install supabase``)."""
        from supabase import create_client as _sb  # noqa: PLC0415

        return _sb(self.url, self.key, **options)


def create_client(url, key, **options):
    """A client for a Forkbase server."""
    return Client(url, key, **options)


# ---- inside a job ------------------------------------------------------------------------------------------------


class Suspend(Exception):
    """Raised by ``sleep`` to end this attempt until the sleep is over; Forkbase starts the job again then."""

    def __init__(self, until):
        super().__init__(f"sleeping until {until}")
        self.until = until


def _in_job(what):
    if not _env.get("FORKBASE_JOB_TOKEN"):
        raise RuntimeError(f"{what}() works inside a Forkbase job")


def _self(method, path, body=None):
    status, v = _request(_env["FORKBASE_URL"], _env["FORKBASE_JOB_TOKEN"], method, path, body)
    if status >= 400 and status != 404:
        raise _fail(method, path, status, v)
    return status, v


def step(name, fn):
    """Runs ``fn`` once per job: on a retry, a step that finished returns what it returned then. Results must be JSON."""
    _in_job("step")
    path = f"/jobs/v1/self/steps/{_q(name)}"
    status, got = _self("GET", path)
    if status == 200:
        return got["result"]
    result = fn()
    _self("PUT", path, {"result": result})
    return result


def sleep(name, seconds):
    """Ends this attempt and starts the job again after ``seconds`` (no process waits meanwhile)."""
    _in_job("sleep")
    path = f"/jobs/v1/self/steps/{_q('sleep:' + name)}"
    status, got = _self("GET", path)
    if status == 200:
        until = got["result"]["until"]
    else:
        until = int(time.time() * 1000) + int(max(0, seconds) * 1000)
        _self("PUT", path, {"result": {"until": until}})
    if time.time() * 1000 < until:
        raise Suspend(until)


def sql(query, params=None):
    """SQL in the job's world (functions deployed with an agent): ``{"columns", "rows", ...}``."""
    run = _env.get("FORKBASE_RUN_ID")
    if not run:
        raise RuntimeError("sql() needs a function deployed with an agent: its jobs work in a world")
    path = f"/agents/v1/runs/{_q(run)}/sql"
    status, v = _request(_env["FORKBASE_URL"], _env.get("FORKBASE_RUN_TOKEN"), "POST", path, {"sql": query, "params": params or []})
    if status >= 400:
        raise _fail("POST", path, status, v)
    return v


def respond(body=None, status=200, headers=None):
    """A function called over HTTP answers with this to set the status and headers: ``return respond({"made": 1}, status=201)``."""
    return {"$forkbase_response": {"status": status, "headers": headers or {}, "body": body}}


def _call_as_caller(method, path, body=None):
    """Calls this server as the app's caller (a call over HTTP): their key and token, their grants and row-level security."""
    key = _env.get("FORKBASE_CALLER_APIKEY")
    if not key:
        raise RuntimeError("ctx.call() works in a call over HTTP from an app (the service key's calls have no caller to act as)")
    h = {"apikey": key, "authorization": f"Bearer {_env.get('FORKBASE_CALLER_TOKEN') or key}"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        h["content-type"] = "application/json"
    req = urllib.request.Request(_env["FORKBASE_URL"] + path, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            text, status = r.read().decode(), r.status
    except urllib.error.HTTPError as e:
        text, status = e.read().decode(), e.code
    try:
        v = json.loads(text) if text else None
    except ValueError:
        v = text
    if status >= 400:
        raise _fail(method, path, status, v)
    return v


class Context:
    """The job: its payload, ids, attempt, its world (or None), and the helpers above."""

    def __init__(self, payload=None):
        _in_job("context")
        if payload is None and _env.get("FORKBASE_PAYLOAD_FILE"):
            with open(_env["FORKBASE_PAYLOAD_FILE"], encoding="utf-8") as f:
                payload = json.loads(f.read() or "null")
        self.payload = payload
        self.job = {"id": _env.get("FORKBASE_JOB_ID"), "attempt": int(_env.get("FORKBASE_ATTEMPT", "1")), "function": _env.get("FORKBASE_FUNCTION")}
        self.run = (
            {"id": _env["FORKBASE_RUN_ID"], "database_url": _env.get("DATABASE_URL"), "token": _env.get("FORKBASE_RUN_TOKEN")}
            if _env.get("FORKBASE_RUN_ID")
            else None
        )
        request = None
        if _env.get("FORKBASE_REQUEST_FILE"):
            with open(_env["FORKBASE_REQUEST_FILE"], encoding="utf-8") as f:
                request = json.loads(f.read() or "null")
        # a call over HTTP: its request (the caller's keys and cookies left out) and caller; None for other jobs
        self.request = {k: request.get(k) for k in ("method", "path", "query", "headers")} if request else None
        self.caller = request.get("caller") if request else None
        self.call = _call_as_caller
        self.url = _env.get("FORKBASE_URL")
        self.step = step
        self.sleep = sleep
        self.sql = sql


def context(payload=None):
    return Context(payload)


def _limit_memory():
    mb = int(_env.get("FORKBASE_MEMORY_MB", "0") or 0)
    if mb <= 0:
        return
    try:
        import resource, sys  # noqa: E401, PLC0415

        if sys.platform.startswith("linux"):
            resource.setrlimit(resource.RLIMIT_AS, (mb * 1024 * 1024, mb * 1024 * 1024))
    except Exception:  # noqa: BLE001
        pass
