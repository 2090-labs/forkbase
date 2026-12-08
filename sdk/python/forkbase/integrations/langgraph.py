"""Forkbase for LangGraph: each graph invocation works in a Forkbase run, its checkpoints are kept by Forkbase, and
rewinding a thread rewinds the run's data with it.

```python
from forkbase import create_client
from forkbase.integrations.langgraph import ForkbaseSaver, ForkbaseStore, with_forkbase_run, forkbase_session

fb = create_client(url, agent_token)
graph = builder.compile(checkpointer=ForkbaseSaver(fb), store=ForkbaseStore(fb))
app = with_forkbase_run(graph, fb, intent="answer support tickets")
app.invoke({"messages": [...]}, {"configurable": {"thread_id": "t_812"}})
```

- ``ForkbaseSaver``: LangGraph's checkpointer on ``/agents/v1/threads`` (kept on main, so a thread's history outlives
  its runs). Inside a run it also names the run's data at each checkpoint, so time travel restores it.
- ``ForkbaseStore``: LangGraph's long-term store on Forkbase memory. A namespace's ``("users", id)``, ``("threads", t)``,
  ``("agents", a)`` and ``("apps", a)`` labels are the memory's scope; writes inside a run are staged until it merges.
- ``with_forkbase_run(graph, client, ...)``: one Forkbase run per thread until the graph finishes. Nodes find the
  session with ``forkbase_session(config)``. A graph that stops at an ``interrupt`` keeps its run open and a resume
  continues it; a finished graph proposes the run (``app.outcomes[thread_id]``); an exception discards it. Invoking
  from an earlier ``checkpoint_id`` restores the run's data to that checkpoint before the graph replays.

Needs ``langgraph`` (tested with 1.2.25 and ``langgraph-checkpoint`` 4.3.2): ``pip install "forkbase[langgraph]"``.
"""
import asyncio
import base64
import contextvars
import json
import random

from langgraph.checkpoint.base import (
    WRITES_IDX_MAP,
    BaseCheckpointSaver,
    CheckpointTuple,
    get_checkpoint_id,
    get_checkpoint_metadata,
    writes_sort_key,
)
from langgraph.store.base import BaseStore, GetOp, Item, ListNamespacesOp, PutOp, SearchItem, SearchOp

from .. import ForkbaseError, _q

__all__ = ["ForkbaseSaver", "ForkbaseStore", "with_forkbase_run", "forkbase_session", "ForkbaseGraph"]

# the session of the invocation running now (set by ForkbaseGraph), for the saver and the store
_current = contextvars.ContextVar("forkbase_session", default=None)


def forkbase_session(config=None):
    """The Forkbase session of the graph invocation running now (from a node's ``config``, or the current one)."""
    if config:
        s = (config.get("configurable") or {}).get("forkbase")
        if s is not None:
            return s
    return _current.get()


def _enc(typed):
    kind, data = typed
    return {"type": kind, "data": base64.b64encode(data).decode()}


def _dec(v):
    return (v["type"], base64.b64decode(v["data"]))


def _plain(v):
    # metadata as JSON for listing and filtering; anything JSON can't hold becomes its text
    return json.loads(json.dumps(v, default=str))


