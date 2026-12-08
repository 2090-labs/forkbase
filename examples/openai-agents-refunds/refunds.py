"""Refunds with the OpenAI Agents SDK on Forkbase: a triage agent checks the order with a function tool and hands off
to a refunds agent, which refunds it with the run's SQL tool and remembers the customer's preference. Everything
happens in one Forkbase run, proposed when the agents are done: the policy merges it, or holds it for a person.

    FORKBASE_URL=http://127.0.0.1:8000 FORKBASE_AGENT=fba_... python refunds.py "Order 812 arrived broken, refund it"
"""
import asyncio
import os
import sys

from agents import Agent, function_tool

from forkbase import create_client
from forkbase.integrations.openai_agents import run_in_forkbase

MODEL = os.environ.get("REFUNDS_MODEL", "openai/gpt-5-mini")   # Forkbase's provider/model ids
fb = create_client(os.environ.get("FORKBASE_URL", "http://127.0.0.1:8000"), os.environ["FORKBASE_AGENT"])


@function_tool
def refund_rules(amount: float) -> str:
    """The refund rules for an order of this amount."""
    if amount > 500:
        return "Over $500: refund only with a photo of the damage."
    return "Refund in full to the original payment method."


refunds = Agent(
    name="refunds",
    model=MODEL,
    instructions=(
        "You refund orders. Use sql_execute to set the order's status to 'refunded' (one order, by id), then "
        "memory_add how the customer wants to be answered if they said so. Answer in one sentence."
    ),
)

triage = Agent(
    name="triage",
    model=MODEL,
    tools=[refund_rules],
    handoffs=[refunds],
    instructions=(
        "You read the customer's message, find the order with sql_query (table orders: id, customer, item, amount, "
        "status), check refund_rules for its amount, and hand off to refunds when a refund is allowed."
    ),
)


async def main(message):
    result = await run_in_forkbase(
        triage, message, fb,
        intent=f"refund request: {message}", user={"id": "dana"}, thread="dana-refunds",
    )
    print(result.final_output)
    print("run:", result.forkbase["run"], result.forkbase["outcome"])


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1] if len(sys.argv) > 1 else "Order 812 arrived broken, refund it"))
