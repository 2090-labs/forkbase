"use client";

import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Callout, Empty, Failed, LoadingRows, PageHead, Pill } from "@/components/ui";
import { useApi } from "@/lib/hooks";
import { cell } from "@/lib/format";

const EXAMPLE = `# policies/careful.toml: applied at start, one file a policy
max_rows = 50          # more rows than this waits for a person
max_deletes = 0        # any delete waits for a person
review_tables = ["payouts", "tiers"]   # changes here always wait
max_age = "1h"         # a world older than this waits`;

export default function Policies() {
  const { project } = useProject();
  const p = useApi<{ policies: Record<string, any>[]; default: string }>(project.agents ? "/agents/v1/policies" : null);
  const rows = p.data?.policies ?? [];
  const cols = [...new Set(rows.flatMap((r) => Object.keys(r)))];
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Merge policies" sub="What an agent's run may merge on its own. A merge a policy doesn't allow is held for a person, never applied." />
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={p.error} what="policies" />
          {p.data && (
            <Callout tone="info" title={<>Runs without a policy use <code>{p.data.default}</code></>}>Set it with <code>agents.default_policy</code> in chronobase.toml or <code>CHRONOBASE_DEFAULT_POLICY</code>.</Callout>
          )}
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Policies">
              <table>
                <thead><tr>{(cols.length ? cols : ["name", "rules"]).map((c) => <th key={c}>{c}</th>)}</tr></thead>
                {!p.data ? (
                  <LoadingRows cols={3} rows={2} />
                ) : (
                  <tbody>
                    {rows.map((r, i) => (
                      <tr key={i}>
                        {cols.map((c) => (
                          <td key={c} className={c === "name" || c === "policy" ? "mono" : "mono muted"}>
                            {c === "name" && r[c] === p.data!.default ? <span className="gap2">{cell(r[c])}<Pill tone="brand">default</Pill></span> : cell(r[c])}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {p.data && !rows.length && <Empty icon="shield" title="No policies yet">Add a file to the policies folder, as below, and restart.</Empty>}
            </div>
          </div>
          <div className="stack">
            <h2 className="sec">Policies as code</h2>
            <p className="muted">Each <code className="inline">policies/&lt;name&gt;.toml</code> in the data folder is a policy, its keys the engine&apos;s merge rules. Review them like code.</p>
            <pre className="code" tabIndex={0}>{EXAMPLE}</pre>
          </div>
        </>
      )}
    </Frame>
  );
}