class ForkbaseSaver(BaseCheckpointSaver):
    """LangGraph's checkpointer, kept by Forkbase. ``client`` is a ``forkbase`` client with an agent's ``fba_`` token
    (each agent sees its own threads) or the service key."""

    def __init__(self, client, *, serde=None):
        super().__init__(serde=serde)
        self._c = client

    def _do(self, method, path, body=None):
        # always the client's key: the thread is its owner's, whether read inside a run or outside one
        return self._c._do(method, f"/agents/v1/threads{path}", body)

    @staticmethod
    def _ids(config):
        c = config["configurable"]
        return c["thread_id"], c.get("checkpoint_ns", "")

    def _tuple(self, thread, ns, v):
        saved = v["checkpoint"]
        checkpoint = self.serde.loads_typed(_dec(saved["checkpoint"]))
        metadata = self.serde.loads_typed(_dec(saved["metadata"]))
        writes = sorted(v.get("writes") or [], key=lambda w: writes_sort_key(w.get("task_path") or "", w["task_id"], w["idx"]))
        cfg = {"configurable": {"thread_id": thread, "checkpoint_ns": ns, "checkpoint_id": v["id"]}}
        parent = {"configurable": {"thread_id": thread, "checkpoint_ns": ns, "checkpoint_id": v["parent_id"]}} if v.get("parent_id") else None
        return CheckpointTuple(
            config=cfg,
            checkpoint=checkpoint,
            metadata=metadata,
            parent_config=parent,
            pending_writes=[(w["task_id"], w["channel"], self.serde.loads_typed(_dec(w["value"]))) for w in writes],
        )

    def get_tuple(self, config):
        thread, ns = self._ids(config)
        cid = get_checkpoint_id(config) or "latest"
        try:
            v = self._do("GET", f"/{_q(thread)}/checkpoints/{_q(cid)}?ns={_q(ns)}")
        except ForkbaseError as e:
            if e.status == 404:
                return None
            raise
        return self._tuple(thread, ns, v)

    def list(self, config, *, filter=None, before=None, limit=None):
        if not config:
            raise ValueError("ForkbaseSaver.list needs a config with a thread_id")
        thread = config["configurable"]["thread_id"]
        ns = config["configurable"].get("checkpoint_ns")
        q = {"limit": 1000 if filter else (limit or 1000)}
        if ns is not None:
            q["ns"] = ns
        if before:
            q["before"] = get_checkpoint_id(before)
        listed = self._do("GET", f"/{_q(thread)}/checkpoints?" + "&".join(f"{k}={_q(v)}" for k, v in q.items()))["checkpoints"]
        n = 0
        for v in listed:
            if filter and any(v.get("metadata", {}).get(k) != x for k, x in filter.items()):
                continue
            if checkpoint_id := get_checkpoint_id(config):
                if v["id"] != checkpoint_id:
                    continue
            full = self._do("GET", f"/{_q(thread)}/checkpoints/{_q(v['id'])}?ns={_q(v['ns'])}")
            yield self._tuple(thread, v["ns"], full)
            n += 1
            if limit and n >= limit:
                return

    def put(self, config, checkpoint, metadata, new_versions):
        thread, ns = self._ids(config)
        meta = get_checkpoint_metadata(config, metadata)
        session = _current.get()
        if session is not None:
            meta = {**meta, "forkbase_run": session.run.id}
            # the run's data as it is now, named as the checkpoint: time travel restores it
            session.checkpoint(checkpoint["id"])
        body = {
            "ns": ns,
            "parent_id": config["configurable"].get("checkpoint_id"),
            "checkpoint": {"checkpoint": _enc(self.serde.dumps_typed(checkpoint)), "metadata": _enc(self.serde.dumps_typed(meta))},
            "metadata": _plain(meta),
        }
        if session is not None:
            body["run"] = session.run.id
        self._do("PUT", f"/{_q(thread)}/checkpoints/{_q(checkpoint['id'])}", body)
        return {"configurable": {"thread_id": thread, "checkpoint_ns": ns, "checkpoint_id": checkpoint["id"]}}

    def put_writes(self, config, writes, task_id, task_path=""):
        thread, ns = self._ids(config)
        cid = config["configurable"]["checkpoint_id"]
        rows = [
            {"idx": WRITES_IDX_MAP.get(channel, idx), "channel": channel, "value": _enc(self.serde.dumps_typed(value))}
            for idx, (channel, value) in enumerate(writes)
        ]
        if rows:
            self._do("PUT", f"/{_q(thread)}/checkpoints/{_q(cid)}/writes", {"ns": ns, "task_id": task_id, "task_path": task_path, "writes": rows})

    def delete_thread(self, thread_id):
        self._do("DELETE", f"/{_q(thread_id)}")

    def get_next_version(self, current, channel=None):
        # the Postgres saver's scheme: sortable strings
        if current is None:
            n = 0
        elif isinstance(current, int):
            n = current
        else:
            n = int(str(current).split(".")[0])
        return f"{n + 1:032}.{random.random():016}"

    # asyncio twins: the same calls in a worker thread, with the caller's session
    async def _thread(self, fn, *args, **kw):
        ctx = contextvars.copy_context()
        return await asyncio.to_thread(ctx.run, fn, *args, **kw)

    async def aget_tuple(self, config):
        return await self._thread(self.get_tuple, config)

    async def alist(self, config, *, filter=None, before=None, limit=None):
        for t in await self._thread(lambda: list(self.list(config, filter=filter, before=before, limit=limit))):
            yield t

    async def aput(self, config, checkpoint, metadata, new_versions):
        return await self._thread(self.put, config, checkpoint, metadata, new_versions)

    async def aput_writes(self, config, writes, task_id, task_path=""):
        return await self._thread(self.put_writes, config, writes, task_id, task_path)

    async def adelete_thread(self, thread_id):
        return await self._thread(self.delete_thread, thread_id)


_SCOPE_LABELS = {"users": "user_id", "threads": "thread", "agents": "agent", "apps": "app"}
_NS_TAG = "lg:ns="
_KEY_TAG = "lg:key="
_JSON_TAG = "lg:json"


def _scope_of(namespace):
    scope = {}
    for i in range(len(namespace) - 1):
        k = _SCOPE_LABELS.get(namespace[i])
        if k and k not in scope:
            scope[k] = namespace[i + 1]
    return scope or {"app": "langgraph"}


