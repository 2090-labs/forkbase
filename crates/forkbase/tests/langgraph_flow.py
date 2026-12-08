# The LangGraph adapter (forkbase.integrations.langgraph) against a running Forkbase; run by langgraph.rs.
# Prints the ids of its runs as JSON on the last line.
import asyncio, json, os
from typing import TypedDict
from langgraph.config import get_store
from langgraph.graph import END, START, StateGraph
from langgraph.types import Command, interrupt
from forkbase import ForkbaseError, create_client
from forkbase.integrations.langgraph import ForkbaseSaver, ForkbaseStore, forkbase_session, with_forkbase_run

fb = create_client(os.environ["URL"], os.environ["AGENT"])
saver, store = ForkbaseSaver(fb), ForkbaseStore(fb)


class S(TypedDict, total=False):
    ticket: int
    note: str
    fail: bool


def sql(config, q):
    return forkbase_session(config).run.sql(q)


def close(state, config):
    sql(config, f"insert into closed (id) values ({state['ticket']})")
    if state.get("fail"):
        raise RuntimeError("the model gave up")
    return {"note": "closed"}


def remember(state, config):
    st = get_store()
    st.put(("users", "dana", "prefs"), "tone", {"content": "Dana likes short answers"})
    st.put(("users", "dana", "prefs"), "limits", {"max_words": 50, "lang": "en"})
    got = st.get(("users", "dana", "prefs"), "limits")
    assert got and got.value == {"max_words": 50, "lang": "en"}, got
    st.put(("users", "dana", "prefs"), "limits", {"max_words": 80, "lang": "en"})
    return {}


def approve(state, config):
    ok = interrupt({"close": state["ticket"]})
    assert ok is True, ok
    return {"note": "approved"}


def after(state, config):
    sql(config, f"insert into closed (id) values ({state['ticket'] + 100})")
    return {"note": "done"}


def build(*steps):
    g = StateGraph(S)
    prev = START
    for name, fn in steps:
        g.add_node(name, fn)
        g.add_edge(prev, name)
        prev = name
    g.add_edge(prev, END)
    return g.compile(checkpointer=saver, store=store)


report = {}

# 1. the saver alone (no run): history kept on main, listed, read back, deleted
plain = StateGraph(S)
plain.add_node("n", lambda s: {"note": "plain"})
plain.add_edge(START, "n")
plain.add_edge("n", END)
plain = plain.compile(checkpointer=saver)
cfg = {"configurable": {"thread_id": "lg-plain"}}
assert plain.invoke({"ticket": 0}, cfg)["note"] == "plain"
state = plain.get_state(cfg)
assert state.values["note"] == "plain" and not state.next, state
hist = list(plain.get_state_history(cfg))
assert len(hist) >= 3, hist
assert all("forkbase_run" not in h.metadata for h in hist), hist[0].metadata
assert list(saver.list(cfg, limit=1))[0].checkpoint["id"] == state.config["configurable"]["checkpoint_id"]
assert len(list(saver.list(cfg, filter={"source": "loop"}))) >= 1
saver.delete_thread("lg-plain")
assert saver.get_tuple(cfg) is None

# 2. one run per thread: a graph that finishes merges its run; store writes staged in it
app = with_forkbase_run(build(("close", close), ("remember", remember)), fb, intent="close ticket 1")
out = app.invoke({"ticket": 1}, {"configurable": {"thread_id": "lg-merge"}})
assert out["note"] == "closed", out
assert app.outcomes["lg-merge"]["status"] == "merged", app.outcomes
hist = list(app.get_state_history({"configurable": {"thread_id": "lg-merge"}}))
runs = {h.metadata.get("forkbase_run") for h in hist}
assert len(runs) == 1 and None not in runs, runs
report["merged"] = runs.pop()
# the store, read outside the run once merged
item = store.get(("users", "dana", "prefs"), "limits")
assert item and item.value == {"max_words": 80, "lang": "en"}, item
assert store.get(("users", "dana", "prefs"), "tone").value == {"content": "Dana likes short answers"}
found = store.search(("users", "dana"), filter={"max_words": {"$gte": 60}})
assert [i.key for i in found] == ["limits"], found
try:
    store.put(("users", "dana", "prefs"), "x", {"content": "outside"})
    raise AssertionError("a store write outside a run")
except ForkbaseError as e:
    assert e.code == "run_required", e

# 3. an interrupt keeps the run open; the resume continues it, then it merges
app = with_forkbase_run(build(("close", close), ("approve", approve), ("after", after)), fb, intent=lambda i: f"close ticket {i['ticket']}")
cfg = {"configurable": {"thread_id": "lg-hitl"}}
app.invoke({"ticket": 2}, cfg)
assert "lg-hitl" not in app.outcomes and app.get_state(cfg).next == ("approve",), app.get_state(cfg)
first = app._open["lg-hitl"].run.id
out = app.invoke(Command(resume=True), cfg)
assert out["note"] == "done", out
assert app.outcomes["lg-hitl"]["status"] == "merged", app.outcomes
runs = {h.metadata.get("forkbase_run") for h in app.get_state_history(cfg)}
assert runs == {first}, runs
report["hitl"] = first

# 4. time travel: rewinding to before "close" ran puts the run's data back, so the replay inserts the same key again
cfg = {"configurable": {"thread_id": "lg-tt"}}
app.invoke({"ticket": 3}, cfg)
before = next(h for h in app.get_state_history(cfg) if h.next == ("close",))
app.invoke(None, before.config)
assert app.get_state(cfg).next == ("approve",)
app.invoke(Command(resume=True), cfg)
assert app.outcomes["lg-tt"]["status"] == "merged", app.outcomes
runs = {h.metadata.get("forkbase_run") for h in app.get_state_history(cfg)}
assert len(runs) == 1 and None not in runs, runs
report["tt"] = runs.pop()

# 5. an exception discards the run
app = with_forkbase_run(build(("close", close)), fb, intent="breaks")
try:
    app.invoke({"ticket": 4, "fail": True}, {"configurable": {"thread_id": "lg-fail"}})
    raise AssertionError("no error")
except RuntimeError:
    pass
assert app.outcomes["lg-fail"]["status"] == "discarded", app.outcomes
report["discarded"] = list(app.get_state_history({"configurable": {"thread_id": "lg-fail"}}))[0].metadata["forkbase_run"]

# 6. asyncio
async def main():
    a = with_forkbase_run(build(("close", close)), fb, intent="async")
    out = await a.ainvoke({"ticket": 5}, {"configurable": {"thread_id": "lg-async"}})
    assert out["note"] == "closed" and a.outcomes["lg-async"]["status"] == "merged", a.outcomes
    return [h async for h in a.aget_state_history({"configurable": {"thread_id": "lg-async"}})]
assert len(asyncio.run(main())) >= 3

# 7. stream
app = with_forkbase_run(build(("close", close)), fb, intent="stream")
chunks = list(app.stream({"ticket": 6}, {"configurable": {"thread_id": "lg-stream"}}, stream_mode="updates"))
assert chunks and app.outcomes["lg-stream"]["status"] == "merged", (chunks, app.outcomes)
print(json.dumps(report))
