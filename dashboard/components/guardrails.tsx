"use client";

// Guardrails: the shapes `/agents/v1/guardrails` speaks, the editor's form state and back, and the agent pane's card.

import Link from "next/link";
import { ReactNode } from "react";
import { Pill } from "@/components/ui";
import { Card } from "@/components/console";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

export type Act = "redact" | "block" | "hold" | "flag";
export type PolicyGuard = { name: string; file: boolean; default: boolean; guardrails: Record<string, any> | null; summary: string[]; error: string | null; agents: string[] };
export type GuardList = { policies: PolicyGuard[]; pii_kinds: string[]; actions: Act[] };
export type GuardHit = { id: string; run: string | null; agent: string | null; policy: string | null; kind: string; what: string; dir: string; action: string; sample: string | null; at: number };
export type Hits = { hits: GuardHit[]; last_day: { kind: string; action: string; n: number }[] };

export const PII_KINDS = ["email", "phone", "card", "ssn", "aadhaar"];
export const PII_LABEL: Record<string, string> = { email: "Email addresses", phone: "Phone numbers", card: "Card numbers (Luhn)", ssn: "US SSNs", aadhaar: "Aadhaar (Verhoeff)" };
export const KIND_LABEL: Record<string, string> = {
  pii: "Personal data",
  secret: "Key or token",
  term: "Word",
  injection: "Prompt injection",
  tool_args: "Tool arguments",
  check: "Check",
  limit: "Limit",
};
export const DIR_LABEL: Record<string, string> = { input: "to the model", output: "from the model", tool: "tool call", merge: "at merge", run: "run start" };

const TONE: Record<string, string> = { block: "bad-p", reject: "bad-p", hold: "held", redact: "info-p", flag: "" };
export function ActPill({ act }: { act: string }) {
  return <Pill tone={TONE[act] ?? ""}>{act}</Pill>;
}

/** One finding, for people. */
export function hitLine(h: GuardHit): ReactNode {
  const what = h.kind === "pii" || h.kind === "secret" ? <span className="mono">{h.what}</span> : h.kind === "term" ? <>&ldquo;{h.what}&rdquo;</> : <span className="mono">{h.what}</span>;
  return (
    <>
      {KIND_LABEL[h.kind] ?? h.kind}: {what} <span className="muted">{DIR_LABEL[h.dir] ?? h.dir}</span>
    </>
  );
}

// ---- the editor's form state ----

export type Rule = { tool: string; arg: string; op: "cmp" | "one_of" | "max_length" | "match"; value: string };
export type Form = {
  piiIn: Act | ""; piiOut: Act | ""; piiKinds: string[];
  secIn: Act | ""; secOut: Act | "";
  words: string; wordsIn: Act | ""; wordsOut: Act | "";
  injection: Exclude<Act, "redact"> | "";
  refuseStreams: boolean;
  checks: { name: string; sql: string }[];
  rejectChecks: boolean;
  tools: Rule[];
  maxModel: string; maxTool: string; maxRuns: string;
};

export const EMPTY: Form = {
  piiIn: "", piiOut: "", piiKinds: [...PII_KINDS], secIn: "", secOut: "", words: "", wordsIn: "", wordsOut: "", injection: "",
  refuseStreams: false, checks: [], rejectChecks: false, tools: [], maxModel: "", maxTool: "", maxRuns: "",
};

/** `"block"` or `{input, output}`, as the two sides. */
function sides(v: any): [Act | "", Act | ""] {
  if (typeof v === "string") return [v as Act, v as Act];
  if (v && typeof v === "object") return [(v.input ?? "") as Act | "", (v.output ?? "") as Act | ""];
  return ["", ""];
}

