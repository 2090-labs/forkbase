"""Forkbase for the OpenAI Agents SDK: an agent run works in a Forkbase run, with the run's tools, its model calls
through Forkbase's model gateway, and one proposal at the end.

```python
from agents import Agent
from forkbase import create_client
from forkbase.integrations.openai_agents import run_in_forkbase

fb = create_client(url, agent_token)
agent = Agent(name="refunds", instructions="...", model="openai/gpt-5-mini")
result = await run_in_forkbase(agent, "Refund order 812", fb, intent="refund order 812")
result.final_output
result.forkbase["outcome"]   # {"status": "merged"}, "held" with reasons, "conflict", or "discarded"
```

- The model: every agent's model name (``"openai/gpt-5-mini"``, ``"anthropic/claude-haiku-5-5"``: Forkbase's
  ``provider/model`` ids) is called through the model gateway with the run's token, on Chat Completions (or
  ``api="responses"``). An agent whose ``model`` is a ``Model`` object keeps it, and its calls bypass Forkbase.
- The tools: the run's tools (``sql_query``, ``sql_execute``, ``describe_schema``, the queued actions, memory) are
  added to every agent of the run (handoffs included) as function tools. ``tools=["sql"]`` keeps some groups.
- The ledger: model calls are recorded by the gateway, the run's tools by the server; the agents' own function tools
  and each handoff are added as ``tool`` and ``handoff`` entries.
- Tracing: off for the run by default (``trace=False``). The SDK's exporter would send its key (here the run's token)
  to api.openai.com; pass ``trace=True`` only with your own trace processors. Never put an ``fbr_`` token in
  ``OPENAI_API_KEY``.
- The end: a finished run is proposed; an exception discards it and goes on. A run that stops for tool approvals
  (``result.interruptions``) stays open: resume with ``run_in_forkbase(agent, result.to_state(), fb, session=...)``.

Needs ``openai-agents`` (tested with 0.26.2): ``pip install "forkbase[openai-agents]"``.
"""
import asyncio
import json
import time

from agents import Agent, FunctionTool, RunConfig, RunHooks, Runner
from agents.models.openai_provider import OpenAIProvider
from openai import AsyncOpenAI

from .. import ForkbaseError

__all__ = ["run_in_forkbase", "run_in_forkbase_sync", "forkbase_tools", "forkbase_run_config"]


def forkbase_tools(session):
    """The session's tools as the SDK's function tools, each run in the session's run."""

    def one(t):
        async def invoke(ctx, args):
            try:
                parsed = json.loads(args) if args else {}
                out = await session.tools.acall(t["name"], parsed)
            except ForkbaseError as e:
                return f"Error: {e}"
            except ValueError as e:
                return f"Error: the arguments aren't JSON: {e}"
            return out if isinstance(out, str) else json.dumps(out, default=str)

        return FunctionTool(
            name=t["name"],
            description=t.get("description") or t["name"],
            params_json_schema=t.get("inputSchema") or {"type": "object", "properties": {}},
            on_invoke_tool=invoke,
            strict_json_schema=False,
        )

    return [one(t) for t in session.tools.list]


def forkbase_run_config(session, *, api="chat_completions", trace=False, base=None, client=None):
    """A ``RunConfig`` whose model provider is Forkbase's model gateway with the run's token. ``base`` is a
    ``RunConfig`` to start from; ``client`` an ``AsyncOpenAI`` for the gateway (made from the session if absent)."""
    if client is None:
        gw = session.llm["openai"]
        client = AsyncOpenAI(base_url=gw["base_url"], api_key=gw["api_key"])
    provider = OpenAIProvider(openai_client=client, use_responses=(api == "responses"))
    if base is None:
        return RunConfig(model_provider=provider, tracing_disabled=not trace)
    import dataclasses  # noqa: PLC0415

    return dataclasses.replace(base, model_provider=provider, tracing_disabled=base.tracing_disabled or not trace)


