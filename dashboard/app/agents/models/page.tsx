"use client";

import { Branded, Logo } from "@/components/logos";
import "../../agents-adv.css";
import "../../agents-platform.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff, usd } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Menu, PageHead, Pill, SearchField, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Kpi, Kpis } from "@/components/console";
import { CopyBtn, SortTh, useSlashFocus } from "@/components/agents-platform-kit";
import { api, apiBase } from "@/lib/api";
import { useApi, useStored } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Price = { model: string; input_usd: number; output_usd: number; cached_input_usd: number | null; source: string; updated_at: number };
type Conn = { name: string; kind: string; meta: Record<string, unknown> };
/** What runs decided in the range spent on models, by outcome (from the overview's stats). */
type Stats = { runs: { merged: number; held: number; rejected: number; undone: number }[]; model_cost_usd?: { merged: number; held: number; rejected: number; undone: number; other: number; calls: number; per_merged?: number } };

const MODEL_KINDS: Record<string, string> = { anthropic: "Anthropic", openai: "OpenAI", openai_compatible: "OpenAI-compatible" };
type Range = "24h" | "7d";
type SortK = "model" | "input_usd" | "output_usd" | "cached_input_usd" | "updated_at";
const OUTCOMES = [
  { k: "merged", label: "Merged", color: "var(--success)" },
  { k: "held", label: "Held", color: "var(--warning)" },
  { k: "rejected", label: "Rejected", color: "var(--destructive)" },
  { k: "undone", label: "Undone", color: "var(--violet)" },
  { k: "other", label: "Open or other", color: "var(--fg-muted)" },
] as const;

