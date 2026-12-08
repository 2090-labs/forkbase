# The OpenAI Agents adapter (forkbase.integrations.openai_agents) against a running Forkbase; run by adapters.rs.
import asyncio, json, os
from agents import Agent, function_tool
from agents.exceptions import MaxTurnsExceeded
from forkbase import create_client
from forkbase.integrations.openai_agents import run_in_forkbase, run_in_forkbase_sync

fb = create_client(os.environ["URL"], os.environ["AGENT"])
report = {}


@function_tool
def lookup(order: int) -> str:
    """Looks up an order."""
    return json.dumps({"order": order, "status": "delivered"})


closer = Agent(name="closer", model="openai/gpt-stub",
               instructions='closer\nDO sql_execute {"sql": "insert into closed (id) values (201)"}\nDO memory_add {"content": "Omar wants refunds to his card"}')
triage = Agent(name="triage", model="openai/gpt-stub", tools=[lookup], handoffs=[closer],
               instructions='triage\nDO lookup {"order": 7}\nDO transfer_to_closer {}')

# 1. a run with a function tool, a handoff and the run's tools; merged at the end
r = asyncio.run(run_in_forkbase(triage, "Close order 201", fb, intent="close 201", thread="oa-1", user={"id": "omar"}))
assert r.final_output == "done: closer", r.final_output
assert r.forkbase["outcome"]["status"] == "merged", r.forkbase
assert [t.name for t in triage.tools] == ["lookup"], "the caller's agent is unchanged"
report["merged"] = r.forkbase["run"]

# 2. an exception discards the run (and goes on)
breaker = Agent(name="breaker", model="openai/gpt-stub",
                instructions='breaker\nDO sql_execute {"sql": "insert into closed (id) values (202)"}\nDO sql_query {"sql": "select 1"}')
try:
    run_in_forkbase_sync(breaker, "break", fb, intent="breaks", max_turns=1)
    raise AssertionError("no error")
except MaxTurnsExceeded:
    pass

# 3. a refused tool call goes back to the model, and only some tool groups
reader = Agent(name="reader", model="openai/gpt-stub", instructions='reader\nDO sql_query {"sql": "delete from closed"}')
r = run_in_forkbase_sync(reader, "read", fb, intent="read only", tools=["sql"])
assert r.forkbase["outcome"]["status"] == "merged", r.forkbase
tool_out = [i for i in r.new_items if i.type == "tool_call_output_item"]
assert tool_out and "Error" in str(tool_out[0].output), tool_out

# 4. a tool that needs approval stops the run without proposing it; the resume continues the same run
@function_tool(needs_approval=True)
def refund(order: int) -> str:
    """Refunds an order."""
    return "refunded"


approver = Agent(name="approver", model="openai/gpt-stub", tools=[refund],
                 instructions='approver\nDO refund {"order": 204}\nDO sql_execute {"sql": "insert into closed (id) values (204)"}')


async def approvals():
    r = await run_in_forkbase(approver, "refund 204", fb, intent="refund 204")
    assert r.interruptions and r.forkbase["outcome"] is None, (r.interruptions, r.forkbase)
    state = r.to_state()
    for i in r.interruptions:
        state.approve(i)
    r2 = await run_in_forkbase(approver, state, fb, session=r.forkbase["session"])
    assert r2.forkbase["run"] == r.forkbase["run"] and r2.forkbase["outcome"]["status"] == "merged", r2.forkbase
    return r2.forkbase["run"]
report["approved"] = asyncio.run(approvals())
print(json.dumps(report))
