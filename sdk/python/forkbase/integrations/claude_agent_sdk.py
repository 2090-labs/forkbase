"""Forkbase for the Claude Agent SDK: an agent's turn works in a Forkbase run, with the run's tools as its only tools,
its model calls through Forkbase's model gateway, and one proposal at the end.

```python
from forkbase import create_client
from forkbase.integrations.claude_agent_sdk import run_in_forkbase

fb = create_client(url, agent_token)
out = await run_in_forkbase("Close tickets untouched for 30 days", fb, model="anthropic/claude-sonnet-5-5",
                            intent="close stale tickets")
out["result"].result     # the agent's last answer
out["outcome"]           # {"status": "merged"}, "held" with reasons, "conflict", or "discarded"
```

``forkbase_options(session, model=...)`` builds the ``ClaudeAgentOptions`` for your own ``query()`` or
``ClaudeSDKClient``: the model at the gateway (``ANTHROPIC_BASE_URL`` = ``<forkbase>/llm``, the run's token as the
key, every model the CLI uses set to ``model``), the run's MCP endpoint as the server ``forkbase`` and its tools the
only ones (``tools=[]``, ``setting_sources=[]``, ``strict_mcp_config``, ``permission_mode="dontAsk"`` and a
``PreToolUse`` hook that denies the rest), and ``tool`` ledger entries for any tool of yours you allow.

Needs ``claude-agent-sdk`` (tested with 0.2.190): ``pip install "forkbase[claude-agent-sdk]"``.
"""
import asyncio
import dataclasses

from claude_agent_sdk import ClaudeAgentOptions, HookMatcher, ResultMessage, query

__all__ = ["forkbase_options", "run_in_forkbase"]

_PREFIX = "mcp__forkbase__"


def forkbase_options(session, *, model, options=None):
    """``ClaudeAgentOptions`` that put the agent in the session's run. ``options`` (a ``ClaudeAgentOptions``) is
    started from: its ``hooks``, ``mcp_servers``, ``allowed_tools`` and ``env`` are added to, the rest kept."""
    if not model:
        raise ValueError("forkbase_options: a model, as Forkbase's provider/model id (anthropic/claude-...)")
    base = options or ClaudeAgentOptions()
    extra_allowed = list(base.allowed_tools or [])

    def allowed(name):
        return name.startswith(_PREFIX) or any(name.startswith(p[:-1]) if p.endswith("*") else name == p for p in extra_allowed)

    async def deny(input, tool_use_id, context):
        if allowed(input["tool_name"]):
            return {}
        return {"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": f"{input['tool_name']} is outside the Forkbase run; only its tools are allowed",
        }}

    async def ledger(input, tool_use_id, context):
        if input["tool_name"].startswith(_PREFIX):
            return {}  # the server records the run's own tools
        entry = {"kind": "tool", "name": input["tool_name"], "summary": input["tool_name"], "detail": {"tool_use_id": tool_use_id}}
        if input.get("duration_ms") is not None:
            entry["duration_ms"] = input["duration_ms"]
        try:
            await asyncio.to_thread(session.log, entry)
        except Exception:  # noqa: BLE001
            pass  # the ledger is a record; a refused entry doesn't stop the agent
        return {}

    hooks = dict(base.hooks or {})
    hooks["PreToolUse"] = [HookMatcher(hooks=[deny])] + list(hooks.get("PreToolUse") or [])
    hooks["PostToolUse"] = [HookMatcher(hooks=[ledger])] + list(hooks.get("PostToolUse") or [])
    gw = session.llm["anthropic"]
    env = {
        **(base.env or {}),
        "ANTHROPIC_BASE_URL": gw["base_url"],
        "ANTHROPIC_API_KEY": gw["api_key"],
        # a bearer token in the parent's environment would be sent instead of the run's key
        "ANTHROPIC_AUTH_TOKEN": "",
        "ANTHROPIC_MODEL": model,
        "ANTHROPIC_DEFAULT_HAIKU_MODEL": model,
        "ANTHROPIC_DEFAULT_SONNET_MODEL": model,
        "ANTHROPIC_DEFAULT_OPUS_MODEL": model,
        "ANTHROPIC_SMALL_FAST_MODEL": model,
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    }
    servers = dict(base.mcp_servers) if isinstance(base.mcp_servers, dict) else {}
    servers["forkbase"] = {"type": "http", "url": session.mcp["url"], "headers": dict(session.mcp["headers"])}
    return dataclasses.replace(
        base,
        model=model,
        fallback_model=None,
        tools=[],
        allowed_tools=[f"{_PREFIX}*"] + extra_allowed,
        permission_mode="dontAsk",
        setting_sources=[],
        strict_mcp_config=True,
        env=env,
        mcp_servers=servers,
        hooks=hooks,
    )


async def run_in_forkbase(prompt, client, *, model, intent=None, agent=None, user=None, thread=None, parent=None,
                          tools=None, policy=None, ttl_seconds=None, options=None):
    """One ``query()`` in a new Forkbase run, proposed when the turn ends with success; an error result or an
    exception discards it. Answers ``{"result", "messages", "outcome", "run", "session"}``."""
    s = await asyncio.to_thread(
        client.agents.session, intent=intent or (prompt if isinstance(prompt, str) else None), agent=agent, user=user,
        thread=thread, parent=parent, tools=tools, policy=policy, ttl_seconds=ttl_seconds,
    )
    messages, result = [], None
    try:
        async for m in query(prompt=prompt, options=forkbase_options(s, model=model, options=options)):
            messages.append(m)
            if isinstance(m, ResultMessage):
                result = m
    except BaseException as e:
        await asyncio.to_thread(s.finish, e)
        raise
    if result is None or result.subtype != "success" or result.is_error:
        why = (result.result if result and result.subtype == "success" else result.subtype) if result else "no result"
        outcome = await asyncio.to_thread(s.finish, f"the agent's turn failed: {why}")
    else:
        outcome = await asyncio.to_thread(s.finish)
    return {"result": result, "messages": messages, "outcome": outcome, "run": s.run.id, "session": s}
