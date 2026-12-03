// Triage one insurance claim, inside the agent run Forkbase gives this job.
//
// The app deploys this file twice: as `settle-small` (agent `claims_bot`, policy `small_claims`: its decision lands
// on its own) and as `review-large` (agent `claims_senior`, policy `large_claims`: every decision waits for a
// person). Same code; the policy decides what happens to its changes.
//
// Plain rules make the decision. Claude writes the note the customer reads when CLAIMS_LLM=gateway (through
// Forkbase's model gateway, with the run's own token: the Anthropic key stays in Forkbase as a connection, and the
// call's tokens and cost land on the run) or when ANTHROPIC_API_KEY is set (straight to Anthropic).
import { sql } from "@chronosdb/forkbase";

const COVERED = ["burst pipe", "water", "flood", "fire", "storm", "theft", "collision", "hail"];
const EXCLUDED = ["wear and tear", "mold", "pre-existing", "intentional", "racing"];
const DEDUCTIBLE = 25_000; // $250, in cents

export function decide(c) {
  const text = c.description.toLowerCase();
  const excluded = EXCLUDED.find((w) => text.includes(w));
  if (excluded) return { status: "denied", payout: 0, note: `Not covered: the policy excludes ${excluded}.` };
  const covered = COVERED.find((w) => text.includes(w));
  if (!covered) return { status: "needs_info", payout: 0, note: "No covered cause named. Ask the customer what happened." };
  const payout = Math.max(0, c.amount_cents - DEDUCTIBLE);
  return { status: "approved", payout, note: `Covered cause: ${covered}. Paid less the $250 deductible.` };
}

async function claudeNote(c, d) {
  const gateway = process.env.CLAIMS_LLM === "gateway" && process.env.FORKBASE_RUN_TOKEN;
  const key = gateway ? process.env.FORKBASE_RUN_TOKEN : process.env.ANTHROPIC_API_KEY;
  if (!key) return d.note;
  const url = gateway ? `${process.env.FORKBASE_URL}/llm/v1/messages` : "https://api.anthropic.com/v1/messages";
  try {
    const r = await fetch(url, {
      method: "POST",
      headers: { "x-api-key": key, "anthropic-version": "2023-06-01", "content-type": "application/json" },
      signal: AbortSignal.timeout(20_000),
      body: JSON.stringify({
        model: process.env.CLAIMS_MODEL || "claude-haiku-5-5",
        max_tokens: 200,
        messages: [
          {
            role: "user",
            content:
              "You are an insurance claims adjuster. In two plain sentences, explain this decision to the customer.\n" +
              `Claim: ${c.description}\nAmount: $${(c.amount_cents / 100).toFixed(2)}\n` +
              `Decision: ${d.status}, payout $${(d.payout / 100).toFixed(2)}. Reason: ${d.note}`,
          },
        ],
      }),
    });
    if (!r.ok) return d.note;
    const out = await r.json();
    return out.content?.find((b) => b.type === "text")?.text?.trim() || d.note;
  } catch {
    return d.note;
  }
}

export default async function ({ claim }) {
  const r = await sql("select id, amount_cents, description, status from claims where id = $1", [claim]);
  const rows = r.results?.at(-1)?.rows ?? r.rows ?? [];
  if (!rows.length) throw new Error(`claim ${claim} not found`);
  const row = rows[0];
  const [id, amount, description, status] = Array.isArray(row)
    ? row
    : [row.id, row.amount_cents, row.description, row.status];
  if (status !== "new") return { claim: id, skipped: `already ${status}` };
  const c = { id, amount_cents: Number(amount), description };
  const d = decide(c);
  const note = await claudeNote(c, d);
  await sql("update claims set status = $2, payout_cents = $3, note = $4, decided_by = $5 where id = $1", [
    id,
    d.status,
    d.payout,
    note,
    process.env.FORKBASE_FUNCTION || "triage",
  ]);
  return { claim: id, status: d.status, payout_cents: d.payout };
}
