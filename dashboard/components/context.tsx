"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { KeyboardEvent, ReactNode, useState } from "react";
import { Popover as PO } from "@animate-ui/react/primitives/radix-ui";
import { currentBranch, currentProject, openBranch, openProject, onCloud } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, bytes, num } from "@/lib/format";
import { Icon } from "./ui";

type Status = "starting" | "running" | "failed" | "stopped";
type ProjectRow = { name: string; database: string; status: Status | string; size_bytes?: number | null };
type ProjectList = { enabled: boolean; main?: ProjectRow; projects: ProjectRow[] };
type BranchRow = { name: string; from?: string | null; status: Status | string; created_at?: number; created_by?: string | null };
type BranchList = { enabled: boolean; branches: BranchRow[] };

const TONE: Record<string, string> = { running: "var(--success)", starting: "var(--info)", failed: "var(--destructive)", stopped: "var(--fg-muted)" };
const FROM: Record<string, string> = { copy: "Copy of main", migrations: "From migrations" };
const DB: Record<string, string> = { postgres: "Postgres", chronos: "Chronos" };

/** Arrow keys move between the rows of the switcher, Home and End jump to the ends. */
function rove(e: KeyboardEvent<HTMLElement>) {
  if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
  const items = [...e.currentTarget.querySelectorAll<HTMLElement>("[data-ctx-item]:not([disabled])")];
  if (!items.length) return;
  e.preventDefault();
  const i = items.indexOf(document.activeElement as HTMLElement);
  const next = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : e.key === "ArrowDown" ? (i + 1) % items.length : (i - 1 + items.length) % items.length;
  items[next].focus();
}

/**
 * Where you are, in one control: the project (an install can hold several, each its own database) and, on the main
 * project, the dev branch (a full copy with its own database, keys and URL). Opens a switcher listing both.
 */