def _tags_of(m):
    tags = m.get("tags") or []
    return tags if isinstance(tags, list) else list(tags)


class ForkbaseStore(BaseStore):
    """LangGraph's long-term store on Forkbase memory. Reads use the client's key; writes need a run (inside
    ``with_forkbase_run``), where they are staged until it merges. ``search`` with a ``query`` is memory's search;
    without one it lists the scope. Namespaces can't be listed (``list_namespaces`` raises)."""

    supports_ttl = False

    def __init__(self, client, *, scan=500):
        self._c = client
        self._scan = scan

    def _memory(self, write=False):
        s = _current.get()
        if s is not None:
            return s.run.memory
        if write:
            raise ForkbaseError(403, "run_required", "ForkbaseStore writes inside a Forkbase run (with_forkbase_run)")
        return self._c.memory

    def _all(self, namespace):
        mem = self._memory()
        return mem.list(_scope_of(namespace), limit=self._scan).get("memories", [])

    def _find(self, namespace, key):
        ns, k = _NS_TAG + ".".join(namespace), _KEY_TAG + key
        for m in self._all(namespace):
            tags = _tags_of(m)
            if ns in tags and k in tags:
                return m
        return None

    @staticmethod
    def _value(m):
        if _JSON_TAG in _tags_of(m):
            try:
                return json.loads(m["content"])
            except ValueError:
                pass
        return {"content": m["content"]}

    @staticmethod
    def _key_ns(m):
        tags = _tags_of(m)
        key = next((t[len(_KEY_TAG):] for t in tags if t.startswith(_KEY_TAG)), m["id"])
        ns = next((tuple(t[len(_NS_TAG):].split(".")) for t in tags if t.startswith(_NS_TAG)), ())
        return key, ns

    def _item(self, m, score=None):
        from datetime import datetime, timezone  # noqa: PLC0415

        key, ns = self._key_ns(m)
        at = lambda ms: datetime.fromtimestamp((ms or 0) / 1000, tz=timezone.utc)  # noqa: E731
        created, updated = at(m.get("created_at")), at(m.get("updated_at"))
        if score is None:
            return Item(value=self._value(m), key=key, namespace=ns, created_at=created, updated_at=updated)
        return SearchItem(namespace=ns, key=key, value=self._value(m), created_at=created, updated_at=updated, score=score)

    @staticmethod
    def _matches(value, flt):
        ops = {"$eq": lambda a, b: a == b, "$ne": lambda a, b: a != b, "$gt": lambda a, b: a is not None and a > b,
               "$gte": lambda a, b: a is not None and a >= b, "$lt": lambda a, b: a is not None and a < b,
               "$lte": lambda a, b: a is not None and a <= b}
        for k, want in (flt or {}).items():
            got = value.get(k)
            if isinstance(want, dict) and want and all(o in ops for o in want):
                if not all(ops[o](got, x) for o, x in want.items()):
                    return False
            elif got != want:
                return False
        return True

    def _op(self, op):
        if isinstance(op, GetOp):
            m = self._find(op.namespace, op.key)
            return self._item(m) if m else None
        if isinstance(op, PutOp):
            mem = self._memory(write=True)
            old = self._find(op.namespace, op.key)
            if op.value is None:
                if old:
                    mem.forget(old["id"], reason="deleted from the LangGraph store")
                return None
            v = op.value
            plain = isinstance(v.get("content"), str) and len(v) == 1
            content = v["content"] if plain else json.dumps(v, sort_keys=True, default=str)
            if old:
                mem.update(old["id"], content=content)
            else:
                tags = [_NS_TAG + ".".join(op.namespace), _KEY_TAG + op.key] + ([] if plain else [_JSON_TAG])
                mem.add(content, _scope_of(op.namespace), kind="langgraph", tags=tags, dedup="add")
            return None
        if isinstance(op, SearchOp):
            prefix = _NS_TAG + ".".join(op.namespace_prefix)
            if op.query:
                hits = self._memory().search(op.query, _scope_of(op.namespace_prefix), k=min(100, op.limit + op.offset + 20)).get("memories", [])
            else:
                hits = self._all(op.namespace_prefix)
            out = []
            for m in hits:
                ns = next((t for t in _tags_of(m) if t.startswith(_NS_TAG)), "")
                if not (ns == prefix or ns.startswith(prefix + ".")) or not self._matches(self._value(m), op.filter):
                    continue
                out.append(self._item(m, score=m.get("score") if op.query else None) if op.query else self._item(m, score=None))
            out = out[op.offset : op.offset + op.limit]
            return [i if isinstance(i, SearchItem) else SearchItem(i.namespace, i.key, i.value, i.created_at, i.updated_at) for i in out]
        if isinstance(op, ListNamespacesOp):
            raise NotImplementedError("ForkbaseStore can't list namespaces: memory is read by scope")
        raise ValueError(f"unknown store operation {op!r}")

    def batch(self, ops):
        return [self._op(op) for op in ops]

    async def abatch(self, ops):
        ctx = contextvars.copy_context()
        return await asyncio.to_thread(ctx.run, self.batch, list(ops))


