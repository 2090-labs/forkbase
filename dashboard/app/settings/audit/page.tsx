"use client";

import "../../admin.css";
import Link from "next/link";
import { Fragment, useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Empty, Failed, Icon, LoadingRows, Num, Pill, SearchField, Select, Tabs, useToast } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, Spark } from "@/components/console";
import { TimeChart } from "@/components/chart";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Entry = { id: string; at: number; actor: string; role: string; method: string; path: string; status: number; target: string | null };
type Result = "all" | "done" | "refused" | "failed";

/** A path as words: what was done to what. */
function what(e: Entry): { verb: string; link?: string } {
  const p = e.path;
  const run = p.match(/^\/agents\/v1\/runs\/([^/]+)\/(\w+)$/);
  if (run) return { verb: `${run[2] === "undo" ? "undid" : run[2] === "approve" ? "approved" : run[2] === "reject" ? "rejected" : run[2] === "discard" ? "discarded" : run[2]} run ${run[1]}`, link: `/agents/runs/?id=${run[1]}` };
  const job = p.match(/^\/jobs\/v1\/jobs\/([^/]+)\/(\w+)$/);
  if (job) return { verb: `${job[2] === "cancel" ? "canceled" : "retried"} job ${job[1]}`, link: `/jobs/?id=${job[1]}` };
  const pol = p.match(/^\/agents\/v1\/policies\/(\w+)$/);
  if (pol) return { verb: `${e.method === "DELETE" ? "deleted" : "saved"} policy ${pol[1]}`, link: `/agents/policies/?edit=${pol[1]}` };
  if (p.startsWith("/platform/v1/members")) return { verb: `${e.method === "POST" ? (p.endsWith("/key") ? "made a new key for" : "added") : e.method === "DELETE" ? "removed" : "changed"} member ${e.target ?? ""}`.trim(), link: "/settings/team/" };
  if (p === "/platform/v1/backups/restore") return { verb: "restored main", link: "/database/backups/" };
  if (p === "/platform/v1/backups/checkpoints") return { verb: "made a checkpoint", link: "/database/backups/" };
  if (p === "/platform/v1/backups") return { verb: "made a backup", link: "/database/backups/" };
  if (p === "/platform/v1/sql") return { verb: "ran SQL", link: "/sql/" };
  if (p.startsWith("/rest/v1/")) return { verb: `${e.method === "POST" ? "inserted into" : e.method === "DELETE" ? "deleted from" : "updated"} ${e.target}`, link: `/tables/?t=public.${e.target}` };
  return { verb: `${e.method} ${p}` };
}

/** Which part of the product a path changes, for the breakdown. */
function area(p: string): string {
  if (p.startsWith("/agents/v1/runs")) return "Agents' runs";
  if (p.startsWith("/agents/v1/policies")) return "Merge policies";
  if (p.startsWith("/agents/")) return "Agents";
  if (p.startsWith("/jobs/")) return "Jobs";
  if (p.startsWith("/platform/v1/members") || p.endsWith("/login")) return "Team";
  if (p.startsWith("/platform/v1/backups")) return "Backups";
  if (p.startsWith("/platform/v1/sql")) return "SQL";
  if (p.startsWith("/rest/")) return "Table rows";
  if (p.startsWith("/auth/")) return "Auth";
  if (p.startsWith("/storage/")) return "Storage";
  if (p.startsWith("/gateway/")) return "Connections";
  if (p.startsWith("/platform/")) return "Platform";
  return "Other";
}

const result = (e: Entry): Exclude<Result, "all"> => (e.status === 403 ? "refused" : e.status >= 400 ? "failed" : "done");

/** Buckets that keep the chart under ~48 bars for the span the loaded entries cover. */
const STEPS = [60_000, 300_000, 900_000, 3_600_000, 3 * 3_600_000, 6 * 3_600_000, 86_400_000, 7 * 86_400_000];

