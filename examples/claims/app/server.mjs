// Claims desk: a small insurance app on Forkbase. No dependencies: Node 22's http and fetch.
//
// A customer files a claim. The app hands it to an agent job: claims under LIMIT_CENTS go to `settle-small`, whose
// policy lets its decision land alone; larger ones go to `review-large`, whose every decision is held for a person.
// An adjuster approves or rejects held decisions here, and reads each run's ledger: every SQL statement the agent
// ran, its proposal, and who decided.
//
// On start it sets Forkbase up: the claims table, two policies, two agents, the function deployed twice.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const FORKBASE = (process.env.FORKBASE_URL || "http://127.0.0.1:8000").replace(/\/$/, "");
const KEYS_FILE = process.env.FORKBASE_KEYS_FILE || "/fb/api-keys.json";
const PORT = Number(process.env.PORT || 3000);
const LIMIT_CENTS = Number(process.env.LIMIT_CENTS || 100_000); // $1,000
const ROOT = process.env.CLAIMS_ROOT || join(here, "..");
// postgres mode: agents' worlds fork from the engine's copy, refreshed every agents.refresh_every_s, so a job waits
// that long to see the claim just filed. Chronos mode (the compose file): 0.
const DELAY_S = Number(process.env.CLAIMS_DELAY_S || 0);

let service = process.env.FORKBASE_SERVICE_KEY || "";