function ruleRows(tool: string, arg: string, v: any): Rule[] {
  if (typeof v === "string") {
    const m = v.trim().match(/^(<=|>=|==|!=|<|>)\s*(.+)$/);
    return [{ tool, arg, op: "cmp", value: m ? `${m[1]} ${m[2]}` : v }];
  }
  if (Array.isArray(v)) return [{ tool, arg, op: "one_of", value: v.map(String).join(", ") }];
  if (typeof v === "number" || typeof v === "boolean") return [{ tool, arg, op: "cmp", value: `== ${v}` }];
  if (v && typeof v === "object") {
    const out: Rule[] = [];
    if (v.max != null) out.push({ tool, arg, op: "cmp", value: `<= ${v.max}` });
    if (v.min != null) out.push({ tool, arg, op: "cmp", value: `>= ${v.min}` });
    if (Array.isArray(v.one_of)) out.push({ tool, arg, op: "one_of", value: v.one_of.map(String).join(", ") });
    if (v.max_length != null) out.push({ tool, arg, op: "max_length", value: String(v.max_length) });
    if (v.match != null) out.push({ tool, arg, op: "match", value: String(v.match) });
    return out;
  }
  return [];
}

/** A policy's `[forkbase.guardrails]` (as JSON) as the form shows it. */
export function toForm(g: Record<string, any> | null): Form {
  const f: Form = { ...EMPTY, piiKinds: [...PII_KINDS], checks: [], tools: [] };
  if (!g) return f;
  [f.piiIn, f.piiOut] = sides(g.pii);
  if (g.pii && Array.isArray(g.pii.kinds)) f.piiKinds = g.pii.kinds;
  [f.secIn, f.secOut] = sides(g.secrets);
  const terms = g.terms ?? (g.deny_terms ? g.deny_terms : null);
  if (Array.isArray(terms)) {
    f.words = terms.join("\n");
    f.wordsIn = "block";
    f.wordsOut = "block";
  } else if (terms && typeof terms === "object") {
    f.words = (terms.words ?? []).join("\n");
    [f.wordsIn, f.wordsOut] = sides(terms);
  }
  f.injection = g.injection ?? "";
  f.refuseStreams = g.streams === "refuse";
  f.checks = (g.checks ?? []).map((c: any, i: number) => (typeof c === "string" ? { name: `check ${i + 1}`, sql: c } : { name: c.name ?? `check ${i + 1}`, sql: c.sql ?? "" }));
  f.rejectChecks = g.on_check_fail === "reject";
  for (const [tool, args] of Object.entries<any>(g.tools ?? {})) for (const [arg, v] of Object.entries(args ?? {})) f.tools.push(...ruleRows(tool, arg, v));
  f.maxModel = g.max_model_calls != null ? String(g.max_model_calls) : "";
  f.maxTool = g.max_tool_calls != null ? String(g.max_tool_calls) : "";
  f.maxRuns = g.max_runs_per_hour != null ? String(g.max_runs_per_hour) : "";
  return f;
}

function side(i: string, o: string): any {
  if (!i && !o) return undefined;
  if (i && i === o) return i;
  const v: Record<string, string> = {};
  if (i) v.input = i;
  if (o) v.output = o;
  return v;
}

const asValue = (s: string) => (s.trim() !== "" && !Number.isNaN(Number(s)) ? Number(s) : s.trim());

