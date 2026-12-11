"use client";

import "../../admin.css";
import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Failed, Kv, Pill, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

type Step = "none" | "patch" | "minor" | "major";
type Last = { ok: boolean; from: string; to: string | null; by: string; backup?: string | null; at: number; error?: string; message?: string; rolled_back?: boolean };
type Body = {
  version: string;
  installed: string | null;
  engine: string | null;
  latest: { version: string; tag: string; engine: string | null; notes: string } | null;
  available: boolean;
  step: Step;
  auto_would: boolean;
  checked_at: number | null;
  check_error: string | null;
  settings: { check: boolean; auto: "off" | "patch" | "minor" | "major"; window: string; backup: boolean };
  install_dir: string | null;
  can_upgrade: boolean;
  why_not: string | null;
  restarts: boolean;
  phase: string | null;
  error: string | null;
  pending: { from: string; to: string; backup: string | null; by: string; at: number } | null;
  last: Last | null;
};

const STEP_TONE: Record<Step, string> = { none: "ok-p", patch: "info-p", minor: "warn-p", major: "bad-p" };
const AUTO: Record<Body["settings"]["auto"], string> = {
  off: "Off: nothing is installed by itself",
  patch: "Patch releases (1.2.3 to 1.2.4)",
  minor: "Patch and minor releases (1.2 to 1.3)",
  major: "Every release, major ones too",
};

