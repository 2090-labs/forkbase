// End-to-end check of the claims desk, against a running app (docker compose up, or node app/server.mjs).
//
//   node test.mjs [http://127.0.0.1:3000]
//
// A small claim is decided by claims_bot and lands on its own; a large one is held, approved here, then lands; a
// claim with an excluded cause is denied. Each run's ledger shows the agent's SQL and who decided.
const APP = (process.argv[2] || process.env.CLAIMS_URL || "http://127.0.0.1:3000").replace(/\/$/, "");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function call(method, path, body) {
  const r = await fetch(`${APP}${path}`, {
    method,
    headers: { accept: "application/json", "content-type": "application/json" },
    body: body && JSON.stringify(body),
  });
  const data = await r.json().catch(() => null);
  if (r.status >= 400) throw new Error(`${method} ${path}: ${r.status} ${JSON.stringify(data)}`);
  return data;
}

async function until(what, f, seconds = 90, show) {
  for (let i = 0; i < seconds * 2; i++) {
    const v = await f();
    if (v) return v;
    await sleep(500);
  }
  throw new Error(`waited ${seconds} s for ${what}${show ? `: ${JSON.stringify(await show())}` : ""}`);
}

function check(ok, what) {
  if (!ok) throw new Error(`failed: ${what}`);
  console.log(`ok: ${what}`);
}

const claim = async (id) => (await call("GET", "/api/claims")).find((c) => String(c.id) === String(id));

await until("the app", async () => (await fetch(`${APP}/healthz`).catch(() => null))?.ok);

// a small claim lands on its own
const small = await call("POST", "/api/claims", { customer: "Ada", amount: 400, description: "A burst pipe soaked the hallway carpet" });
check(small.function === "settle-small", "a $400 claim goes to settle-small");
const s = await until("the small claim's decision", async () => {
  const c = await claim(small.id);
  return c?.run?.status === "merged" && c.status !== "new" && c; // the app reads the row before the run
}, 90, () => claim(small.id));
check(s.status === "approved" && Number(s.payout_cents) === 15_000, "approved, $150 paid after the $250 deductible, merged by policy");

// a large claim waits for a person
const large = await call("POST", "/api/claims", { customer: "Grace", amount: 8200, description: "Kitchen fire, cabinets and stove destroyed" });
check(large.function === "review-large", "an $8,200 claim goes to review-large");
const held = await until("the large claim's hold", async () => {
  const c = await claim(large.id);
  return c?.run?.status === "held" && c;
}, 90, () => claim(large.id));
check(held.status === "new", "held: main still shows it new");
await call("POST", `/api/runs/${held.run.id}/approve`);
const l = await until("the approved claim", async () => {
  const c = await claim(large.id);
  return c?.run?.status === "merged" && c.status !== "new" && c; // the app reads the row before the run
}, 90, () => claim(denied.id));
check(l.status === "approved" && Number(l.payout_cents) === 795_000, "approved by a person: $7,950 paid");

// the ledger: the agent's SQL, its proposal, the hold, the approval
const ledger = await call("GET", `/api/runs/${held.run.id}/ledger`);
const kinds = ledger.entries.map((e) => e.kind);
check(kinds.includes("sql") && kinds.includes("run.held") && kinds.includes("run.merged"), `ledger: ${kinds.join(", ")}`);
check(ledger.entries.some((e) => e.kind === "sql" && /update claims/.test(e.detail?.sql ?? "")), "ledger has the agent's update");
check(ledger.entries.some((e) => e.kind === "job.attempt" && e.status === "ok"), "ledger has the job's attempt");

// an excluded cause is denied
const denied = await call("POST", "/api/claims", { customer: "Linus", amount: 300, description: "Mold behind the bathroom tiles" });
const d = await until("the denied claim", async () => {
  const c = await claim(denied.id);
  return c?.run?.status === "merged" && c.status !== "new" && c; // the app reads the row before the run
}, 90, () => claim(denied.id));
check(d.status === "denied" && Number(d.payout_cents) === 0, `mold is excluded: denied (got ${JSON.stringify(d)})`);

console.log("claims desk: all good");