class ForkbaseGraph:
    """A compiled graph wrapped so each thread works in one Forkbase run (see ``with_forkbase_run``)."""

    def __init__(self, graph, client, *, intent=None, agent=None, user=None, tools=None, policy=None, ttl_seconds=None):
        self.graph = graph
        self._c = client
        self._opts = {"agent": agent, "user": user, "tools": tools, "policy": policy, "ttl_seconds": ttl_seconds}
        self._intent = intent
        self._open = {}  # thread id -> its open session
        self._last = {}  # thread id -> the last run's id (the next run's parent)
        #: The outcome of each thread's last run once proposed: ``merged``, ``held`` (with ``reasons``), ``conflict``,
        #: or ``discarded``.
        self.outcomes = {}

    def __getattr__(self, name):
        return getattr(self.graph, name)

    def _session(self, config, data):
        c = config.setdefault("configurable", {})
        thread = c.get("thread_id")
        if not thread:
            raise ValueError("with_forkbase_run: the config needs configurable.thread_id")
        s = self._open.get(thread)
        if s is None:
            intent = self._intent(data) if callable(self._intent) else (self._intent or f"LangGraph thread {thread}")
            s = self._c.agents.session(intent=intent, thread=thread, parent=self._last.get(thread), **self._opts)
            self._open[thread] = s
        elif data is None and c.get("checkpoint_id"):
            # time travel: put the run's data back as it was at that checkpoint before the graph replays from it
            latest = self.graph.checkpointer.get_tuple({"configurable": {"thread_id": thread, "checkpoint_ns": c.get("checkpoint_ns", "")}})
            if latest is not None and latest.config["configurable"]["checkpoint_id"] != c["checkpoint_id"]:
                s.restore(c["checkpoint_id"])
        c["forkbase"] = s
        c["forkbase_run"] = s.run.id
        return thread, s

    def _after(self, thread, s, config):
        state = self.graph.get_state({"configurable": {k: v for k, v in config["configurable"].items() if k not in ("forkbase", "checkpoint_id")}})
        if getattr(state, "interrupts", None) or any(getattr(t, "interrupts", None) for t in state.tasks or ()):
            return  # stopped at an interrupt: the run stays open for the resume
        self._open.pop(thread, None)
        self._last[thread] = s.run.id
        self.outcomes[thread] = s.finish()

    def _fail(self, thread, s, err):
        self._open.pop(thread, None)
        self._last[thread] = s.run.id
        self.outcomes[thread] = s.finish(error=err)

    def invoke(self, input, config=None, **kw):
        config = {**(config or {}), "configurable": dict((config or {}).get("configurable") or {})}
        thread, s = self._session(config, input)
        token = _current.set(s)
        try:
            out = self.graph.invoke(input, config, durability="sync", **kw)
        except BaseException as e:
            self._fail(thread, s, e)
            raise
        finally:
            _current.reset(token)
        self._after(thread, s, config)
        return out

    async def ainvoke(self, input, config=None, **kw):
        config = {**(config or {}), "configurable": dict((config or {}).get("configurable") or {})}
        thread, s = await asyncio.to_thread(self._session, config, input)
        token = _current.set(s)
        try:
            out = await self.graph.ainvoke(input, config, durability="sync", **kw)
        except BaseException as e:
            await asyncio.to_thread(self._fail, thread, s, e)
            raise
        finally:
            _current.reset(token)
        await asyncio.to_thread(self._after, thread, s, config)
        return out

    def stream(self, input, config=None, **kw):
        config = {**(config or {}), "configurable": dict((config or {}).get("configurable") or {})}
        thread, s = self._session(config, input)
        token = _current.set(s)
        try:
            yield from self.graph.stream(input, config, durability="sync", **kw)
        except BaseException as e:
            self._fail(thread, s, e)
            raise
        finally:
            _current.reset(token)
        self._after(thread, s, config)


def with_forkbase_run(graph, client, *, intent=None, agent=None, user=None, tools=None, policy=None, ttl_seconds=None):
    """Wraps a compiled graph so each thread works in one Forkbase run until the graph finishes: the run is proposed
    then (``app.outcomes[thread_id]``), discarded on an exception, and kept open across an ``interrupt`` so the resume
    continues it. ``intent`` is a string or a function of the input. The graph should use ``ForkbaseSaver`` for time
    travel to rewind the run's data."""
    return ForkbaseGraph(graph, client, intent=intent, agent=agent, user=user, tools=tools, policy=policy, ttl_seconds=ttl_seconds)