/** The form as `[forkbase.guardrails]` (JSON); `{}` when nothing is set. */
export function fromForm(f: Form): Record<string, any> {
  const g: Record<string, any> = {};
  const pii = side(f.piiIn, f.piiOut);
  if (pii) {
    const all = PII_KINDS.every((k) => f.piiKinds.includes(k));
    g.pii = all && typeof pii === "string" ? pii : { ...(typeof pii === "string" ? { input: pii, output: pii } : pii), ...(all ? {} : { kinds: f.piiKinds }) };
  }
  const sec = side(f.secIn, f.secOut);
  if (sec) g.secrets = sec;
  const words = f.words.split("\n").map((w) => w.trim()).filter(Boolean);
  const wside = side(f.wordsIn, f.wordsOut);
  if (words.length && !wside) throw new Error("Words: choose what happens when one is found (sent to the model, coming back, or both)");
  if (words.length && wside) g.terms = { words, ...(typeof wside === "string" ? { input: wside, output: wside } : wside) };
  if (f.injection) g.injection = f.injection;
  if (f.refuseStreams) g.streams = "refuse";
  const checks = f.checks.filter((c) => c.sql.trim());
  if (checks.length) g.checks = checks.map((c) => ({ name: c.name.trim() || undefined, sql: c.sql.trim() }));
  if (checks.length && f.rejectChecks) g.on_check_fail = "reject";
  // each argument's rows: one row as it is written ("<= 500", a list), several as a table (max, min, one_of, ...)
  const by = new Map<string, Rule[]>();
  for (const r of f.tools) {
    if (!r.tool.trim() || !r.arg.trim() || !r.value.trim()) continue;
    const k = `${r.tool.trim()}\u0000${r.arg.trim()}`;
    by.set(k, [...(by.get(k) ?? []), r]);
  }
  const tools: Record<string, Record<string, any>> = {};
  for (const [k, rows] of by) {
    const [tool, arg] = k.split("\u0000");
    const t = (tools[tool] ??= {});
    const list = (r: Rule) => r.value.split(",").map((x) => x.trim()).filter(Boolean).map(asValue);
    if (rows.length === 1 && rows[0].op === "cmp") t[arg] = rows[0].value.trim();
    else if (rows.length === 1 && rows[0].op === "one_of") t[arg] = list(rows[0]);
    else {
      const o: Record<string, any> = {};
      for (const r of rows) {
        if (r.op === "cmp") {
          const m = r.value.trim().match(/^(<=|>=)\s*(-?[\d.]+)$/);
          if (!m) throw new Error(`${tool} ${arg}: with other limits, a comparison is <= n or >= n`);
          o[m[1] === "<=" ? "max" : "min"] = Number(m[2]);
        } else if (r.op === "one_of") o.one_of = list(r);
        else if (r.op === "max_length") o.max_length = Number(r.value);
        else o.match = r.value.trim();
      }
      t[arg] = o;
    }
  }
  if (Object.keys(tools).length) g.tools = tools;
  const n = (s: string) => (s.trim() === "" ? undefined : Math.max(0, Math.floor(Number(s))));
  if (n(f.maxModel) !== undefined) g.max_model_calls = n(f.maxModel);
  if (n(f.maxTool) !== undefined) g.max_tool_calls = n(f.maxTool);
  if (n(f.maxRuns) !== undefined) g.max_runs_per_hour = n(f.maxRuns);
  return g;
}

// ---- the agent pane's card ----

/** An agent's guardrails (its policy's) and what they found lately. */
export function AgentGuardrails({ agent, policy }: { agent: string; policy: string }) {
  const list = useApi<GuardList>("/agents/v1/guardrails");
  const hits = useApi<Hits>(`/agents/v1/guardrails/hits?agent=${encodeURIComponent(agent)}&limit=5`, 30000);
  const p = list.data?.policies.find((x) => x.name === policy);
  return (
    <Card
      title="Guardrails"
      info={<>From policy <code>{policy}</code>: checks on what its runs send models, what comes back, the tools they call and what they merge.</>}
      actions={<Link className="btn btn-sm" href={`/agents/guardrails/?edit=${encodeURIComponent(policy)}`}>Edit</Link>}
      flush
    >
      <div className="gr-agent">
        {!list.data ? (
          <span className="gr-none">…</span>
        ) : p && p.summary.length ? (
          <ul className="gr-rules">{p.summary.map((s) => <li key={s}>{s}</li>)}</ul>
        ) : (
          <span className="gr-none">None: nothing checks what it says or sends beyond the merge policy.</span>
        )}
        {(hits.data?.hits.length ?? 0) > 0 && (
          <>
            <span className="label">Lately</span>
            <ul className="gr-rules">
              {hits.data!.hits.map((h) => (
                <li key={h.id}>
                  <span>
                    <ActPill act={h.action} /> {hitLine(h)} <span className="muted" title={when(h.at)}>{ago(h.at)}</span>
                    {h.run && <> · <Link className="mono" href={`/agents/runs/?id=${h.run}`}>{h.run.slice(0, 12)}…</Link></>}
                  </span>
                </li>
              ))}
            </ul>
          </>
        )}
      </div>
    </Card>
  );
}
