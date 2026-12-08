"""A support agent on LangGraph and Forkbase: it reads the customer's order with the run's SQL tool, asks a person
before refunding (a LangGraph interrupt), refunds in its run and remembers how the customer likes to be answered.
The run merges when the graph ends; nothing reaches the orders table before.

    FORKBASE_URL=http://127.0.0.1:8000 FORKBASE_AGENT=fba_... python support.py "Refund order 812, it arrived broken"
"""
import json
import os
import sys
from typing import TypedDict

from langgraph.config import get_store
from langgraph.graph import END, START, StateGraph
from langgraph.types import Command, interrupt
from openai import OpenAI

from forkbase import create_client
from forkbase.integrations.langgraph import ForkbaseSaver, ForkbaseStore, forkbase_session, with_forkbase_run

MODEL = os.environ.get("SUPPORT_MODEL", "openai/gpt-5-mini")
fb = create_client(os.environ.get("FORKBASE_URL", "http://127.0.0.1:8000"), os.environ["FORKBASE_AGENT"])


class State(TypedDict, total=False):
    customer: str
    request: str
    messages: list
    order: dict
    answer: str


def model(config):
    # the model gateway with the run's token: the provider's key stays in Forkbase, the call lands in the run's ledger
    gw = forkbase_session(config).llm["openai"]
    return OpenAI(base_url=gw["base_url"], api_key=gw["api_key"])


def look_up(state, config):
    """The model finds the order with the run's read-only SQL tool."""
    s = forkbase_session(config)
    tools = [t for t in s.tools.openai() if t["function"]["name"] in ("sql_query", "describe_schema")]
    prefs = get_store().get(("users", state["customer"], "prefs"), "tone")
    messages = [
        {"role": "system", "content": "You are a support agent. Find the order the customer means in the orders table "
         "(columns id, customer, item, amount, status), then answer with only its row as JSON."
         + (f" The customer prefers: {prefs.value['content']}" if prefs else "")},
        {"role": "user", "content": f"Customer {state['customer']}: {state['request']}"},
    ]
    llm = model(config)
    for _ in range(5):
        msg = llm.chat.completions.create(model=MODEL, messages=messages, tools=tools).choices[0].message
        messages.append(msg.model_dump(exclude_none=True))
        if not msg.tool_calls:
            break
        messages.extend(s.tools.run_openai(msg.model_dump()))
    order = json.loads(messages[-1]["content"].strip().strip("`").removeprefix("json"))
    return {"order": order, "messages": messages}


def approve(state, config):
    """A person says yes or no before any refund."""
    decision = interrupt({"refund": state["order"]})
    if decision != "yes":
        return Command(goto="answer", update={"answer": "No refund: a person declined it."})
    return Command(goto="refund")


def refund(state, config):
    run = forkbase_session(config).run
    run.sql("update orders set status = 'refunded' where id = $1 and status <> 'refunded'", [state["order"]["id"]])
    return {"answer": f"Refunded order {state['order']['id']} ({state['order']['item']})."}


def answer(state, config):
    # remembered for next time; staged with the run and merged with it
    get_store().put(("users", state["customer"], "prefs"), "tone", {"content": "short answers, no apologies"})
    return {}


builder = StateGraph(State)
builder.add_node("look_up", look_up)
builder.add_node("approve", approve, destinations=("refund", "answer"))
builder.add_node("refund", refund)
builder.add_node("answer", answer)
builder.add_edge(START, "look_up")
builder.add_edge("look_up", "approve")
builder.add_edge("refund", "answer")
builder.add_edge("answer", END)
graph = builder.compile(checkpointer=ForkbaseSaver(fb), store=ForkbaseStore(fb))
app = with_forkbase_run(graph, fb, intent=lambda i: f"support: {i['request']}", user={"id": "dana"})

if __name__ == "__main__":
    request = sys.argv[1] if len(sys.argv) > 1 else "Refund order 812, it arrived broken"
    config = {"configurable": {"thread_id": "support-dana-1"}}
    app.invoke({"customer": "dana", "request": request}, config)
    pending = app.get_state(config)
    if pending.next:
        print("The agent asks:", json.dumps(pending.tasks[0].interrupts[0].value))
        yes = input("Refund it? [yes/no] ").strip()
        app.invoke(Command(resume=yes), config)
    final = app.get_state(config).values
    print(final.get("answer"))
    print("run:", app.outcomes["support-dana-1"])
