# The Claude Agent SDK adapter (forkbase.integrations.claude_agent_sdk) against the scripted provider.
import asyncio, json, os
from forkbase import create_client
from forkbase.integrations.claude_agent_sdk import run_in_forkbase
from claude_agent_sdk import ClaudeAgentOptions

fb = create_client(os.environ["URL"], os.environ["AGENT"])


async def main():
    out = await run_in_forkbase(
        "Close 601", fb, model="anthropic/claude-stub", intent="close 601", thread="clpy-1", user={"id": "kim"},
        options=ClaudeAgentOptions(
            system_prompt='AGENT pycloser\nDO sql_execute {"sql": "insert into closed (id) values (601)"}\nDO memory_add {"content": "Kim likes tea"}\nDO Bash {"command": "ls"}',
            max_turns=8,
        ),
    )
    r = out["result"]
    assert r.subtype == "success" and r.result == "done: pycloser", r
    assert out["outcome"]["status"] == "merged", out["outcome"]
    print(json.dumps({"merged": out["run"]}))


asyncio.run(main())
