"""Forkbase for Python, standard library only.

- ``create_client(url, key)``: agents' runs (each a world of its own; propose; review) and jobs. The key is the
  service_role key (servers only) or an agent's ``fba_`` token. Tables, auth, storage and realtime speak Supabase's
  APIs: ``client.supabase()`` gives a supabase-py client for them (``pip install supabase``).
- ``client.chat``: threads with a declared agent, as a person (their access token, with the anon key) or for one
  (``user_id=``, with the service key).
- Inside a job (a function Forkbase runs), ``step``, ``sleep``, ``sql`` and ``context`` are the job's own helpers.
"""
import json, os, time, urllib.error, urllib.parse, urllib.request

__all__ = ["create_client", "Client", "Run", "Session", "SessionTools", "ForkbaseError", "Memory", "Suspend", "step", "sleep", "sql", "context", "respond"]
__version__ = "0.11.0"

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


# ---- the agent toolkit -------------------------------------------------------------------------------------------

_GROUPS = {
    "sql": ["describe_schema", "sql_query", "sql_execute", "run_changes", "get_run"],
    "memory": ["memory_search", "memory_profile", "memory_add", "memory_update", "memory_forget"],
    "actions": ["email_send", "slack_post", "http_request"],
}
_DEFAULT_GROUPS = ("sql", "memory", "actions", "mcp", "accounts")


def _group_of(name):
    for g, names in _GROUPS.items():
        if name in names:
            return g
    return "accounts" if name.startswith("account_") else "mcp"


def _sub_of(token):
    # a JWT's ``sub``, unchecked: only the default memory scope of a session that acts as a person
    import base64  # noqa: PLC0415

    try:
        part = str(token).split(".")[1]
        return json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))["sub"]
    except Exception:  # noqa: BLE001
        return None


def _result_of(r):
    if isinstance(r.get("structuredContent"), dict):
        return r["structuredContent"]
    text = "\n".join(p.get("text", "") for p in r.get("content") or [] if p.get("type") == "text")
    try:
        return json.loads(text)
    except ValueError:
        return text


class SessionTools:
    """The tools of a session: definitions in each model API's format, and calls that run in the session's run."""

    def __init__(self, session, tools):
        self._s = session
        #: The tools as MCP lists them: ``{"name", "description", "inputSchema", "annotations"}``.
        self.list = tools

    def openai(self):
        """Tool definitions for OpenAI Chat Completions."""
        return [{"type": "function", "function": {"name": t["name"], "description": t["description"], "parameters": t["inputSchema"]}} for t in self.list]

    def responses(self):
        """Tool definitions for the OpenAI Responses API."""
        return [{"type": "function", "name": t["name"], "description": t["description"], "parameters": t["inputSchema"]} for t in self.list]

    def anthropic(self):
        """Tool definitions for Anthropic Messages."""
        return [{"name": t["name"], "description": t["description"], "input_schema": t["inputSchema"]} for t in self.list]

    def has(self, name):
        return any(t["name"] == name for t in self.list)

    def call(self, name, args=None):
        """Runs one tool in the session's run (recorded in its ledger) and returns its result. A tool that fails raises
        ``ForkbaseError`` with ``code == "tool_error"``: give its message to the model."""
        if not self.has(name):
            raise ForkbaseError(400, "unknown_tool", f"the session has no tool {name}")
        r = self._s._rpc("tools/call", {"name": name, "arguments": self._s._fill(name, args or {})})
        if r.get("isError"):
            raise ForkbaseError(200, "tool_error", str(_result_of(r)), r)
        return _result_of(r)

    async def acall(self, name, args=None):
        """``call`` for asyncio code (runs in a worker thread)."""
        import asyncio  # noqa: PLC0415

        return await asyncio.to_thread(self.call, name, args)

    def _answer(self, name, args):
        try:
            v = self.call(name, args)
            return (v if isinstance(v, str) else json.dumps(v)), False
        except ForkbaseError as e:
            return str(e), True

    @staticmethod
    def _args(raw):
        if isinstance(raw, dict):
            return raw
        try:
            return json.loads(raw) if raw else {}
        except ValueError:
            return {}

    @staticmethod
    def _get(o, k, default=None):
        return o.get(k, default) if isinstance(o, dict) else getattr(o, k, default)

    def run_openai(self, message):
        """Answers an OpenAI Chat Completions message's ``tool_calls`` (a dict or the SDK's object): the
        ``role: "tool"`` messages to send back."""
        g = self._get
        out = []
        for c in g(message, "tool_calls") or []:
            fn = g(c, "function")
            content, _ = self._answer(g(fn, "name"), self._args(g(fn, "arguments")))
            out.append({"role": "tool", "tool_call_id": g(c, "id"), "content": content})
        return out

    def run_responses(self, output):
        """Answers the ``function_call`` items of a Responses ``output``: the ``function_call_output`` items."""
        g = self._get
        out = []
        for item in output or []:
            if g(item, "type") != "function_call":
                continue
            content, _ = self._answer(g(item, "name"), self._args(g(item, "arguments")))
            out.append({"type": "function_call_output", "call_id": g(item, "call_id"), "output": content})
        return out

    def run_anthropic(self, message):
        """Answers an Anthropic message's ``tool_use`` blocks: the ``user`` message of ``tool_result`` blocks."""
        g = self._get
        content = []
        for b in g(message, "content") or []:
            if g(b, "type") != "tool_use":
                continue
            text, err = self._answer(g(b, "name"), g(b, "input") or {})
            block = {"type": "tool_result", "tool_use_id": g(b, "id"), "content": text}
            if err:
                block["is_error"] = True
            content.append(block)
        return {"role": "user", "content": content}