async function fb(method, path, body) {
  const r = await fetch(`${FORKBASE}${path}`, {
    method,
    headers: { apikey: service, authorization: `Bearer ${service}`, "content-type": "application/json", prefer: "return=representation" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await r.text();
  let data;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = text;
  }
  return { status: r.status, data };
}

async function must(method, path, body, ok = [200, 201, 202]) {
  const r = await fb(method, path, body);
  if (!ok.includes(r.status)) throw new Error(`${method} ${path}: ${r.status} ${JSON.stringify(r.data)}`);
  return r.data;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function setup() {
  for (let i = 0; ; i++) {
    try {
      if (!service) service = JSON.parse(await readFile(KEYS_FILE, "utf8")).service_role;
      const h = await fetch(`${FORKBASE}/health`);
      if (h.ok && service) break;
    } catch {}
    if (i === 120) throw new Error(`Forkbase isn't answering at ${FORKBASE} (or ${KEYS_FILE} is missing)`);
    await sleep(1000);
  }
  await must("POST", "/platform/v1/sql", {
    query:
      "create table if not exists public.claims (id bigint primary key, customer text not null, " +
      "amount_cents bigint not null, description text not null, status text not null default 'new', " +
      "payout_cents bigint, note text, decided_by text, created_at bigint not null)",
  });
  // which job decides which claim: kept apart, so the app never writes a row an agent's world is changing
  await must("POST", "/platform/v1/sql", {
    query: "create table if not exists public.claim_jobs (claim_id bigint primary key, job_id text not null, function text not null)",
  });
  for (const name of ["small_claims", "large_claims"]) {
    const toml = await readFile(join(ROOT, "policies", `${name}.toml`), "utf8");
    await must("PUT", `/agents/v1/policies/${name}`, { toml });
  }
  for (const [agent, policy] of [["claims_bot", "small_claims"], ["claims_senior", "large_claims"]]) {
    await must("POST", "/agents/v1/agents", { name: agent, policy }, [201, 409]);
  }
  const source = await readFile(join(ROOT, "functions", "triage.mjs"), "utf8");
  const env = process.env.ANTHROPIC_API_KEY ? { ANTHROPIC_API_KEY: process.env.ANTHROPIC_API_KEY } : {};
  for (const [name, agent] of [["settle-small", "claims_bot"], ["review-large", "claims_senior"]]) {
    await must("POST", "/jobs/v1/functions", { name, files: { "index.mjs": source }, entry: "index.mjs", agent, env, max_attempts: 3 });
  }
  console.log(`claims: Forkbase at ${FORKBASE} is set up; claims of $${LIMIT_CENTS / 100} or more wait for a person`);
}

async function claims() {
  const r = await must("GET", "/rest/v1/claims?select=*&order=id.desc&limit=100");
  const jobs = await must("GET", "/rest/v1/claim_jobs?select=*&order=claim_id.desc&limit=100");
  const by = new Map((Array.isArray(jobs) ? jobs : []).map((j) => [String(j.claim_id), j]));
  return (Array.isArray(r) ? r : []).map((c) => ({ ...c, job_id: by.get(String(c.id))?.job_id ?? null }));
}

/** The claim's job and its run: where the decision is. */
async function runOf(c) {
  if (!c.job_id) return null;
  const j = await fb("GET", `/jobs/v1/jobs/${encodeURIComponent(c.job_id)}`);
  const run = j.data?.run;
  if (!run) return { job: j.data };
  const r = await fb("GET", `/agents/v1/runs/${encodeURIComponent(run)}`);
  return { job: j.data, run: r.data };
}

async function file({ customer, amount, description }) {
  const cents = Math.round(Number(amount) * 100);
  if (!customer || !description || !Number.isFinite(cents) || cents <= 0) throw new Error("customer, a positive amount and a description, please");
  const id = Date.now() * 1000 + Math.floor(Math.random() * 1000);
  const row = { id, customer: String(customer).slice(0, 200), amount_cents: cents, description: String(description).slice(0, 2000), created_at: Date.now() };
  await must("POST", "/rest/v1/claims", row, [201]);
  const fn = cents < LIMIT_CENTS ? "settle-small" : "review-large";
  const job = await must("POST", `/jobs/v1/functions/${fn}/invoke`, { payload: { claim: id }, idempotency_key: `claim-${id}`, ...(DELAY_S > 0 ? { delay_s: DELAY_S } : {}) });
  await must("POST", "/rest/v1/claim_jobs", { claim_id: id, job_id: job.id, function: fn }, [201]);
  return { id, function: fn, job: job.id };
}

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const money = (c) => (c == null ? "" : `$${(Number(c) / 100).toLocaleString("en-US", { minimumFractionDigits: 2 })}`);

async function page() {
  const list = await claims();
  const rows = await Promise.all(
    list.map(async (c) => {
      const r = await runOf(c);
      const run = r?.run;
      const held = run?.status === "held";
      const state = held ? "held for review" : run?.status ? `${c.status} · run ${run.status}` : c.status;
      const actions = held
        ? `<form method="post" action="/runs/${esc(run.id)}/approve"><button>Approve</button></form>
           <form method="post" action="/runs/${esc(run.id)}/reject"><button class="ghost">Reject</button></form>`
        : "";
      const ledger = run ? `<a href="/runs/${esc(run.id)}/ledger">ledger</a>` : "";
      return `<tr class="${held ? "held" : ""}"><td>${esc(c.customer)}</td><td class="num">${money(c.amount_cents)}</td>
        <td>${esc(c.description)}</td><td><b>${esc(state)}</b>${c.note ? `<div class="note">${esc(c.note)}</div>` : ""}</td>
        <td class="num">${money(c.payout_cents)}</td><td class="act">${actions}${ledger}</td></tr>`;
    }),
  );
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Claims desk</title><style>
body{font:15px/1.5 system-ui,sans-serif;margin:0;background:#070a08;color:#ecf2ee}main{max-width:1100px;margin:0 auto;padding:32px 24px}
h1{font-size:22px;margin:0 0 4px}p.sub{color:#85908a;margin:0 0 24px}form.new{display:grid;grid-template-columns:1fr 140px 2fr auto;gap:8px;margin-bottom:24px}
input,button{font:inherit;padding:8px 12px;border-radius:6px;border:1px solid #ffffff1f;background:#ffffff05;color:inherit;min-height:40px}
button{background:#4cc77f;color:#04170d;border:0;font-weight:600;cursor:pointer}button.ghost{background:none;color:#ecf2ee;border:1px solid #ffffff2e}
table{width:100%;border-collapse:collapse}th,td{text-align:left;padding:10px 8px;border-bottom:1px solid #ffffff14;vertical-align:top}
th{color:#85908a;font-weight:500;font-size:13px}.num{text-align:right;font-variant-numeric:tabular-nums;white-space:nowrap}
tr.held td{background:#ffb0201a}.note{color:#b3bdb7;font-size:13px}.act{display:flex;gap:8px;align-items:center;flex-wrap:wrap}.act form{margin:0}
a{color:#4cc77f}@media (max-width:720px){form.new{grid-template-columns:1fr}}
</style></head><body><main>
<h1>Claims desk</h1><p class="sub">Claims under ${money(LIMIT_CENTS)} are decided by <code>claims_bot</code> and land on their own.
Larger ones are decided by <code>claims_senior</code> and wait for you. Every step is in the run's ledger.</p>
<form class="new" method="post" action="/claims">
<input name="customer" placeholder="Customer" aria-label="Customer" required>
<input name="amount" type="number" min="1" step="0.01" placeholder="Amount ($)" aria-label="Amount in dollars" required>
<input name="description" placeholder="What happened (e.g. burst pipe flooded the kitchen)" aria-label="What happened" required>
<button>File claim</button></form>
<table><thead><tr><th>Customer</th><th class="num">Amount</th><th>What happened</th><th>Decision</th><th class="num">Payout</th><th></th></tr></thead>
<tbody>${rows.join("") || `<tr><td colspan="6" class="note">No claims yet. File one above.</td></tr>`}</tbody></table>
</main><script>setTimeout(()=>location.reload(),4000)</script></body></html>`;
}

async function form(req) {
  let s = "";
  for await (const chunk of req) {
    s += chunk;
    if (s.length > 100_000) throw new Error("too big");
  }
  if ((req.headers["content-type"] || "").includes("application/json")) return s ? JSON.parse(s) : {};
  return Object.fromEntries(new URLSearchParams(s));
}

function send(res, status, body, type = "application/json") {
  res.writeHead(status, { "content-type": type });
  res.end(type === "application/json" ? JSON.stringify(body) : body);
}

const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://x");
  const json = (req.headers.accept || "").includes("application/json") || url.pathname.startsWith("/api/");
  try {
    if (req.method === "GET" && url.pathname === "/") return send(res, 200, await page(), "text/html; charset=utf-8");
    if (req.method === "GET" && url.pathname === "/healthz") return send(res, 200, { ok: true });
    if (req.method === "GET" && url.pathname === "/api/claims") {
      const list = await claims();
      return send(
        res,
        200,
        await Promise.all(
          list.map(async (c) => {
            const r = await runOf(c);
            const j = r?.job;
            return { ...c, run: r?.run ?? null, job: j ? { id: j.id, status: j.status, error: j.error, merge: j.merge } : null };
          }),
        ),
      );
    }
    if (req.method === "POST" && (url.pathname === "/claims" || url.pathname === "/api/claims")) {
      const out = await file(await form(req));
      if (json) return send(res, 202, out);
      res.writeHead(303, { location: "/" });
      return res.end();
    }
    const m = url.pathname.match(/^\/(?:api\/)?runs\/([\w-]+)\/(approve|reject|ledger)$/);
    if (m && m[2] === "ledger" && req.method === "GET") {
      const l = await must("GET", `/agents/v1/runs/${m[1]}/ledger`);
      if (json) return send(res, 200, l);
      const items = (l.entries || [])
        .map((e) => `<li><span>${esc(new Date(e.at).toLocaleTimeString())}</span> <b class="${e.status}">${esc(e.summary)}</b>
          <small>${esc(e.kind)}${e.actor ? ` · ${esc(e.actor)}` : ""}${e.duration_ms != null ? ` · ${e.duration_ms} ms` : ""}</small>
          ${e.detail?.sql ? `<pre>${esc(e.detail.sql)}</pre>` : ""}</li>`)
        .join("");
      return send(res, 200, `<!doctype html><meta charset="utf-8"><title>Ledger ${esc(m[1])}</title>
<style>body{font:15px/1.5 system-ui;background:#070a08;color:#ecf2ee;max-width:900px;margin:0 auto;padding:32px 24px}
li{margin:0 0 12px}small{color:#85908a;display:block}b.error{color:#ff6b6b}pre{background:#ffffff05;border:1px solid #ffffff14;padding:8px;border-radius:6px;overflow:auto}a{color:#4cc77f}</style>
<p><a href="/">Back to claims</a></p><h1>Run ${esc(m[1])}</h1><ol>${items}</ol>`, "text/html; charset=utf-8");
    }
    if (m && req.method === "POST") {
      const body = m[2] === "reject" ? { reason: "Rejected at the claims desk" } : {};
      const r = await fb("POST", `/agents/v1/runs/${m[1]}/${m[2]}`, body);
      if (json) return send(res, r.status, r.data);
      res.writeHead(303, { location: "/" });
      return res.end();
    }
    send(res, 404, { error: "not found" });
  } catch (e) {
    console.error(e);
    send(res, 500, json ? { error: String(e.message || e) } : `<p>${esc(e.message || e)}</p><p><a href="/">Back</a></p>`, json ? "application/json" : "text/html");
  }
});

await setup();
server.listen(PORT, "0.0.0.0", () => console.log(`claims: http://127.0.0.1:${PORT}`));