export function ContextSwitch({ mode, admin }: { mode: string; admin: boolean }) {
  const router = useRouter();
  const [open, setOpen] = useState(false);
  const [find, setFind] = useState("");
  const project = currentProject() ?? "main";
  const branch = currentBranch() ?? "main";
  const onMain = !currentProject();
  // a Cloud project is the whole install, and the header names it beside this
  const cloud = onCloud();
  const projects = useApi<ProjectList>(open && !cloud ? "/platform/v1/projects" : null);
  const branches = useApi<BranchList>(open && onMain ? "/platform/v1/branches" : null);
  const go = (href: string) => {
    setOpen(false);
    router.push(href);
  };
  const allProjects: ProjectRow[] = [{ name: "main", database: projects.data?.main?.database ?? mode, status: "running", size_bytes: projects.data?.main?.size_bytes }, ...(projects.data?.projects ?? [])];
  const allBranches: BranchRow[] = [{ name: "main", status: "running" }, ...(branches.data?.branches ?? [])];
  const label = cloud ? `Branch ${branch}. Switch branch` : onMain ? `Project ${project}, branch ${branch}. Switch project or branch` : `Project ${project}. Switch project`;

  const q = find.trim().toLowerCase();
  const shownProjects = allProjects.filter((p) => !q || p.name.includes(q));
  const shownBranches = allBranches.filter((b) => !q || b.name.includes(q));
  const long = (cloud ? 0 : allProjects.length) + allBranches.length > 8;

  const row = (o: { name: string; here: boolean; up: boolean; icon: string; meta: ReactNode; onPick: () => void }) => (
    <li key={o.name}>
      <button
        type="button"
        className="ctx-item"
        data-ctx-item=""
        aria-current={o.here ? "true" : undefined}
        disabled={!o.up && !o.here}
        autoFocus={o.here && !long}
        onClick={o.onPick}
      >
        <Icon name={o.icon} size={16} />
        <span className="ctx-text">
          <span className="ctx-name" title={o.name.length > 28 ? o.name : undefined}>{o.name}</span>
          <span className="ctx-meta">{o.meta}</span>
        </span>
        {o.here && <Icon name="check" size={16} className="ctx-check" />}
      </button>
    </li>
  );

  return (
    <PO.Root open={open} onOpenChange={(o) => { setOpen(o); if (!o) setFind(""); }}>
      <PO.Trigger asChild>
        <button type="button" className={`ctx ${branch !== "main" ? "on-branch" : ""}`} aria-label={label}>
          {!cloud && (
            <span className={`ctx-seg ${onMain && branch !== "main" ? "hide-sm" : ""}`}>
              <Icon name="db" size={14} />
              <span className="ctx-v">{project}</span>
            </span>
          )}
          {onMain && (
            <>
              {!cloud && <span className={`ctx-sep ${branch === "main" ? "hide-sm" : ""}`} aria-hidden="true">/</span>}
              <span className={`ctx-seg ctx-br ${branch === "main" && !cloud ? "hide-sm" : ""}`}>
                <Icon name="branch" size={14} />
                <span className="ctx-v">{branch}</span>
              </span>
            </>
          )}
          <Icon name="down" size={14} className="ctx-caret" />
        </button>
      </PO.Trigger>
      <PO.Portal>
        <PO.Content className="pop ctx-pop" align="start" sideOffset={6} collisionPadding={12} aria-label={cloud ? "Switch branch" : "Switch project or branch"} onKeyDown={rove}>
          {long && (
            <div className="ctx-find">
              <Icon name="search" size={14} />
              <input autoFocus value={find} onChange={(e) => setFind(e.target.value)} placeholder={cloud ? "Find a branch" : "Find a project or branch"} aria-label={cloud ? "Find a branch" : "Find a project or branch"} spellCheck={false} />
            </div>
          )}
          {!cloud && (
            <section aria-labelledby="ctx-p">
              <h3 id="ctx-p">Project</h3>
              <ul>
                {shownProjects.map((p) =>
                  row({
                    name: p.name,
                    here: p.name === project,
                    up: p.status === "running",
                    icon: "db",
                    meta: (
                      <>
                        {p.status === "running" ? DB[p.database] ?? p.database : <span style={{ color: TONE[p.status] }}>{p.status}</span>}
                        {p.size_bytes != null && <> · {bytes(p.size_bytes)}</>}
                      </>
                    ),
                    onPick: () => (p.name === project ? setOpen(false) : openProject(p.name)),
                  }),
                )}
                {projects.loading && !projects.data && <li className="ctx-skel"><span className="skel" /></li>}
              </ul>
            </section>
          )}
          {onMain && (
            <section aria-labelledby="ctx-b">
              <h3 id="ctx-b">Branch</h3>
              <ul>
                {shownBranches.map((b) =>
                  row({
                    name: b.name,
                    here: b.name === branch,
                    up: b.status === "running",
                    icon: "branch",
                    meta:
                      b.name === "main" ? (
                        "Default"
                      ) : (
                        <>
                          {b.status !== "running" && <span style={{ color: TONE[b.status] }}>{b.status} · </span>}
                          {b.from ? FROM[b.from] ?? b.from : "Branch"}
                          {b.created_at ? <> · {ago(b.created_at)}</> : null}
                        </>
                      ),
                    onPick: () => (b.name === branch ? setOpen(false) : openBranch(b.name === "main" ? null : b.name)),
                  }),
                )}
                {branches.loading && !branches.data && <li className="ctx-skel"><span className="skel" /></li>}
              </ul>
            </section>
          )}
          {q && (cloud || !shownProjects.length) && !shownBranches.length && <p className="ctx-none">Nothing matches.</p>}
          <footer className="ctx-foot">
            {onMain && admin && branches.data?.enabled && (
              <button type="button" className="ctx-act" data-ctx-item="" onClick={() => go("/settings/branches/?new=1")}>
                <Icon name="plus" size={14} />
                New branch
              </button>
            )}
            <button type="button" className="ctx-act" data-ctx-item="" onClick={() => go(onMain ? "/settings/branches/" : "/settings/projects/")}>
              {onMain ? "All branches" : "All projects"}
            </button>
            <span className="sp" />
            <button type="button" className="ctx-act" data-ctx-item="" onClick={() => go("/graph/")}>
              <Icon name="graph" size={14} />
              Version graph
            </button>
          </footer>
        </PO.Content>
      </PO.Portal>
    </PO.Root>
  );
}

/**
 * The agents working on the shown database: how many runs have a world open, and how many merges wait for a person.
 * Each part links to where it is dealt with.
 */
export function AgentStatus({ held, on }: { held: number; on: boolean }) {
  const runs = useApi<{ runs: { id: string }[] }>(on ? "/agents/v1/runs?status=open&limit=500" : null, 30000);
  if (!on) return null;
  const open = runs.data?.runs.length ?? null;
  const idle = open === 0 && held === 0;
  return (
    <div className="agst" role="group" aria-label="Agent runs">
      <Link href="/graph/?kinds=runs" className="agst-a" aria-label={open === null ? "Agent runs" : idle ? "Agents: no run open. Open the version graph" : `${open} agent ${open === 1 ? "run" : "runs"} open. Open the version graph`}>
        <span className={`agst-dot ${open ? "live" : ""}`} aria-hidden="true" />
        <span className="hide-md">Agents</span>
        {open === null ? <span className="muted">…</span> : idle ? <span className="muted">idle</span> : <b className="num">{num(open)} open</b>}
      </Link>
      {held > 0 && (
        <Link href="/agents/approvals/" className="agst-held" aria-label={`${held} ${held === 1 ? "merge" : "merges"} held for review`}>
          <b className="num">{num(held)}</b> <span className="agst-word">held</span>
        </Link>
      )}
    </div>
  );
}
