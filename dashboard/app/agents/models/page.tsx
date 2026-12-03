"use client";

import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff, usd } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, PageHead, Pill, Sheet, useConfirm, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago } from "@/lib/format";

type Price = { model: string; input_usd: number; output_usd: number; cached_input_usd: number | null; source: string; updated_at: number };
type Conn = { name: string; kind: string; meta: Record<string, unknown> };

const MODEL_KINDS: Record<string, string> = { anthropic: "Anthropic", openai: "OpenAI", openai_compatible: "OpenAI-compatible" };

export default function Models() {
  const { project } = useProject();
  const { admin } = useCan();
  const prices = useApi<{ prices: Price[] }>(project.agents ? "/gateway/v1/prices" : null);
  const conns = useApi<{ connections: Conn[] }>(project.agents && admin ? "/gateway/v1/connections" : null);
  const [editing, setEditing] = useState<Price | "new" | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const models = (conns.data?.connections ?? []).filter((c) => c.kind in MODEL_KINDS);
  const list = prices.data?.prices ?? [];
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
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Models" sub="Agents call models through Forkbase with their run's token: the policy's models and budgets apply, the provider's key stays here, and each call's tokens and cost land on its run.">
        {admin && project.agents && <Btn kind="primary" icon="plus" onClick={() => setEditing("new")}>Add a price</Btn>}
      </PageHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          {admin && conns.data && !models.length && (
            <Callout tone="info" title="No model connection yet">
              Add an Anthropic, OpenAI or OpenAI-compatible connection in <Link href="/settings/connections/">Settings, Connections</Link>; agents then call it by name.
            </Callout>
          )}
          {!!models.length && (
            <div className="card">
              <div className="card-head"><h2 className="sec">Calling a model</h2></div>
              <p className="muted">Point the provider&apos;s SDK at Forkbase and use the run&apos;s token as its key. Name the model as <code className="inline">connection/model</code>, or by itself when one connection speaks its format.</p>
              <ul className="words">
                {models.map((c) => (
                  <li key={c.name}>
                    <Pill>{MODEL_KINDS[c.kind]}</Pill>
                    <span>
                      <code>{c.name}</code>: base URL <code>{"$FORKBASE_URL/llm"}</code>
                      {c.kind === "anthropic" ? <> (Messages)</> : <> plus <code>/v1</code> (Chat Completions)</>}, model <code>{c.name}/…</code>
                    </span>
                  </li>
                ))}
              </ul>
              <Cli cmd={'curl $FORKBASE_URL/llm/v1/messages -H "x-api-key: $FORKBASE_RUN_TOKEN" -d \'{"model": "anthropic/claude-haiku-5-5", "max_tokens": 256, "messages": [...]}\''} />
            </div>
          )}
          <Failed error={prices.error} what="prices" />
          <div className="card">
            <div className="card-head"><h2 className="sec">Prices</h2><span className="sp" /><span className="muted">dollars per million tokens</span></div>
            <div className="scroll" tabIndex={0} role="region" aria-label="Prices">
              <table>
                <thead><tr><th>Model</th><th className="right">Input</th><th className="right">Output</th><th className="right">Cached input</th><th>Set by</th><th className="right"><span className="sr">Change</span></th></tr></thead>
                {!prices.data ? (
                  <LoadingRows cols={6} rows={4} />
                ) : (
                  <tbody>
                    {list.map((p) => (
                      <tr key={p.model}>
                        <td className="mono">{p.model}</td>
                        <td className="right num">{usd(p.input_usd)}</td>
                        <td className="right num">{usd(p.output_usd)}</td>
                        <td className="right num muted">{p.cached_input_usd == null ? "as input" : usd(p.cached_input_usd)}</td>
                        <td>{p.source === "admin" ? <span>an admin <span className="muted">{ago(p.updated_at)}</span></span> : <span className="muted">Forkbase</span>}</td>
                        <td className="right">
                          {admin && (
                            <>
                              <Btn small onClick={() => setEditing(p)}>Edit</Btn>{" "}
                              <Btn kind="danger" small onClick={() => void remove(p)}>Remove</Btn>
                            </>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {prices.data && !list.length && <Empty icon="bot" title="No prices">Calls are counted in tokens, with no cost, until a model has a price.</Empty>}
            </div>
          </div>
          <Edit price={editing} onClose={() => setEditing(null)} onDone={() => void prices.reload()} />
        </>
      )}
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