class Session:
    """An agent's turn in a run, ready for any framework: the run, its tools in each model API's format, the model
    gateway and the run's MCP endpoint. ``finish()`` proposes it. ``with`` (or ``async with``) a session proposes it
    when the block ends and discards it on an exception. Made by ``client.agents.session(...)``."""

    def __init__(self, client, run, thread=None, user_id=None, groups=_DEFAULT_GROUPS):
        self._c = client
        #: The run: ``id``, ``token``, ``database_url``.
        self.run = run
        self.thread = thread
        self.user_id = user_id
        self._groups = tuple(groups)
        self._id = 0
        #: The model gateway with the run's token: pass to the provider's SDK.
        self.llm = {
            "anthropic": {"base_url": f"{client.url}/llm", "api_key": run.token},
            "openai": {"base_url": f"{client.url}/llm/v1", "api_key": run.token},
        }
        #: The run's own MCP endpoint (its tools, no OAuth).
        self.mcp = {"url": f"{client.url}/mcp", "headers": {"authorization": f"Bearer {run.token}"}}
        self.tools = SessionTools(self, [])
        #: The outcome of ``finish()``, once called.
        self.finished = None

    def _rpc(self, method, params):
        self._id += 1
        status, v = self._c._raw("POST", "/mcp", {"jsonrpc": "2.0", "id": self._id, "method": method, "params": params}, self.run.token)
        if status >= 400:
            raise _fail("POST", f"/mcp {method}", status, v)
        if isinstance(v, dict) and v.get("error"):
            raise ForkbaseError(status, "mcp_error", f"{method}: {v['error'].get('message')}", v)
        return v["result"]

    def _load(self):
        tools = [t for t in self._rpc("tools/list", {}).get("tools") or [] if _group_of(t["name"]) in self._groups]
        if self.user_id or self.thread:
            # with a default scope, a memory tool's scope is the model's to leave out
            for t in tools:
                schema = t.get("inputSchema") or {}
                if t["name"].startswith("memory_") and isinstance(schema.get("required"), list):
                    t["inputSchema"] = {**schema, "required": [r for r in schema["required"] if r != "scope"]}
        self.tools = SessionTools(self, tools)
        return self

    def _fill(self, name, args):
        # a memory tool without a scope gets the session's person and thread
        if not name.startswith("memory_") or args.get("scope"):
            return args
        t = next((t for t in self.tools.list if t["name"] == name), {})
        if "scope" not in (t.get("inputSchema") or {}).get("properties", {}):
            return args
        scope = _compact({"user_id": self.user_id, "thread": self.thread})
        return {**args, "scope": scope} if scope else args

    def log(self, entries):
        """Adds the framework's own steps to the run's ledger: one entry or a list of
        ``{"kind": "step" | "tool" | "handoff" | "note", "summary", "name"?, "ok"?, "duration_ms"?, "detail"?}``."""
        entries = entries if isinstance(entries, list) else [entries]
        body = {"entries": [_compact({"kind": "step", **e}) for e in entries]}
        return self._c._do("POST", f"/agents/v1/runs/{_q(self.run.id)}/ledger", body, self.run.token)

    def checkpoint(self, name):
        """Names the run's world as it is now: ``{"name", "at"}``."""
        return self._c._do("POST", f"/agents/v1/runs/{_q(self.run.id)}/checkpoints", {"name": name}, self.run.token)

    def restore(self, checkpoint):
        """Puts the run's world back as it was at a checkpoint."""
        return self._c._do("POST", f"/agents/v1/runs/{_q(self.run.id)}/restore", {"checkpoint": checkpoint}, self.run.token)

    def finish(self, error=None):
        """Proposes the run (``merged``, ``held`` with ``reasons``, or ``conflict``), or with ``error`` discards it
        (``{"status": "discarded"}``). A second call answers the first's outcome."""
        if self.finished is not None:
            return self.finished
        if error is not None:
            try:
                self.run.discard()
            except Exception:  # noqa: BLE001
                pass
            self.finished = {"status": "discarded", "error": str(error)}
        else:
            self.finished = self.run.propose()
        return self.finished

    def discard(self):
        return self.finish(error="discarded")

    def __enter__(self):
        return self

    def __exit__(self, kind, err, tb):
        self.finish(error=err if kind is not None else None)
        return False

    async def __aenter__(self):
        return self

    async def __aexit__(self, kind, err, tb):
        import asyncio  # noqa: PLC0415

        await asyncio.to_thread(self.finish, err if kind is not None else None)
        return False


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

    def session(self, intent=None, agent=None, user=None, thread=None, parent=None, tools=None, ttl_seconds=None, meta=None, policy=None):
        """Starts a session: a run with the toolkit around it (see ``Session``). ``user={"token": ...}`` acts as a
        signed-in person (their row-level security judges the merge) and scopes memory to them (``{"id": ...}`` scopes
        memory only); ``thread`` and ``parent`` group a conversation's runs; ``tools`` picks groups: ``sql``,
        ``memory``, ``actions``, ``mcp`` (default all)."""
        user = user or {}
        if user.get("id") and not user.get("token"):
            # a person named by id only goes in meta.user_id: the run's MCP tools default memory's scope to it
            meta = {**(meta or {}), "user_id": user["id"]}
        body = _compact({"intent": intent, "agent": agent, "thread": thread, "parent": parent, "meta": meta, "policy": policy, "ttl_seconds": ttl_seconds})
        if user.get("token"):
            body["act_as"] = {"user_token": user["token"]}
        run = Run(self._c, self._c._do("POST", "/agents/v1/runs", body))
        user_id = user.get("id") or (_sub_of(user["token"]) if user.get("token") else None)
        s = Session(self._c, run, thread=thread, user_id=user_id, groups=tools or _DEFAULT_GROUPS)
        try:
            return s._load()
        except Exception:
            try:
                run.discard()
            except Exception:  # noqa: BLE001
                pass
            raise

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


