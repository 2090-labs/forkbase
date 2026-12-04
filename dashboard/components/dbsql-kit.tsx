"use client";

import { Fragment, useMemo, useState } from "react";
import { BarList } from "@/components/console";
import { TimeChart } from "@/components/chart";
import { Pill, Select } from "@/components/ui";
import { SqlResult } from "@/lib/api";
import { num } from "@/lib/format";

/* ---------------------------------------------------------------------------------------------------------------
 * SQL text: a small scanner that knows comments, strings, quoted names and dollar-quoted bodies, so splitting into
 * statements and re-flowing whitespace never touch what is inside them.
 * ------------------------------------------------------------------------------------------------------------- */

export type Tok = { k: "ws" | "cm" | "str" | "qid" | "dol" | "word" | "num" | "op"; v: string; at: number };

export function scan(s: string): Tok[] {
  const out: Tok[] = [];
  let i = 0;
  while (i < s.length) {
    const at = i;
    const c = s[i];
    if (/\s/.test(c)) {
      while (i < s.length && /\s/.test(s[i])) i++;
      out.push({ k: "ws", v: s.slice(at, i), at });
    } else if (c === "-" && s[i + 1] === "-") {
      const e = s.indexOf("\n", i);
      i = e < 0 ? s.length : e;
      out.push({ k: "cm", v: s.slice(at, i), at });
    } else if (c === "/" && s[i + 1] === "*") {
      let d = 1;
      i += 2;
      while (i < s.length && d) {
        if (s[i] === "/" && s[i + 1] === "*") (d++, (i += 2));
        else if (s[i] === "*" && s[i + 1] === "/") (d--, (i += 2));
        else i++;
      }
      out.push({ k: "cm", v: s.slice(at, i), at });
    } else if (c === "'") {
      const prev = out[out.length - 1];
      const e = !!prev && prev.k === "word" && /^[eE]$/.test(prev.v) && prev.at + 1 === at;
      i++;
      while (i < s.length) {
        if (e && s[i] === "\\") i += 2;
        else if (s[i] === "'" && s[i + 1] === "'") i += 2;
        else if (s[i] === "'") {
          i++;
          break;
        } else i++;
      }
      out.push({ k: "str", v: s.slice(at, i), at });
    } else if (c === '"') {
      i++;
      while (i < s.length) {
        if (s[i] === '"' && s[i + 1] === '"') i += 2;
        else if (s[i] === '"') {
          i++;
          break;
        } else i++;
      }
      out.push({ k: "qid", v: s.slice(at, i), at });
    } else if (c === "$" && /^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/.test(s.slice(i, i + 64))) {
      const tag = s.slice(i).match(/^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/)![0];
      const e = s.indexOf(tag, i + tag.length);
      i = e < 0 ? s.length : e + tag.length;
      out.push({ k: "dol", v: s.slice(at, i), at });
    } else if (/[A-Za-z_\u0080-￿]/.test(c)) {
      while (i < s.length && /[A-Za-z0-9_$\u0080-￿]/.test(s[i])) i++;
      out.push({ k: "word", v: s.slice(at, i), at });
    } else if (/[0-9]/.test(c) || (c === "." && /[0-9]/.test(s[i + 1] ?? ""))) {
      const m = s.slice(i).match(/^(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?/)!;
      i += m[0].length;
      out.push({ k: "num", v: m[0], at });
    } else {
      i++;
      out.push({ k: "op", v: c, at });
    }
  }
  return out;
}

export type Stmt = { text: string; start: number; end: number };

/** The statements of a script, each without its `;` and the space around it. */
export function splitSql(s: string): Stmt[] {
  const out: Stmt[] = [];
  let start = 0;
  const push = (end: number) => {
    const raw = s.slice(start, end);
    const lead = raw.length - raw.trimStart().length;
    const text = raw.trim();
    if (text && scan(text).some((t) => t.k !== "ws" && t.k !== "cm")) out.push({ text, start: start + lead, end: start + lead + text.length });
  };
  for (const t of scan(s)) {
    if (t.k === "op" && t.v === ";") {
      push(t.at);
      start = t.at + 1;
    }
  }
  push(s.length);
  return out;
}

/** The statement the cursor is in (or just after), else the nearest one before it. */
export function stmtAt(s: string, pos: number): Stmt | null {
  const all = splitSql(s);
  if (!all.length) return null;
  const hit = all.find((x) => pos >= x.start && pos <= x.end + 1);
  if (hit) return hit;
  const before = all.filter((x) => x.end < pos);
  return before[before.length - 1] ?? all[0];
}

/** The first keyword of a statement, lower case. */
export function verb(s: string): string {
  return scan(s).find((t) => t.k === "word")?.v.toLowerCase() ?? "";
}

/** True when running the statement can only read: explain analyze is offered for these alone. */
export function readOnly(s: string): boolean {
  const toks = scan(s).filter((t) => t.k === "word");
  if (!toks.length || !["select", "with", "values", "table"].includes(toks[0].v.toLowerCase())) return false;
  return !toks.some((t) => ["insert", "update", "delete", "merge", "truncate", "into", "drop", "alter", "create", "grant", "revoke", "call", "do", "copy", "lock", "nextval", "setval"].includes(t.v.toLowerCase()));
}

const CLAUSES = [
  "left outer join", "right outer join", "full outer join", "left join", "right join", "inner join", "full join", "cross join",
  "union all", "group by", "order by", "partition by", "on conflict", "insert into", "delete from",
  "select", "from", "where", "having", "limit", "offset", "returning", "values", "union", "intersect", "except", "join", "window", "set",
];
const LOWER = new Set(
  "select from where and or not in is null insert into values update set delete create table alter drop add column primary key references default on join left right inner outer full cross group by order limit offset as distinct having union all intersect except begin commit rollback returning with case when then else end true false if exists index unique grant revoke to cascade view schema constraint check foreign asc desc like ilike between nulls first last over partition window using lateral conflict do nothing filter materialized recursive function returns language security definer invoker trigger before after for each execute procedure policy enable disable row level type enum".split(" "),
);
const QUERY_START = new Set(["select", "with", "insert", "update", "delete", "values", "explain", "table"]);

/** Re-flows a script: one clause a line, select lists one item a line, and/or under where. Only whitespace and the
 * case of keywords change; strings, quoted names, comments and function bodies are kept as written. */
export function formatSql(src: string): string {
  const toks = scan(src);
  type Ctx = { query: boolean; clause: string | null; fresh: boolean; between: boolean; verb: string };
  const top = (): Ctx => ({ query: false, clause: null, fresh: true, between: false, verb: "" });
  let stack: Ctx[] = [top()];
  let out = "";
  let pendingSpace = false;
  let startOfStmt = true;
  const level = () => stack.filter((c) => c.query).length;
  const nl = (extra = 0) => {
    out = out.replace(/[ \t]+$/, "");
    if (out && !out.endsWith("\n")) out += "\n";
    out += "  ".repeat(Math.max(0, 2 * (level() - 1) + extra));
    pendingSpace = false;
  };
  const emit = (v: string) => {
    if (pendingSpace && out && !/[\s(]$/.test(out) && !startOfStmt) out += " ";
    out += v;
    pendingSpace = false;
    startOfStmt = false;
  };
  const words = (i: number, n: number) => {
    const w: string[] = [];
    for (let j = i; j < toks.length && w.length < n; j++) {
      if (toks[j].k === "ws") continue;
      if (toks[j].k !== "word") break;
      w.push(toks[j].v.toLowerCase());
    }
    return w;
  };
  for (let i = 0; i < toks.length; i++) {
    const t = toks[i];
    const cx = stack[stack.length - 1];
    if (t.k === "ws") {
      if (!startOfStmt) pendingSpace = true;
      continue;
    }
    if (t.k === "cm") {
      const was: boolean = startOfStmt;
      emit(t.v);
      if (t.v.startsWith("--")) {
        out += "\n" + "  ".repeat(Math.max(0, 2 * (level() - 1)));
        startOfStmt = was;
      }
      continue;
    }
    if (t.k === "op" && t.v === ";") {
      out = out.replace(/\s+$/, "") + ";\n\n";
      stack = [top()];
      startOfStmt = true;
      pendingSpace = false;
      continue;
    }
    if (t.k === "op" && t.v === "(") {
      emit("(");
      stack.push({ ...top(), fresh: true });
      continue;
    }
    if (t.k === "op" && t.v === ")") {
      if (stack.length > 1) stack.pop();
      out = out.replace(/[ \t]+$/, "");
      emit(")");
      continue;
    }
    if (t.k === "op" && t.v === ",") {
      emit(",");
      if (cx.query && cx.clause === "select") nl(1);
      continue;
    }
    if (t.k !== "word") {
      if (cx.fresh) cx.fresh = false;
      emit(t.v);
      continue;
    }
    const w = t.v.toLowerCase();
    if (cx.fresh) {
      cx.fresh = false;
      if (stack.length === 1) {
        cx.verb = w;
        cx.query = QUERY_START.has(w);
      } else if (w === "select" || w === "with" || w === "values") cx.query = true;
    }
    if (stack.length === 1 && !cx.query && w === "as" && (cx.verb === "create" || cx.verb === "alter")) {
      emit("as");
      cx.query = true;
      cx.clause = null;
      continue;
    }
    if (cx.query) {
      let hit: string | null = null;
      for (const c of CLAUSES) {
        const parts = c.split(" ");
        if (words(i, parts.length).join(" ") === c) {
          hit = c;
          break;
        }
      }
      if (hit === "set" && cx.verb !== "update" && !/\bdo\s+update\s*$/i.test(out)) hit = null;
      if (hit === "partition by") hit = null;
      if (hit) {
        const n = hit.split(" ").length;
        const isStart = startOfStmt || /\(\s*$/.test(out);
        if (!isStart) nl();
        // write the clause's words as typed in lower case, skipping the whitespace between them
        let k = i;
        const got: string[] = [];
        while (got.length < n) {
          if (toks[k].k === "word") got.push(toks[k].v.toLowerCase());
          k++;
        }
        emit(got.join(" "));
        i = k - 1;
        cx.clause = hit;
        cx.between = false;
        pendingSpace = true;
        continue;
      }
      if ((w === "and" || w === "or") && cx.clause && cx.clause !== "select") {
        if (w === "and" && cx.between) {
          cx.between = false;
          emit("and");
          continue;
        }
        nl(1);
        emit(w);
        continue;
      }
      if (w === "between") cx.between = true;
    }
    emit(LOWER.has(w) ? w : t.v);
  }
  return out.replace(/[ \t]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim() + (src.trim().endsWith(";") ? "\n" : "");
}

/* ---------------------------------------------------------------------------------------------------------------
 * Result helpers
 * ------------------------------------------------------------------------------------------------------------- */

export function isNum(v: string | null): boolean {
  return v !== null && v.trim() !== "" && /^[-+]?(\d+\.?\d*|\.\d+)(e[-+]?\d+)?$/i.test(v.trim());
}

/** Columns whose every non-null value reads as a number (and at least one is set). */
export function numericCols(r: SqlResult): boolean[] {
  return r.columns.map((_, j) => {
    let any = false;
    for (const row of r.rows) {
      const v = row[j];
      if (v === null) continue;
      if (!isNum(v)) return false;
      any = true;
    }
    return any;
  });
}

const looksTime = (v: string | null) => v !== null && /\d{4}-\d{2}-\d{2}/.test(v) && Number.isFinite(Date.parse(v.replace(" ", "T").replace(/([+-]\d{2})$/, "$1:00")));
const parseTime = (v: string) => Date.parse(v.replace(" ", "T").replace(/([+-]\d{2})$/, "$1:00"));

/** A chart of a result: a time series when one column holds timestamps, else bars by the first text column. */
export function ResultChart({ r }: { r: SqlResult }) {
  const numeric = useMemo(() => numericCols(r), [r]);
  const nums = r.columns.map((c, j) => ({ c, j })).filter((x) => numeric[x.j]);
  const timeCol = r.columns.findIndex((_, j) => !numeric[j] && r.rows.length > 1 && r.rows.every((row) => row[j] === null || looksTime(row[j])) && r.rows.some((row) => row[j] !== null));
  const labelCol = timeCol >= 0 ? timeCol : r.columns.findIndex((_, j) => !numeric[j]);
  const [pick, setPick] = useState(String(nums[0]?.j ?? 0));
  const y = nums.find((x) => String(x.j) === pick) ?? nums[0];
  if (!nums.length) return <div className="msg">No column here holds only numbers.</div>;
  const colors = ["var(--chart-1)", "var(--chart-2)", "var(--chart-3)", "var(--chart-4)", "var(--chart-5)"];
  if (timeCol >= 0) {
    const series = nums.slice(0, 5);
    const pts = r.rows
      .filter((row) => row[timeCol] !== null)
      .map((row) => ({ at: parseTime(row[timeCol]!), values: series.map((s) => (row[s.j] === null ? null : Number(row[s.j]))) }))
      .sort((a, b) => a.at - b.at);
    const gaps = pts.slice(1).map((p, i) => p.at - pts[i].at).filter((d) => d > 0).sort((a, b) => a - b);
    const step = gaps.length ? gaps[Math.floor(gaps.length / 2)] : 60_000;
    return (
      <div className="dq-chart">
        <div className="dq-chart-h">
          <span className="muted">by <span className="mono">{r.columns[timeCol]}</span></span>
          <span className="dq-legend">{series.map((s, i) => <span key={s.j}><i style={{ background: colors[i] }} />{s.c}</span>)}</span>
        </div>
        <TimeChart title={`${series.map((s) => s.c).join(", ")} by ${r.columns[timeCol]}`} points={pts} series={series.map((s, i) => ({ name: s.c, color: colors[i] }))} stepMs={step} kind="lines" height={240} />
      </div>
    );
  }
  const rows = r.rows.slice(0, 40).map((row, i) => ({
    key: String(i),
    label: <span className="mono">{labelCol >= 0 ? row[labelCol] ?? "NULL" : `row ${i + 1}`}</span>,
    n: y && row[y.j] !== null ? Number(row[y.j]) : 0,
  }));
  return (
    <div className="dq-chart">
      <div className="dq-chart-h">
        <span className="muted">{labelCol >= 0 ? <>by <span className="mono">{r.columns[labelCol]}</span></> : "by row"}{r.rows.length > 40 ? `, first 40 of ${num(r.rows.length)} rows` : ""}</span>
        <span className="sp" />
        {nums.length > 1 && <Select label="Measure" value={pick} onChange={setPick} options={nums.map((x) => ({ value: String(x.j), label: x.c }))} mono width={200} />}
        {nums.length === 1 && <span className="mono muted">{y.c}</span>}
      </div>
      {rows.some((x) => x.n < 0) ? <div className="msg">Bars show amounts of zero or more; this column has negative values.</div> : <BarList labelWidth="22ch" rows={rows} />}
    </div>
  );
}

/* ---------------------------------------------------------------------------------------------------------------
 * Query plans
 * ------------------------------------------------------------------------------------------------------------- */

export type Plan = { analyze: boolean; json: any | null; text: string | null; ms: number; sql: string };
type PNode = Record<string, any>;

const DETAIL_KEYS = ["Index Cond", "Recheck Cond", "Hash Cond", "Merge Cond", "Join Filter", "Filter", "Sort Key", "Group Key", "Rows Removed by Filter", "Rows Removed by Join Filter", "Sort Method", "Sort Space Used", "Heap Fetches", "Workers Planned", "Workers Launched", "Strategy", "Subplan Name", "CTE Name", "Function Name"];

function flat(n: PNode, depth: number, out: { n: PNode; depth: number; self: number }[], analyze: boolean) {
  const kids: PNode[] = n.Plans ?? [];
  const own = analyze ? (n["Actual Total Time"] ?? 0) * (n["Actual Loops"] ?? 1) : n["Total Cost"] ?? 0;
  const sub = kids.reduce((a, k) => a + (analyze ? (k["Actual Total Time"] ?? 0) * (k["Actual Loops"] ?? 1) : k["Total Cost"] ?? 0), 0);
  out.push({ n, depth, self: Math.max(0, own - sub) });
  for (const k of kids) flat(k, depth + 1, out, analyze);
}

const fmtMs = (v: number) => (v >= 1000 ? `${(v / 1000).toFixed(2)} s` : v >= 10 ? `${v.toFixed(1)} ms` : `${v.toFixed(3)} ms`);

/** A plan from `explain (format json)`, one node a row: what it does, on what, its share of the time (or cost), the
 * rows it was expected and found to give. Text plans (engines without JSON output) are shown as text. */
export function PlanView({ plan }: { plan: Plan }) {
  const top = Array.isArray(plan.json) ? plan.json[0] : plan.json;
  const root: PNode | undefined = top?.Plan;
  const nodes = useMemo(() => {
    const out: { n: PNode; depth: number; self: number }[] = [];
    if (root) flat(root, 0, out, plan.analyze);
    return out;
  }, [root, plan.analyze]);
  if (!root) return <pre className="dq-plan-text">{plan.text ?? JSON.stringify(plan.json, null, 2)}</pre>;
  const total = nodes.reduce((a, x) => a + x.self, 0) || 1;
  const worst = nodes.reduce((a, x, i) => (x.self > nodes[a].self ? i : a), 0);
  return (
    <div className="dq-plan">
      <div className="dq-plan-sum">
        {plan.analyze && top["Execution Time"] != null && <span>Execution <b className="num">{fmtMs(top["Execution Time"])}</b></span>}
        {top["Planning Time"] != null && <span>Planning <b className="num">{fmtMs(top["Planning Time"])}</b></span>}
        <span>Cost <b className="num">{num(root["Total Cost"])}</b></span>
        <span>Rows {plan.analyze ? "found" : "expected"} <b className="num">{num(plan.analyze ? root["Actual Rows"] : root["Plan Rows"])}</b></span>
        <span>Nodes <b className="num">{num(nodes.length)}</b></span>
      </div>
      <table className="dq-plan-t">
        <thead>
          <tr>
            <th>Node</th>
            <th className="right">{plan.analyze ? "Self time" : "Self cost"}</th>
            <th className="right">Rows expected</th>
            {plan.analyze && <th className="right">Rows found</th>}
            {plan.analyze && <th className="right">Loops</th>}
          </tr>
        </thead>
        <tbody>
          {nodes.map(({ n, depth, self }, i) => {
            const on = n["Relation Name"] ? `${n.Schema ? `${n.Schema}.` : ""}${n["Relation Name"]}${n.Alias && n.Alias !== n["Relation Name"] ? ` ${n.Alias}` : ""}` : n["CTE Name"] ?? n["Function Name"] ?? null;
            const share = (self / total) * 100;
            const exp = n["Plan Rows"] as number | undefined;
            const got = n["Actual Rows"] as number | undefined;
            const off = plan.analyze && exp != null && got != null && (n["Actual Loops"] ?? 1) > 0 ? Math.max(exp, 1) / Math.max(got, 1) : 1;
            const details = DETAIL_KEYS.filter((k) => n[k] != null && n[k] !== "").map((k) => [k, Array.isArray(n[k]) ? n[k].join(", ") : String(n[k])] as const);
            return (
              <Fragment key={i}>
                <tr className={i === worst && nodes.length > 1 ? "worst" : undefined}>
                  <td>
                    <div className="dq-pn" style={{ paddingLeft: `calc(${depth} * var(--space-5))` }}>
                      <span className="dq-pn-name">
                        {n["Parent Relationship"] && depth > 0 && <span className="dq-pn-rel">{n["Parent Relationship"].toLowerCase()}</span>}
                        <b>{n["Join Type"] && n["Join Type"] !== "Inner" ? `${n["Join Type"]} ` : ""}{n["Node Type"]}</b>
                        {on && <span className="mono">{on}</span>}
                        {n["Index Name"] && <span className="muted">using <span className="mono">{n["Index Name"]}</span></span>}
                        {i === worst && nodes.length > 1 && <Pill tone="held">{plan.analyze ? "slowest" : "costliest"}</Pill>}
                        {(off >= 10 || off <= 0.1) && <Pill tone="bad-p">{off >= 10 ? `${num(Math.round(off))}x fewer rows than expected` : `${num(Math.round(1 / off))}x more rows than expected`}</Pill>}
                      </span>
                      {details.map(([k, v]) => (
                        <span key={k} className="dq-pn-d"><span className="muted">{k}</span> <span className="mono">{v}</span></span>
                      ))}
                    </div>
                  </td>
                  <td className="right">
                    <div className="dq-pbar">
                      <span className="num">{plan.analyze ? fmtMs(self) : num(Math.round(self * 100) / 100)}</span>
                      <span className="dq-pbar-t"><i style={{ width: `${share}%` }} /></span>
                      <span className="num muted">{share >= 0.1 ? `${share.toFixed(share >= 10 ? 0 : 1)}%` : "<0.1%"}</span>
                    </div>
                  </td>
                  <td className="right num">{exp != null ? num(exp) : "—"}</td>
                  {plan.analyze && <td className="right num">{got != null ? num(got) : "—"}</td>}
                  {plan.analyze && <td className="right num muted">{n["Actual Loops"] != null ? num(n["Actual Loops"]) : "—"}</td>}
                </tr>
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