export default function Models() {
  const { project } = useProject();
  const { admin } = useCan();
  const prices = useApi<{ prices: Price[] }>(project.agents ? "/gateway/v1/prices" : null);
  const conns = useApi<{ connections: Conn[] }>(project.agents && admin ? "/gateway/v1/connections" : null);
  const [range, setRange] = useStored<Range>("fb.models.range", "7d");
  const st = useApi<Stats>(project.agents ? `/platform/v1/stats?range=${range}` : null, 30000);
  const [editing, setEditing] = useState<Price | "new" | null>(null);
  const [find, setFind] = useState("");
  const [src, setSrc] = useState<"all" | "admin" | "default">("all");
  const [sort, setSort] = useState<{ k: SortK; desc: boolean }>({ k: "model", desc: false });
  const [origin, setOrigin] = useState("");
  useEffect(() => setOrigin(apiBase()), []);
  useSlashFocus(".ap-find-prices");
  const toast = useToast();
  const confirm = useConfirm();
  const models = (conns.data?.connections ?? []).filter((c) => c.kind in MODEL_KINDS);
  const list = prices.data?.prices ?? [];
  const mine = list.filter((p) => p.source === "admin");
  const f = find.trim().toLowerCase();
  const rows = useMemo(() => {
    const out = list.filter((p) => (src === "all" ? true : src === "admin" ? p.source === "admin" : p.source !== "admin")).filter((p) => !f || p.model.toLowerCase().includes(f));
    const val = (p: Price) => (sort.k === "model" ? p.model : sort.k === "cached_input_usd" ? p.cached_input_usd ?? p.input_usd : p[sort.k]);
    out.sort((a, b) => {
      const x = val(a);
      const y = val(b);
      const c = typeof x === "string" ? x.localeCompare(String(y)) : (x as number) - (y as number);
      return sort.desc ? -c : c;
    });
    return out;
  }, [list, src, f, sort]);
  const maxOut = useMemo(() => Math.max(0, ...rows.map((p) => p.output_usd)), [rows]);
  const cheapest = list.length ? list.reduce((a, b) => (b.input_usd < a.input_usd ? b : a)) : null;
  const cost = st.data?.model_cost_usd;
  const spend = cost ? cost.merged + cost.held + cost.rejected + cost.undone + cost.other : null;
  const remove = async (p: Price) => {
    const ok = await confirm({
      title: `Remove the price of ${p.model}?`,
      body: p.source === "admin" ? <>Calls to it are then counted with no cost, unless Forkbase ships a price for it.</> : <>Forkbase writes its own price back at the next start.</>,
      ok: "Remove",
      danger: true,
    });
    if (!ok) return;
    try {
      await api(`/gateway/v1/prices/${encodeURIComponent(p.model)}`, { method: "DELETE" });
      toast.ok("Price removed");
      void prices.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <PageHead title="Models" sub="Agents call models through Forkbase with their run's token." />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Models"
        facts={
          <>
            {prices.data && <Fact label="Priced models">{num(list.length)}</Fact>}
            {prices.data && <Fact label="Set by an admin">{num(mine.length)}</Fact>}
            {admin && conns.data && <Fact label="Model connections" tone={models.length ? undefined : "warn"}>{num(models.length)}</Fact>}
            <span className="ov-meta">base URL <span className="mono">{origin ? `${origin}/llm` : "/llm"}</span></span>
          </>
        }
      >
        <Tabs small label="Spend range" value={range} onChange={setRange} tabs={[{ id: "24h", label: "24h" }, { id: "7d", label: "7d" }]} />
        {admin && <Btn kind="primary" icon="plus" onClick={() => setEditing("new")}>Add a price</Btn>}
      </ConsoleHead>

      {admin && conns.data && !models.length && (
        <Callout tone="info" title="No model connection yet">
          Add an Anthropic, OpenAI or OpenAI-compatible connection in <Link href="/settings/connections/">Settings, Connections</Link>; agents then call it by name.
        </Callout>
      )}
      <Failed error={st.error} what="model spend" />

      <Kpis label={`Model use in the last ${range}`}>
        <Kpi label="Model spend" value={spend !== null ? usd(spend) : "—"} sub={`runs decided in the last ${range}`} href="/agents/runs/" />
        <Kpi label="Calls" value={cost ? num(cost.calls) : "—"} sub={cost?.calls && spend !== null ? `${usd(spend / cost.calls)} a call` : "no model calls"} />
        <Kpi label="Per merged run" value={cost?.per_merged != null ? usd(cost.per_merged) : "—"} sub={cost ? `${usd(cost.merged)} on merged runs` : "…"} />
        <Kpi label="Spent on rejected" tone={cost?.rejected ? "warn" : undefined} value={cost ? usd(cost.rejected + cost.undone) : "—"} sub="rejected or undone runs" />
        <Kpi label="Cheapest input" value={cheapest ? usd(cheapest.input_usd) : "—"} sub={cheapest ? <span className="mono">{cheapest.model}</span> : "no prices"} />
      </Kpis>

      <div className="ov-grid">
        <Card title="Prices" count={prices.data ? num(list.length) : undefined} flush actions={<span className="muted">$ per million tokens</span>}>
          <div className="ap-tools">
            <Tabs
              small
              label="Set by"
              value={src}
              onChange={setSrc}
              tabs={[
                { id: "all", label: "All", n: list.length },
                { id: "admin", label: "Yours", n: mine.length },
                { id: "default", label: "Forkbase", n: list.length - mine.length },
              ]}
            />
            <span className="sp" />
            <span className="ap-find-prices"><SearchField value={find} onChange={setFind} placeholder="Search models  /" label="Search models" /></span>
          </div>
          <Failed error={prices.error} what="prices" />
          <div className="scroll" tabIndex={0} role="region" aria-label="Prices">
            <table className="ap-table av-fixed">
              <colgroup>
                <col />
                <col style={{ width: 84 }} />
                <col style={{ width: 150 }} />
                <col style={{ width: 100 }} />
                <col style={{ width: 120 }} />
                <col style={{ width: 48 }} />
              </colgroup>
              <thead>
                <tr>
                  <SortTh k="model" sort={sort} onSort={setSort}>Model</SortTh>
                  <SortTh k="input_usd" sort={sort} onSort={setSort} right>Input</SortTh>
                  <SortTh k="output_usd" sort={sort} onSort={setSort} right>Output</SortTh>
                  <SortTh k="cached_input_usd" sort={sort} onSort={setSort} right>Cached input</SortTh>
                  <SortTh k="updated_at" sort={sort} onSort={setSort}>Set by</SortTh>
                  <th className="right"><span className="sr">Change</span></th>
                </tr>
              </thead>
              {!prices.data ? (
                <LoadingRows cols={6} rows={4} />
              ) : (
                <tbody>
                  {rows.map((p) => (
                    <tr key={p.model}>
                      <td>
                        <span className="ap-id av-model">
                          {/^(claude|gpt|o\d|text-embedding|dall)/i.test(p.model) && <Logo brand={/^claude/i.test(p.model) ? "anthropic" : "openai"} size={13} />}
                          <span className="mono ellipsis">{p.model}</span>
                          <CopyBtn text={p.model} what={`the model name ${p.model}`} />
                        </span>
                      </td>
                      <td className="right num">{usd(p.input_usd)}</td>
                      <td className="right">
                        <span className="av-rate av-price" title={`${usd(p.output_usd)} per million output tokens; the bar is against the dearest model listed`}>
                          <span className="av-meter"><i style={{ width: `${maxOut ? (p.output_usd / maxOut) * 100 : 0}%`, background: "var(--violet)" }} /></span>
                          <span className="num">{usd(p.output_usd)}</span>
                        </span>
                      </td>
                      <td className="right num muted">{p.cached_input_usd == null ? "as input" : usd(p.cached_input_usd)}</td>
                      <td className="ellipsis">{p.source === "admin" ? <span title={when(p.updated_at)}>an admin <span className="muted">{ago(p.updated_at)}</span></span> : <span className="muted">Forkbase</span>}</td>
                      <td className="right">
                        {admin && (
                          <Menu
                            label={`${p.model} actions`}
                            trigger={<Btn kind="ghost" small iconOnly icon="more" aria-label={`More for ${p.model}`} />}
                            items={[
                              { label: "Edit price", icon: "edit", onSelect: () => setEditing(p) },
                              "sep",
                              { label: p.source === "admin" ? "Remove price" : "Remove", icon: "trash", danger: true, onSelect: () => void remove(p) },
                            ]}
                          />
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              )}
            </table>
            {prices.data && !list.length && <Empty icon="bot" title="No prices">Calls are counted in tokens, with no cost, until a model has a price.</Empty>}
            {prices.data && !!list.length && !rows.length && <Empty icon="search" title="No models match">Try another tab or search.</Empty>}
          </div>
        </Card>

        <div className="ap-stack">
          <Card title="Spend by run outcome" count={spend !== null ? usd(spend) : undefined}>
            <div className="seg" role="img" aria-label={OUTCOMES.map((o) => `${o.label} ${usd(cost?.[o.k] ?? 0)}`).join(", ")}>
              {spend ? OUTCOMES.map((o) => (cost?.[o.k] ? <span key={o.k} style={{ flexGrow: cost[o.k], background: o.color }} title={`${o.label}: ${usd(cost[o.k])}`} /> : null)) : <span className="seg-empty" />}
            </div>
            <dl className="seg-legend">
              {OUTCOMES.map((o) => (
                <div key={o.k}>
                  <dt><i style={{ background: o.color }} />{o.label}</dt>
                  <dd className="num" />
                  <dd className="num muted">{spend ? `${(((cost?.[o.k] ?? 0) / spend) * 100).toFixed(0)}%` : "—"}</dd>
                  <dd className="num">{cost ? usd(cost[o.k]) : "—"}</dd>
                </div>
              ))}
            </dl>
          </Card>
          {admin && (
            <Card title="Connections" count={conns.data ? num(models.length) : undefined} flush actions={<Link className="btn btn-sm" href="/settings/connections/">Manage</Link>}>
              {!conns.data ? (
                <div className="ov-card-b"><div className="ov-skel" style={{ height: 80 }} /></div>
              ) : !models.length ? (
                <p className="ap-none muted">None yet.</p>
              ) : (
                <ul className="eps ap-conn">
                  {models.map((c) => (
                    <li key={c.name}>
                      <Pill><Branded name={MODEL_KINDS[c.kind]} size={12} /></Pill>
                      <span className="ellipsis"><span className="mono">{c.name}/…</span> <span className="muted">{c.kind === "anthropic" ? "Messages" : "Chat Completions, /v1"}</span></span>
                      <CopyBtn text={`${origin}/llm${c.kind === "anthropic" ? "" : "/v1"}`} what={`the base URL for ${c.name}`} />
                    </li>
                  ))}
                </ul>
              )}
            </Card>
          )}
        </div>
      </div>

      {!!models.length && (
        <Card title="Calling a model" info={<>Point the provider&apos;s SDK at Forkbase and use the run&apos;s token as its key. Name the model as <code>connection/model</code>, or by itself when one connection speaks its format.</>}>
          <ul className="words">
            {models.map((c) => (
              <li key={c.name}>
                <Pill><Branded name={MODEL_KINDS[c.kind]} size={12} /></Pill>
                <span>
                  <code>{c.name}</code>: base URL <code>{"$FORKBASE_URL/llm"}</code>
                  {c.kind === "anthropic" ? <> (Messages)</> : <> plus <code>/v1</code> (Chat Completions)</>}, model <code>{c.name}/…</code>
                </span>
              </li>
            ))}
          </ul>
          <Cli cmd={'curl $FORKBASE_URL/llm/v1/messages -H "x-api-key: $FORKBASE_RUN_TOKEN" -d \'{"model": "anthropic/claude-haiku-5-5", "max_tokens": 256, "messages": [...]}\''} />
        </Card>
      )}
      <Edit price={editing} onClose={() => setEditing(null)} onDone={() => void prices.reload()} />
    </Frame>
  );
}

function Edit({ price, onClose, onDone }: { price: Price | "new" | null; onClose: () => void; onDone: () => void }) {
  const isNew = price === "new";
  const cur = price && price !== "new" ? price : null;
  const [vals, setVals] = useState<Record<string, string>>({});
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const value = (k: "model" | "input_usd" | "output_usd" | "cached_input_usd") =>
    k in vals ? vals[k] : cur ? (k === "model" ? cur.model : cur[k] == null ? "" : String(cur[k])) : "";
  const close = () => {
    setVals({});
    setErr(null);
    onClose();
  };
  const submit = async () => {
    setErr(null);
    setBusy(true);
    const model = value("model").trim();
    const cached = value("cached_input_usd").trim();
    try {
      await api(`/gateway/v1/prices/${encodeURIComponent(model)}`, {
        method: "PUT",
        body: { input_usd: Number(value("input_usd")), output_usd: Number(value("output_usd")), cached_input_usd: cached === "" ? null : Number(cached) },
      });
      onDone();
      close();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const field = (k: "input_usd" | "output_usd" | "cached_input_usd", label: string, hint?: string) => (
    <label className="fl">
      <span>{label}</span>
      <input className="in mono" type="number" min={0} step="any" value={value(k)} onChange={(e) => setVals({ ...vals, [k]: e.target.value })} required={k !== "cached_input_usd"} />
      {hint && <small>{hint}</small>}
    </label>
  );
  return (
    <Sheet
      open={price !== null}
      onClose={close}
      title={isNew ? "Add a price" : `Price of ${cur?.model ?? ""}`}
      foot={
        <>
          <Cli cmd={`PUT /gateway/v1/prices/${value("model") || "<model>"}`} />
          <span className="sp" />
          <Btn onClick={close}>Cancel</Btn>
          <Btn kind="primary" disabled={busy || !value("model")} onClick={() => void submit()}>Save</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't save the price">{err}</Callout>}
      {cur?.source === "default" && <Callout tone="info" title="Forkbase's price">Saving makes it yours: new versions of Forkbase leave it as you set it.</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        {isNew && (
          <label className="fl">
            <span>Model</span>
            <input className="in mono" value={value("model")} onChange={(e) => setVals({ ...vals, model: e.target.value })} placeholder="gpt-5-mini" required data-autofocus />
            <small>The provider&apos;s name for it, without the connection.</small>
          </label>
        )}
        {field("input_usd", "Input, $ per million tokens")}
        {field("output_usd", "Output, $ per million tokens")}
        {field("cached_input_usd", "Cached input, $ per million tokens (optional)", "Input read from the provider's cache; empty: the input price")}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
