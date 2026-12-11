"use client";

import "../../admin.css";
import "../../inbox.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Empty, Failed, LoadingRows, Pill, SearchField, Tabs } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { useApi, useQuery } from "@/lib/hooks";
import { num } from "@/lib/format";

type Source = "file" | "env" | "default";
type Setting = { section: string; key: string; value: unknown; source: Source; var: string | null; vars: string[] };
type Body = { file: string | null; mode: string; settings: Setting[] };

/** The sections in the order of `docs/configuration.md`, with their names on the page. */
const SECTIONS: [string, string][] = [
  ["", "Data"],
  ["server", "Server"],
  ["database", "Database"],
  ["chronos", "Chronos engine"],
  ["auth", "Auth"],
  ["auth.email", "Auth email"],
  ["auth.google", "Google sign-in"],
  ["auth.github", "GitHub sign-in"],
  ["rest", "REST"],
  ["realtime", "Realtime"],
  ["storage", "Storage"],
  ["agents", "Agents"],
  ["jobs", "Jobs"],
  ["gateway", "Gateway"],
  ["observe", "Observability"],
  ["backups", "Backups"],
  ["upgrades", "Upgrades"],
];

const FILTERS = ["all", "set", "env", "file", "default"] as const;
type Filter = (typeof FILTERS)[number];

const SOURCE: Record<Source, { label: string; tone: string }> = {
  env: { label: "variable", tone: "info-p" },
  file: { label: "file", tone: "ok-p" },
  default: { label: "default", tone: "" },
};

function Value({ v }: { v: unknown }) {
  if (v && typeof v === "object" && !Array.isArray(v) && (v as { secret?: boolean }).secret) {
    return (v as { set: boolean }).set ? <Pill tone="warn-p">set, hidden</Pill> : <span className="muted">not set</span>;
  }
  if (v === null || v === undefined || v === "") return <span className="muted">not set</span>;
  if (typeof v === "boolean") return <Pill tone={v ? "ok-p" : ""}>{v ? "on" : "off"}</Pill>;
  if (Array.isArray(v)) return v.length ? <span className="mono">{v.map(String).join(", ")}</span> : <span className="muted">none</span>;
  if (typeof v === "number") return <span className="mono num">{num(v)}</span>;
  return <span className="mono">{String(v)}</span>;
}

/** Text a search matches: the key, its section, its variables and its value (never a secret's). */
const hay = (s: Setting) =>
  [s.section, s.key, `${s.section}.${s.key}`, ...s.vars, typeof s.value === "object" && s.value && !Array.isArray(s.value) ? "" : JSON.stringify(s.value)].join(" ").toLowerCase();

export default function ServerSettings() {
  const st = useApi<Body>("/platform/v1/settings");
  const [q, setQ] = useQuery();
  const filter = (FILTERS as readonly string[]).includes(q.get("source") ?? "") ? (q.get("source") as Filter) : "all";
  const [find, setFind] = useState("");
  const items = st.data?.settings ?? [];
  const n = (f: Filter) => items.filter((s) => f === "all" || (f === "set" ? s.source !== "default" : s.source === f)).length;
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return items.filter((s) => (filter === "all" || (filter === "set" ? s.source !== "default" : s.source === filter)) && (!f || hay(s).includes(f)));
  }, [items, filter, find]);
  const groups = SECTIONS.map(([id, title]) => ({ id, title, rows: shown.filter((s) => s.section === id) })).filter((g) => g.rows.length);
  // a section the page doesn't name yet still shows, under its own key
  const known = new Set(SECTIONS.map(([id]) => id));
  for (const sec of [...new Set(shown.map((s) => s.section))].filter((x) => !known.has(x))) {
    groups.push({ id: sec, title: sec, rows: shown.filter((s) => s.section === sec) });
  }

  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Server"
        info={
          <>
            What this server runs with. A <code>FORKBASE_*</code> variable wins over <code>forkbase.toml</code>, which wins over the default. Change either, then restart. Secrets only show whether they are set.
          </>
        }
        facts={
          st.data && (
            <>
              <Fact label="File">{st.data.file ?? "none"}</Fact>
              <Fact label="From variables">{num(n("env"))}</Fact>
              <Fact label="From file">{num(n("file"))}</Fact>
            </>
          )
        }
      />
      <Failed error={st.error} what="the server's settings" />

      <div className="sv-tools">
        <div className="rn-tabs">
          <Tabs
            small
            label="Where settings come from"
            value={filter}
            onChange={(v) => setQ({ source: v === "all" ? null : v }, false)}
            tabs={[
              { id: "all", label: "All", n: st.data ? n("all") : null },
              { id: "set", label: "Changed", n: st.data ? n("set") : null },
              { id: "env", label: "Variables", n: st.data ? n("env") : null },
              { id: "file", label: "File", n: st.data ? n("file") : null },
              { id: "default", label: "Defaults", n: st.data ? n("default") : null },
            ]}
          />
        </div>
        <span className="apv-find">
          <SearchField value={find} onChange={setFind} placeholder="Search keys and variables" label="Search settings" />
        </span>
      </div>

      {!st.data && !st.error ? (
        <div className="card"><table className="ov-table ad-table"><LoadingRows cols={3} rows={6} /></table></div>
      ) : st.data && !groups.length ? (
        <Empty icon="search" title="No settings match">Clear the search or pick All.</Empty>
      ) : (
        <div className="sv-groups">
          {groups.map((g) => (
            <Card
              key={g.id}
              title={g.title}
              count={num(g.rows.length)}
              flush
              actions={g.id.startsWith("auth") ? <Link className="btn btn-sm" href="/auth/settings/">Auth settings</Link> : null}
              info={g.id.startsWith("auth") ? "Settings saved on the Auth settings page win over these while the server runs." : undefined}
            >
              <div className="scroll" tabIndex={0} role="region" aria-label={`${g.title} settings`}>
                <table className="ov-table ad-table sv-table">
                  <thead>
                    <tr><th>Key</th><th>Value</th><th>Source</th></tr>
                  </thead>
                  <tbody>
                    {g.rows.map((s) => (
                      <tr key={`${s.section}.${s.key}`}>
                        <td>
                          <span className="mono">{s.key}</span>
                          {s.vars.length > 0 && <div className="sub mono">{s.vars.join(", ")}</div>}
                        </td>
                        <td className="sv-v"><Value v={s.value} /></td>
                        <td>
                          <Pill tone={SOURCE[s.source].tone}>{SOURCE[s.source].label}</Pill>
                          {s.var && <div className="sub mono">{s.var}</div>}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </Card>
          ))}
        </div>
      )}
    </Frame>
  );
}
