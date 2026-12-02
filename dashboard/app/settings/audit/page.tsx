"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Empty, Failed, LoadingRows, PageHead, Pill, SearchField, Select } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

type Entry = { id: string; at: number; actor: string; role: string; method: string; path: string; status: number; target: string | null };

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

export default function Audit() {
  const [actor, setActor] = useState("");
  const [find, setFind] = useState("");
  const [more, setMore] = useState<Entry[]>([]);
  const [end, setEnd] = useState(false);
  const log = useApi<{ entries: Entry[] }>(`/platform/v1/audit?limit=200${actor ? `&actor=${encodeURIComponent(actor)}` : ""}`, 15000);
  const all = useMemo(() => [...(log.data?.entries ?? []), ...more], [log.data, more]);
  const actors = useMemo(() => [...new Set(all.map((e) => e.actor))].sort(), [all]);
  const f = find.trim().toLowerCase();
  const list = all.filter((e) => !f || e.path.toLowerCase().includes(f) || e.actor.toLowerCase().includes(f) || what(e).verb.toLowerCase().includes(f));
  const older = async () => {
    const last = all[all.length - 1];
    if (!last) return;
    const r = await api<{ entries: Entry[] }>(`/platform/v1/audit?limit=200&before=${last.at}${actor ? `&actor=${encodeURIComponent(actor)}` : ""}`);
    setMore((m) => [...m, ...r.entries]);
    if (r.entries.length < 200) setEnd(true);
  };
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <PageHead title="Audit log" sub="Every change a member made (and what their role refused), and the service key's changes to the team, backups, policies, auth settings and agents' runs." />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Search by what or who" label="Search the audit log" />
        <Select label="Who" value={actor} onChange={(v) => { setActor(v === "*" ? "" : v); setMore([]); setEnd(false); }} options={[{ value: "*", label: "Everyone" }, ...actors.map((a) => ({ value: a, label: a }))]} placeholder="Everyone" width={220} />
      </div>
      <Failed error={log.error} what="the audit log" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Audit log">
          <table>
            <thead><tr><th>When</th><th>Who</th><th>What</th><th className="right">Result</th></tr></thead>
            {!log.data ? <LoadingRows cols={4} /> : (
              <tbody>
                {list.map((e) => {
                  const w = what(e);
                  return (
                    <tr key={e.id}>
                      <td className="muted num" title={when(e.at)}>{ago(e.at)}</td>
                      <td><div className="t">{e.actor}</div><div className="sub">{e.role}</div></td>
                      <td>
                        <div className="t">{w.link ? <Link href={w.link}>{w.verb}</Link> : w.verb}</div>
                        <div className="sub mono">{e.method} {e.path}</div>
                      </td>
                      <td className="right">{e.status === 403 ? <Pill tone="bad-p">refused</Pill> : e.status >= 400 ? <Pill tone="held">{e.status}</Pill> : <Pill tone="ok-p">done</Pill>}</td>
                    </tr>
                  );
                })}
              </tbody>
            )}
          </table>
          {log.data && !list.length && <Empty icon="logs" title="Nothing recorded yet">Changes made through the dashboard&apos;s APIs show here, with who made them.</Empty>}
        </div>
        <div className="tfoot">
          <span>{list.length} {list.length === 1 ? "entry" : "entries"}</span>
          <span className="sp" />
          {log.data && (log.data.entries.length === 200 && !end) && <Btn small onClick={() => void older()}>Older</Btn>}
        </div>
      </div>
    </Frame>
  );
}