function buckets(list: Entry[]) {
  if (!list.length) return { step: 3_600_000, points: [] as { at: number; values: number[] }[] };
  const lo = Math.min(...list.map((e) => e.at));
  const hi = Math.max(Date.now(), ...list.map((e) => e.at));
  const step = STEPS.find((s) => (hi - lo) / s <= 48) ?? STEPS[STEPS.length - 1];
  const start = Math.floor(lo / step) * step;
  const n = Math.floor((hi - start) / step) + 1;
  const pts = Array.from({ length: n }, (_, i) => ({ at: start + i * step, values: [0, 0, 0] }));
  for (const e of list) {
    const i = Math.floor((e.at - start) / step);
    const r = result(e);
    pts[i].values[r === "done" ? 0 : r === "refused" ? 1 : 2]++;
  }
  return { step, points: pts };
}

const METHOD = (m: string) => <span className={`ad-m ${m.toLowerCase()}`}>{m}</span>;

export default function Audit() {
  const [q, setQ] = useQuery();
  const actor = q.get("actor") ?? "";
  const [find, setFind] = useState("");
  const [res, setRes] = useState<Result>("all");
  const [open, setOpen] = useState<string | null>(null);
  const [more, setMore] = useState<{ key: string; entries: Entry[]; end: boolean }>({ key: "", entries: [], end: false });
  const toast = useToast();
  const log = useApi<{ entries: Entry[] }>(`/platform/v1/audit?limit=200${actor ? `&actor=${encodeURIComponent(actor)}` : ""}`, 15000);
  // older pages belong to the filter they were loaded under
  const extra = useMemo(() => (more.key === actor ? more.entries : []), [more, actor]);
  const end = more.key === actor && more.end;
  const all = useMemo(() => [...(log.data?.entries ?? []), ...extra], [log.data, extra]);
  const actors = useMemo(() => {
    const m = new Map<string, number>();
    for (const e of all) m.set(e.actor, (m.get(e.actor) ?? 0) + 1);
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
  }, [all]);
  const areas = useMemo(() => {
    const m = new Map<string, number>();
    for (const e of all) m.set(area(e.path), (m.get(area(e.path)) ?? 0) + 1);
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
  }, [all]);
  const counts = useMemo(() => {
    const c = { done: 0, refused: 0, failed: 0 };
    for (const e of all) c[result(e)]++;
    return c;
  }, [all]);
  const chart = useMemo(() => buckets(all), [all]);
  const f = find.trim().toLowerCase();
  const list = all.filter((e) => (res === "all" || result(e) === res) && (!f || e.path.toLowerCase().includes(f) || e.actor.toLowerCase().includes(f) || what(e).verb.toLowerCase().includes(f)));
  const oldest = all.length ? all[all.length - 1].at : null;
  const setActor = (v: string) => {
    setQ({ actor: v || null });
    setOpen(null);
  };
  const older = async () => {
    const last = all[all.length - 1];
    if (!last) return;
    try {
      const r = await api<{ entries: Entry[] }>(`/platform/v1/audit?limit=200&before=${last.at}${actor ? `&actor=${encodeURIComponent(actor)}` : ""}`);
      setMore({ key: actor, entries: [...extra, ...r.entries], end: r.entries.length < 200 });
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const copy = (text: string, label: string) => {
    void navigator.clipboard?.writeText(text);
    toast.ok(`Copied ${label}`);
  };
  const spark = (k: 0 | 1 | 2) => chart.points.map((p) => p.values[k]);
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Audit log"
        facts={
          log.data ? (
            <>
              <Fact label="Loaded">{num(all.length)}</Fact>
              <Fact label="People">{num(actors.length)}</Fact>
              <Fact label="Refused" tone={counts.refused ? "bad" : undefined}>{num(counts.refused)}</Fact>
              {oldest !== null && <span className="ov-meta" title={when(oldest)}>back to {ago(oldest)}</span>}
              <span className="ov-meta">refreshes every 15s</span>
            </>
          ) : undefined
        }
      >
        {actor && <Btn icon="x" onClick={() => setActor("")}>Everyone</Btn>}
      </ConsoleHead>
      <p className="ad-note">Every change a member made (and what their role refused), and the service key&apos;s changes to the team, backups, policies, auth settings and agents&apos; runs.</p>
      <Failed error={log.error} what="the audit log" />

      <Kpis label="Audit in what is loaded">
        <Kpi label="Entries" value={log.data ? <Num n={all.length} /> : "—"} sub={actor ? `by ${actor}` : "everyone"} spark={<Spark values={chart.points.map((p) => p.values[0] + p.values[1] + p.values[2])} />} />
        <Kpi label="Done" value={log.data ? <Num n={counts.done} /> : "—"} sub={all.length ? `${pct((counts.done / all.length) * 100)} of entries` : "…"} spark={<Spark values={spark(0)} color="var(--success)" />} />
        <Kpi label="Refused by role" tone={counts.refused ? "bad" : undefined} value={log.data ? <Num n={counts.refused} /> : "—"} sub="answered 403" spark={<Spark values={spark(1)} color="var(--destructive)" />} />
        <Kpi label="Failed" tone={counts.failed ? "warn" : undefined} value={log.data ? <Num n={counts.failed} /> : "—"} sub="other 4xx and 5xx" spark={<Spark values={spark(2)} color="var(--warning)" />} />
      </Kpis>

      <div className="ov-grid">
        <Card title="Actions over time" actions={<span className="muted">{chart.step >= 86_400_000 ? `${chart.step / 86_400_000}d` : chart.step >= 3_600_000 ? `${chart.step / 3_600_000}h` : `${chart.step / 60_000}m`} buckets</span>}>
          {!log.data ? (
            <div className="ov-skel" style={{ height: 200 }} />
          ) : (
            <TimeChart
              title="Audit entries by result"
              height={200}
              stepMs={chart.step}
              series={[
                { name: "Done", color: "var(--violet)" },
                { name: "Refused", color: "var(--destructive)" },
                { name: "Failed", color: "var(--warning)" },
              ]}
              points={chart.points}
              empty="Nothing recorded yet."
            />
          )}
        </Card>
        <Card title="By person" count={log.data ? num(actors.length) : undefined} flush>
          {log.data && !actors.length ? (
            <div className="ad-empty">No one yet.</div>
          ) : (
            <BarList labelWidth="16ch" rows={actors.slice(0, 8).map(([a, n]) => ({ key: a, label: a, n, href: `/settings/audit/?actor=${encodeURIComponent(a)}`, color: a === actor ? "var(--brand-fill)" : undefined }))} />
          )}
        </Card>
      </div>

      <div className="ov-grid">
        <Card
          title="Entries"
          count={log.data ? num(list.length) : undefined}
          flush
          actions={
            <Tabs
              small
              label="Result"
              value={res}
              onChange={setRes}
              tabs={[
                { id: "all", label: "All", n: all.length },
                { id: "done", label: "Done", n: counts.done },
                { id: "refused", label: "Refused", n: counts.refused },
                { id: "failed", label: "Failed", n: counts.failed },
              ]}
            />
          }
        >
          <div className="ov-card-b" style={{ paddingBottom: "var(--space-3)" }}>
            <div className="ad-tools">
              <SearchField value={find} onChange={setFind} placeholder="Search by what or who" label="Search the audit log" />
              <Select label="Who" value={actor || "*"} onChange={(v) => setActor(v === "*" ? "" : v)} options={[{ value: "*", label: "Everyone" }, ...[...new Set([actor, ...actors.map(([a]) => a)].filter(Boolean))].sort().map((a) => ({ value: a, label: a }))]} placeholder="Everyone" width={220} />
            </div>
          </div>
          <div className="scroll" tabIndex={0} role="region" aria-label="Audit log">
            <table className="ov-table ad-table ad-audit">
              <thead><tr><th style={{ width: 40 }}><span className="sr">Details</span></th><th>When</th><th>Who</th><th>What</th><th className="right">Result</th></tr></thead>
              {!log.data ? (
                <LoadingRows cols={5} rows={6} />
              ) : (
                <tbody>
                  {list.map((e) => {
                    const w = what(e);
                    const isOpen = open === e.id;
                    const r = result(e);
                    return (
                      <Fragment key={e.id}>
                        <tr className={isOpen ? "ad-open" : undefined} onClick={() => setOpen(isOpen ? null : e.id)} style={{ cursor: "pointer" }}>
                          <td>
                            <button type="button" className="ad-caret" aria-expanded={isOpen} aria-label={`Details of ${w.verb}`} onClick={(ev) => { ev.stopPropagation(); setOpen(isOpen ? null : e.id); }}>
                              <Icon name="right" size={14} />
                            </button>
                          </td>
                          <td className="muted num ad-when" title={when(e.at)}>{ago(e.at)}</td>
                          <td><div className="t">{e.actor}</div><div className="sub">{e.role}</div></td>
                          <td>
                            <div className="t">{w.link ? <Link href={w.link} onClick={(ev) => ev.stopPropagation()}>{w.verb}</Link> : w.verb}</div>
                            <div className="sub mono">{e.method} {e.path}</div>
                          </td>
                          <td className="right">{r === "refused" ? <Pill tone="bad-p">refused</Pill> : r === "failed" ? <Pill tone="held">{e.status}</Pill> : <Pill tone="ok-p">done</Pill>}</td>
                        </tr>
                        {isOpen && (
                          <tr className="ad-detail">
                            <td colSpan={5}>
                              <dl>
                                <div><dt>Entry</dt><dd className="mono">{e.id}<Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the entry id" onClick={() => copy(e.id, "the entry id")} /></dd></div>
                                <div><dt>At</dt><dd className="num">{when(e.at)}</dd></div>
                                <div><dt>Who</dt><dd>{e.actor} <span className="muted">as {e.role}</span></dd></div>
                                <div><dt>Request</dt><dd className="mono">{METHOD(e.method)} {e.path}<Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the path" onClick={() => copy(e.path, "the path")} /></dd></div>
                                <div><dt>Status</dt><dd className="num">{e.status}</dd></div>
                                <div><dt>Target</dt><dd className="mono">{e.target ?? <span className="muted">none</span>}</dd></div>
                                <div><dt>Area</dt><dd>{area(e.path)}</dd></div>
                                <div>
                                  <dt>Go to</dt>
                                  <dd>
                                    {w.link ? <Link href={w.link} style={{ textDecoration: "underline" }}>Open</Link> : <span className="muted">nothing to open</span>}
                                    {e.actor !== actor && <> · <button type="button" style={{ textDecoration: "underline" }} onClick={() => setActor(e.actor)}>only {e.actor}</button></>}
                                  </dd>
                                </div>
                              </dl>
                            </td>
                          </tr>
                        )}
                      </Fragment>
                    );
                  })}
                </tbody>
              )}
            </table>
            {log.data && !list.length && (all.length ? <div className="ad-empty">Nothing matches. Clear the search or pick another result.</div> : <Empty icon="logs" title="Nothing recorded yet">Changes made through the dashboard&apos;s APIs show here, with who made them.</Empty>)}
          </div>
          <div className="ad-foot">
            <span>{num(list.length)} of {num(all.length)} loaded</span>
            <span className="sp" />
            {log.data && log.data.entries.length === 200 && !end && <Btn small onClick={() => void older()}>Load older</Btn>}
          </div>
        </Card>
        <Card title="By area" count={log.data ? num(areas.length) : undefined} flush>
          {log.data && !areas.length ? <div className="ad-empty">No changes yet.</div> : <BarList labelWidth="14ch" rows={areas.map(([a, n]) => ({ key: a, label: a, n }))} />}
        </Card>
      </div>
    </Frame>
  );
}