class Accounts:
    """People's linked accounts (Google, Microsoft, GitHub, Slack) through the gateway's OAuth connections. Each call
    takes the service key (``user_id=`` names the person) or, with ``token=``, a person's access token for their own."""

    def __init__(self, c):
        self._c = c

    def link(self, provider, user_id=None, scopes=None, redirect_to=None, token=None):
        """Start linking: ``{"url": ...}`` to send the person's browser to; the provider sends it back to ``redirect_to``."""
        body = {k: v for k, v in {"provider": provider, "user_id": user_id, "scopes": scopes, "redirect_to": redirect_to}.items() if v is not None}
        return self._c._do("POST", "/gateway/v1/accounts/link", body, token=token)

    def list(self, user_id=None, provider=None, token=None):
        q = {k: v for k, v in {"user_id": user_id, "provider": provider}.items() if v}
        return self._c._do("GET", "/gateway/v1/accounts" + (f"?{urllib.parse.urlencode(q)}" if q else ""), token=token)["accounts"]

    def get(self, account_id, token=None):
        return self._c._do("GET", f"/gateway/v1/accounts/{_q(account_id)}", token=token)

    def unlink(self, account_id, token=None):
        """Revokes the provider's token where it can, and forgets the account."""
        return self._c._do("DELETE", f"/gateway/v1/accounts/{_q(account_id)}", token=token)

    def test(self, account_id, token=None):
        return self._c._do("POST", f"/gateway/v1/accounts/{_q(account_id)}/test", token=token)

    def request(self, run, provider=None, path=None, action=None, args=None, account=None, token=None):
        """A read with the run's person's account: ``path=`` on ``provider``, or a typed read (``action=
        "google.calendar.list_events", args={...}``). The body comes back marked ``untrusted``."""
        body = {k: v for k, v in {"run": run, "provider": provider, "path": path, "action": action, "args": args, "account": account}.items() if v is not None}
        return self._c._do("POST", "/gateway/v1/accounts/request", body, token=token)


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
        self.accounts = Accounts(self)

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
