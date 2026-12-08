"""Forkbase inside agent frameworks. Each module needs its framework installed (``pip install "forkbase[<name>]"``):

- ``forkbase.integrations.langgraph``: LangGraph's checkpointer and store on Forkbase, and one run per thread.
- ``forkbase.integrations.openai_agents``: an OpenAI Agents SDK run in a Forkbase run, with the run's tools and the model
  gateway.
- ``forkbase.integrations.claude_agent_sdk``: a Claude Agent SDK turn in a Forkbase run, the run's MCP tools its only
  tools.
"""