def _with_tools(agent, tools, seen):
    # every agent reachable by handoffs gets the run's tools (cloned: the caller's agents stay as they were)
    if id(agent) in seen:
        return seen[id(agent)]
    names = {t.name for t in tools}
    copy = agent.clone(tools=[t for t in agent.tools if getattr(t, "name", None) not in names] + tools)
    seen[id(agent)] = copy
    handoffs = []
    for h in agent.handoffs:
        handoffs.append(_with_tools(h, tools, seen) if isinstance(h, Agent) else h)
    copy.handoffs = handoffs
    return copy


class _Ledger(RunHooks):
    """The agents' own tool calls and handoffs, as client ledger entries (model calls and the run's tools are
    recorded by the server). Calls ``inner``'s hooks too."""

    def __init__(self, session, ours, inner=None):
        self._s = session
        self._ours = ours
        self._inner = inner
        self._started = {}

    async def _log(self, entry):
        try:
            await asyncio.to_thread(self._s.log, entry)
        except ForkbaseError:
            pass  # the ledger is a record; a refused entry doesn't stop the agent

    async def on_tool_start(self, context, agent, tool):
        self._started[(id(agent), tool.name)] = time.monotonic()
        if self._inner:
            await self._inner.on_tool_start(context, agent, tool)

    async def on_tool_end(self, context, agent, tool, result):
        began = self._started.pop((id(agent), tool.name), None)
        if tool.name not in self._ours:
            entry = {"kind": "tool", "name": tool.name, "summary": f"{agent.name}: {tool.name}", "detail": {"agent": agent.name}}
            if began is not None:
                entry["duration_ms"] = int((time.monotonic() - began) * 1000)
            await self._log(entry)
        if self._inner:
            await self._inner.on_tool_end(context, agent, tool, result)

    async def on_handoff(self, context, from_agent, to_agent):
        await self._log({"kind": "handoff", "summary": f"{from_agent.name} to {to_agent.name}", "detail": {"from": from_agent.name, "to": to_agent.name}})
        if self._inner:
            await self._inner.on_handoff(context, from_agent, to_agent)

    async def on_agent_start(self, context, agent):
        if self._inner:
            await self._inner.on_agent_start(context, agent)

    async def on_agent_end(self, context, agent, output):
        if self._inner:
            await self._inner.on_agent_end(context, agent, output)

    async def on_llm_start(self, context, agent, system_prompt, input_items):
        if self._inner:
            await self._inner.on_llm_start(context, agent, system_prompt, input_items)

    async def on_llm_end(self, context, agent, response):
        if self._inner:
            await self._inner.on_llm_end(context, agent, response)


async def run_in_forkbase(agent, input, client, *, intent=None, user=None, thread=None, parent=None, tools=None,
                          policy=None, ttl_seconds=None, session=None, api="chat_completions", trace=False,
                          run_config=None, hooks=None, **kw):
    """Runs ``agent`` (``Runner.run``) in a Forkbase run and proposes it at the end. Returns the SDK's result with
    ``result.forkbase = {"run", "outcome", "session"}``. ``session`` continues an open one (after interruptions)."""
    s = session
    if s is None:
        s = await asyncio.to_thread(
            client.agents.session, intent=intent or (input if isinstance(input, str) else None) or agent.name,
            user=user, thread=thread, parent=parent, tools=tools, policy=policy, ttl_seconds=ttl_seconds,
        )
    ours = forkbase_tools(s)
    gw = s.llm["openai"]
    llm = AsyncOpenAI(base_url=gw["base_url"], api_key=gw["api_key"])
    try:
        result = await Runner.run(
            _with_tools(agent, ours, {}), input,
            run_config=forkbase_run_config(s, api=api, trace=trace, base=run_config, client=llm),
            hooks=_Ledger(s, {t.name for t in ours}, hooks), **kw,
        )
    except BaseException as e:
        await asyncio.to_thread(s.finish, e)
        raise
    finally:
        await llm.close()
    if getattr(result, "interruptions", None):
        outcome = None  # waiting for approvals: the run stays open for the resume
    else:
        outcome = await asyncio.to_thread(s.finish)
    result.forkbase = {"run": s.run.id, "outcome": outcome, "session": s}
    return result


def run_in_forkbase_sync(agent, input, client, **kw):
    """``run_in_forkbase`` for code without an event loop."""
    return asyncio.run(run_in_forkbase(agent, input, client, **kw))
