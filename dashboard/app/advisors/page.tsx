"use client";

import "../admin.css";
import "../advisors.css";
import { Frame } from "@/components/shell";
import { Btn, Callout, Copy, Empty, Failed, Pill, Tabs } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { useApi, useQuery } from "@/lib/hooks";
import { highlight, num } from "@/lib/format";

type Level = "ERROR" | "WARN" | "INFO";
type Lint = {
  name: string;
  title: string;
  level: Level;
  facing: string;
  categories: string[];
  description: string;
  detail: string;
  remediation: string;
  remediation_sql: string | null;
  metadata: { schema: string; name: string; type: string };
  cache_key: string;
};
type Body = { type: string; mode: string; counts: { error: number; warn: number; info: number }; lints: Lint[]; skipped: { name: string; title: string; reason: string }[] };
type Kind = "security" | "performance";

const TONE: Record<Level, string> = { ERROR: "bad-p", WARN: "warn-p", INFO: "info-p" };
const WORD: Record<Level, string> = { ERROR: "Error", WARN: "Warning", INFO: "Info" };

export default function Advisors() {
  const [q, setQ] = useQuery();
  const kind: Kind = q.get("type") === "performance" ? "performance" : "security";
  const sec = useApi<Body>("/platform/v1/advisors?type=security");
  const perf = useApi<Body>("/platform/v1/advisors?type=performance");
  const st = kind === "security" ? sec : perf;
  const lints = st.data?.lints ?? [];
  const shown = (b: Body | undefined) => (b ? b.counts.error + b.counts.warn : null);

  return (
    <Frame section="advisors">
      <ConsoleHead
        title="Advisors"
        info={<>Checks of your schema, like Supabase&apos;s linter: open tables, risky policies and functions, missing indexes. Each comes with SQL that fixes it; read it before you run it.</>}
        facts={
          st.data && (
            <>
              <Fact label="Errors" tone={st.data.counts.error ? "bad" : undefined}>{num(st.data.counts.error)}</Fact>
              <Fact label="Warnings" tone={st.data.counts.warn ? "warn" : undefined}>{num(st.data.counts.warn)}</Fact>
              <Fact label="Info">{num(st.data.counts.info)}</Fact>
            </>
          )
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Check again" onClick={() => void Promise.all([sec.reload(), perf.reload()])} />
      </ConsoleHead>
      <Tabs
        label="Advisor"
        value={kind}
        onChange={(v) => setQ({ type: v === "security" ? null : v }, false)}
        tabs={[
          { id: "security", label: "Security", n: shown(sec.data) },
          { id: "performance", label: "Performance", n: shown(perf.data) },
        ]}
      />
      <Failed error={st.error} what="the advisors" />
      {st.data && st.data.skipped.length > 0 && (
        <Callout tone="info" title={`${st.data.skipped.length} ${st.data.skipped.length === 1 ? "check" : "checks"} skipped on this database`}>
          {st.data.skipped.map((s) => (
            <span key={s.name} className="adv-skip">
              <b>{s.title}</b>: {s.reason}
            </span>
          ))}
        </Callout>
      )}
      <Card title={kind === "security" ? "Security" : "Performance"} count={st.data ? num(lints.length) : undefined} flush>
        {!st.data && !st.error && <div className="adv-loading" aria-busy="true" />}
        {st.data && !lints.length && (
          <Empty icon="checkc" title="Nothing found">
            {kind === "security" ? "No security problems in the served schemas." : "No performance problems in your schemas."}
          </Empty>
        )}
        {lints.length > 0 && (
          <ul className="adv-list">
            {lints.map((l) => (
              <li key={l.cache_key}>
                <details>
                  <summary>
                    <Pill tone={TONE[l.level]}>{WORD[l.level]}</Pill>
                    <span className="adv-t">
                      <b>{l.title}</b>
                      <span className="mono muted">{l.metadata.schema}.{l.metadata.name}</span>
                    </span>
                    <span className="sp" />
                    <span className="muted adv-type">{l.metadata.type}</span>
                  </summary>
                  <div className="adv-body">
                    <p>{l.detail}</p>
                    <p className="muted">{l.description}</p>
                    <p>
                      <b>Fix: </b>
                      {l.remediation}
                    </p>
                    {l.remediation_sql && (
                      <div className="adv-sql">
                        <pre className="code" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(l.remediation_sql) }} />
                        <Copy text={l.remediation_sql} label="the SQL" show="Copy SQL" />
                      </div>
                    )}
                    <span className="mono muted adv-name">{l.name}</span>
                  </div>
                </details>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </Frame>
  );
}