export default function Upgrades() {
  const { admin } = useCan();
  const [busy, setBusy] = useState(false);
  const st = useApi<Body>("/platform/v1/upgrade", busy ? 2000 : 30000);
  const toast = useToast();
  const confirm = useConfirm();
  const d = st.data;
  const running = !!d?.phase || busy;

  const check = async () => {
    try {
      const r = await api<Body>("/platform/v1/upgrade?refresh=1");
      if (r.check_error) toast.bad(`Couldn't reach the releases: ${r.check_error}`);
      else toast.ok(r.available ? `Forkbase ${r.latest?.version} is out` : "Forkbase is up to date");
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const upgrade = async () => {
    if (!d?.latest) return;
    const yes = await confirm({
      title: `Upgrade to Forkbase ${d.latest.version}?`,
      body: `${d.step === "major" ? "This is a major release: read its notes first. " : ""}${d.settings.backup ? "The database is backed up first. " : ""}The new release is downloaded and checked, then this server restarts on it: requests pause for a few seconds. If it doesn't start, the old one comes back.`,
      ok: `Upgrade to ${d.latest.version}`,
      danger: d.step === "major",
    });
    if (!yes) return;
    try {
      await api("/platform/v1/upgrade", { method: "POST", body: { version: d.latest.version } });
      setBusy(true);
      toast.ok("Upgrading: this page follows it");
      void st.reload();
      // the server goes away while it restarts; once it answers as the new version, stop following
      const t = setInterval(async () => {
        try {
          const now = await api<Body>("/platform/v1/upgrade");
          if (now.version === d.latest?.version || (!now.phase && now.error)) {
            clearInterval(t);
            setBusy(false);
            if (now.version === d.latest?.version) toast.ok(`Forkbase ${now.version} is serving`);
            else toast.bad(now.error ?? "The upgrade failed");
            void st.reload();
          }
        } catch {
          // restarting
        }
      }, 2000);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const last = d?.last;
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Upgrades"
        info={<>This install&apos;s Forkbase release, the newest one out, and how upgrades happen. Upgrading keeps the old release beside the new one and goes back to it if the new one doesn&apos;t start.</>}
        facts={
          d && (
            <>
              <Fact label="Running">{d.version}</Fact>
              <Fact label="Newest" tone={d.available ? "warn" : "ok"}>{d.latest?.version ?? "not checked"}</Fact>
              <Fact label="Automatic">{d.settings.auto}</Fact>
            </>
          )
        }
      >
        {admin && (
          <Btn icon="refresh" onClick={() => void check()} disabled={running}>
            Check now
          </Btn>
        )}
        {admin && d?.available && d.can_upgrade && (
          <Btn kind="primary" icon="download" onClick={() => void upgrade()} disabled={running}>
            Upgrade to {d.latest?.version}
          </Btn>
        )}
      </ConsoleHead>
      <Failed error={st.error && !busy ? st.error : null} what="upgrades" />
      {d?.phase && (
        <Callout tone="info" title={`Upgrading: ${d.phase}`}>
          This page follows it. The server restarts at the end; it answers again in a few seconds.
        </Callout>
      )}
      {d && !d.phase && d.error && (
        <Callout tone="bad" title="The last upgrade didn't happen">
          {d.error}
        </Callout>
      )}
      {d?.available && !d.can_upgrade && d.why_not && (
        <Callout tone="info" title={`Forkbase ${d.latest?.version} is out`}>
          {d.why_not}
        </Callout>
      )}
      {d && d.installed && d.installed !== d.version && (
        <Callout tone="warn" title={`Forkbase ${d.installed} is installed, but this server runs ${d.version}`}>
          Restart it to run {d.installed}: <code>forkbase upgrade</code> on the server does it.
        </Callout>
      )}
      {d && (
        <Card title="Release">
          <Kv
            rows={[
              ["This server", <span className="mono" key="v">{d.version}</span>],
              ["Installed", <span className="mono" key="i">{d.installed ?? "unknown"}{d.install_dir ? ` in ${d.install_dir}` : ""}</span>],
              ["Engine", <span className="mono" key="e">{d.engine ?? "not beside forkbase"}</span>],
              [
                "Newest",
                d.latest ? (
                  <span key="l">
                    <span className="mono">{d.latest.version}</span> <Pill tone={STEP_TONE[d.step]}>{d.step === "none" ? "current" : d.step}</Pill>{" "}
                    <a className="link" href={d.latest.notes} target="_blank" rel="noreferrer">Release notes</a>
                  </span>
                ) : (
                  <span className="muted" key="l">not checked yet</span>
                ),
              ],
              ["Checked", <span key="c" title={d.checked_at ? when(d.checked_at) : undefined}>{d.checked_at ? ago(d.checked_at) : "never"}{d.check_error ? <span className="bad"> ({d.check_error})</span> : null}</span>],
            ]}
          />
        </Card>
      )}
      {d && (
        <Card title="How upgrades happen" info={<>Set in <code>[upgrades]</code> of forkbase.toml, or the <code>FORKBASE_UPGRADES_*</code> variables.</>}>
          <Kv
            rows={[
              ["Looks for releases", <Pill key="c" tone={d.settings.check ? "ok-p" : ""}>{d.settings.check ? "daily" : "off"}</Pill>],
              ["Installs by itself", <span key="a">{AUTO[d.settings.auto]}{d.settings.auto !== "off" && <span className="muted">, between {d.settings.window} UTC</span>}</span>],
              ["Backs up first", <Pill key="b" tone={d.settings.backup ? "ok-p" : "warn-p"}>{d.settings.backup ? "yes" : "no"}</Pill>],
            ]}
          />
          {d.auto_would && <p className="muted">Forkbase {d.latest?.version} will be installed in the next window.</p>}
          <Cli cmd="forkbase upgrade" />
        </Card>
      )}
      {last && (
        <Card title="Last upgrade">
          {last.ok ? (
            <Callout tone="ok" title={`${last.from} to ${last.to}, ${ago(last.at)}`}>
              By {last.by}.{last.backup ? ` Backup made before it: ${last.backup}.` : ""}
            </Callout>
          ) : (
            <Callout tone="bad" title={`${last.from} to ${last.to ?? "the newest"} failed, ${ago(last.at)}`}>
              {last.message ?? last.error}
              {last.rolled_back ? " The old release is running again." : ""}
            </Callout>
          )}
        </Card>
      )}
    </Frame>
  );
}
