"use client";

import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { createContext, ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError, apiBase, getKey, Project, setApiBase, setKey, Table } from "@/lib/api";
import { Btn, Callout, Icon, Pill, Secret, Sheet } from "./ui";

// ---- the project, once signed in ----
type Ctx = { project: Project; reload: () => Promise<void>; signOut: () => void };
const ProjectCtx = createContext<Ctx | null>(null);
export function useProject(): Ctx {
  const c = useContext(ProjectCtx);
  if (!c) throw new Error("useProject outside the gate");
  return c;
}

/** Signs in with the service key, then shows the dashboard. */
export function Gate({ children }: { children: ReactNode }) {
  const [project, setProject] = useState<Project | null>(null);
  const [state, setState] = useState<"loading" | "out" | "in">("loading");
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(async (key?: string) => {
    try {
      const p = await api<Project>("/platform/v1/project", key ? { key } : {});
      setProject(p);
      setState("in");
      setError(null);
      return true;
    } catch (e) {
      const err = e as ApiError;
      setError(err.status === 401 || err.status === 403 ? "That is not this server's service_role key." : err.message);
      setState("out");
      return false;
    }
  }, []);
  useEffect(() => {
    if (getKey()) void load();
    else setState("out");
  }, [load]);
  // the held count in the rail stays current
  useEffect(() => {
    if (state !== "in") return;
    const t = setInterval(() => document.visibilityState === "visible" && void load(), 30000);
    return () => clearInterval(t);
  }, [state, load]);
  const signOut = useCallback(() => {
    setKey(null);
    setProject(null);
    setState("out");
    setError(null);
  }, []);
  const ctx = useMemo(() => (project ? { project, reload: async () => void (await load()), signOut } : null), [project, load, signOut]);
  if (state === "loading") return <div className="signin" aria-busy="true" />;
  if (state === "out" || !ctx)
    return (
      <SignIn
        error={error}
        onKey={async (k, remember, base) => {
          setApiBase(base);
          setKey(k, remember);
          const ok = await load(k);
          if (!ok) setKey(null);
        }}
      />
    );
  return <ProjectCtx.Provider value={ctx}>{children}</ProjectCtx.Provider>;
}

function SignIn({ error, onKey }: { error: string | null; onKey: (k: string, remember: boolean, base: string | null) => Promise<void> }) {
  const [k, setK] = useState("");
  const [remember, setRemember] = useState(false);
  const [busy, setBusy] = useState(false);
  const [other, setOther] = useState(false);
  const [base, setBase] = useState("");
  useEffect(() => {
    document.title = "Sign in · Chronobase";
    const b = localStorage.getItem("cb.api");
    if (b) {
      setOther(true);
      setBase(b);
    }
  }, []);
  return (
    <main className="signin">
      <form
        className="box"
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          await onKey(k.trim(), remember, other && base.trim() ? base.trim() : null);
          setBusy(false);
        }}
      >
        <span className="logo" role="img" aria-label="Chronobase">
          <Icon name="logo" />
        </span>
        <div>
          <h1>Sign in to Chronobase</h1>
          <p>
            Paste this server&apos;s <code className="inline">service_role</code> key. It stays in this browser tab.
          </p>
        </div>
        <pre className="code" tabIndex={0}><span className="cm"># on the server</span>{"\nchronobase keys"}</pre>
        <label className="fl">
          <span>Service role key</span>
          <input className="in mono" name="key" autoComplete="off" spellCheck={false} value={k} onChange={(e) => setK(e.target.value)} placeholder="eyJhbGciOi..." required autoFocus />
          {error && <small className="err" role="alert">{error}</small>}
        </label>
        {other && (
          <label className="fl">
            <span>Server URL</span>
            <input className="in mono" value={base} onChange={(e) => setBase(e.target.value)} placeholder="http://127.0.0.1:8000" />
            <small>For `next dev`; leave empty to use this page&apos;s own server.</small>
          </label>
        )}
        <div className="gap2" style={{ justifyContent: "space-between" }}>
          <label className="check">
            <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
            Remember on this device
          </label>
          <Btn kind="ghost" small onClick={() => setOther(!other)}>
            {other ? "This server" : "Another server"}
          </Btn>
        </div>
        <Btn type="submit" kind="primary" disabled={busy || !k.trim()} style={{ height: 32, justifyContent: "center" }}>
          {busy ? "Checking…" : "Sign in"}
        </Btn>
      </form>
    </main>
  );
}

// ---- frame ----
type Section = "home" | "tables" | "sql" | "auth" | "storage" | "agents" | "jobs" | "logs" | "settings";
const RAIL: { s: Section; href: string; icon: string; label: string; split?: boolean }[] = [
  { s: "home", href: "/", icon: "home", label: "Project overview" },
  { s: "tables", href: "/tables/", icon: "table", label: "Table editor" },
  { s: "sql", href: "/sql/", icon: "sql", label: "SQL editor", split: true },
  { s: "auth", href: "/auth/users/", icon: "lock", label: "Authentication" },
  { s: "storage", href: "/storage/", icon: "folder", label: "Storage" },
  { s: "agents", href: "/agents/approvals/", icon: "bot", label: "Agents" },
  { s: "jobs", href: "/jobs/", icon: "zap", label: "Jobs" },
  { s: "logs", href: "/logs/", icon: "logs", label: "Logs" },
];

export function Frame({ section, menu, menuTitle, children, full, wide }: { section: Section; menu?: ReactNode; menuTitle?: ReactNode; children: ReactNode; full?: boolean; wide?: boolean }) {
  const { project } = useProject();
  const [connect, setConnect] = useState(false);
  const [palette, setPalette] = useState(false);
  const [nav, setNav] = useState(false);
  const path = usePathname();
  const search = useSearchParams();
  useEffect(() => setNav(false), [path, search]);
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPalette((p) => !p);
      }
      if (e.key === "Escape") setNav(false);
    };
    document.addEventListener("keydown", k);
    return () => document.removeEventListener("keydown", k);
  }, []);
  const held = project.counts.held ?? 0;
  return (
    <div className="app">
      <TopBar onConnect={() => setConnect(true)} onSearch={() => setPalette(true)} nav={nav} onNav={() => setNav(!nav)} />
      <div className={`body ${menu ? "" : "nomenu"} ${nav ? "nav-open" : ""}`}>
        {nav && <div className="scrim nav-scrim" onClick={() => setNav(false)} aria-hidden="true" />}
        <nav className="rail" id="cb-nav" aria-label="Products">
          {RAIL.map((r) => (
            <RailLink key={r.s} r={r} on={r.s === section} badge={r.s === "agents" && held > 0 ? held : 0} />
          ))}
          <span className="sp" />
          <RailLink r={{ href: "/settings/", icon: "settings", label: "Project settings" }} on={section === "settings"} badge={0} />
        </nav>
        {menu && (
          <aside className="menu" aria-label={`${typeof menuTitle === "string" ? menuTitle : section} menu`}>
            <div className="menu-head">{menuTitle}</div>
            {menu}
            <ModeCard />
          </aside>
        )}
        <main className="page">
          <div className={`wrap ${full ? "full" : ""} ${wide ? "wide" : ""}`}>{children}</div>
        </main>
      </div>
      <ConnectSheet open={connect} onClose={() => setConnect(false)} />
      {palette && <Palette onClose={() => setPalette(false)} />}
    </div>
  );
}

function RailLink({ r, on, badge }: { r: { href: string; icon: string; label: string; split?: boolean }; on: boolean; badge: number }) {
  return (
    <>
      <Link href={r.href} aria-label={badge ? `${r.label}, ${badge} waiting` : r.label} title={r.label} aria-current={on ? "page" : undefined}>
        <Icon name={r.icon} />
        {badge > 0 && <span className="badge" />}
      </Link>
      {r.split && <hr />}
    </>
  );
}

function TopBar({ onConnect, onSearch, nav, onNav }: { onConnect: () => void; onSearch: () => void; nav: boolean; onNav: () => void }) {
  const { project, signOut } = useProject();
  const [dark, setDark] = useState(true);
  useEffect(() => setDark(document.documentElement.classList.contains("dark")), []);
  const flip = () => {
    const r = document.documentElement;
    const next = r.classList.contains("dark") ? "light" : "dark";
    r.classList.remove("dark", "light");
    r.classList.add(next);
    localStorage.setItem("cb.theme", next);
    setDark(next === "dark");
  };
  const host = typeof window === "undefined" ? "" : new URL(apiBase()).host;
  return (
    <header className="top">
      <Btn kind="ghost" iconOnly icon={nav ? "x" : "menu"} className="nav-btn" aria-label={nav ? "Close navigation" : "Open navigation"} aria-expanded={nav} aria-controls="cb-nav" onClick={onNav} />
      <Link href="/" className="logo" aria-label="Chronobase home">
        <Icon name="logo" />
      </Link>
      <nav className="crumb" aria-label="Project">
        <span className="slash hide-sm" aria-hidden="true">/</span>
        <Link href="/settings/" className="hide-sm" style={{ display: "flex", alignItems: "center", gap: 8, height: 26, padding: "0 8px", borderRadius: 6 }}>
          <span className="world" style={{ fontFamily: "var(--font-sans)", fontSize: 13 }}>{host}</span>
          <Pill>{project.mode}</Pill>
        </Link>
        <span className="slash" aria-hidden="true">/</span>
        <Link href="/agents/worlds/" style={{ display: "flex", alignItems: "center", gap: 8, height: 26, padding: "0 8px", borderRadius: 6, minWidth: 0 }} aria-label="World: main">
          <Icon name="branch" size={14} style={{ color: "var(--fg-lighter)" }} />
          <span className="world">main</span>
          <span className="pill brand hide-sm">Production</span>
        </Link>
      </nav>
      <Btn kind="ghost" icon="plug" className="hide-sm" style={{ marginLeft: 8 }} onClick={onConnect}>
        Connect
      </Btn>
      <span className="sp" />
      <button className="search" aria-label="Search (Command K)" onClick={onSearch}>
        <Icon name="search" size={14} />
        <span>Search…</span>
        <kbd>⌘K</kbd>
      </button>
      <Btn kind="ghost" iconOnly icon={dark ? "sun" : "moon"} aria-label={dark ? "Switch to light theme" : "Switch to dark theme"} onClick={flip} />
      <Btn kind="ghost" iconOnly icon="out" aria-label="Sign out" title="Sign out" onClick={signOut} />
    </header>
  );
}

function ModeCard() {
  const { project } = useProject();
  const pg = project.database.version.match(/PostgreSQL ([\d.]+)/)?.[1];
  return (
    <div className="mode">
      <div className="r">
        <span style={{ color: "var(--fg)", fontWeight: 500 }}>{project.mode === "chronos" ? "Chronos mode" : "Postgres mode"}</span>
        {project.database.ok && (project.engine?.ok ?? true) ? <span className="ok">Healthy</span> : <span className="bad">Degraded</span>}
      </div>
      <div className="r">
        <span>{project.database.kind}</span>
        <b>{pg ?? "—"}</b>
      </div>
      <div className="r">
        <span>chronos engine</span>
        <b>{project.engine?.version?.replace(/^chronos\s*/, "") ?? (project.agents ? "attached" : "off")}</b>
      </div>
      <div className="r">
        <span>chronobase</span>
        <b>{project.version}</b>
      </div>
    </div>
  );
}

/** Menu parts: a titled section of links. */
export function MenuSec({ label, children }: { label?: string; children: ReactNode }) {
  return (
    <div className="menu-sec">
      {label && <div className="label">{label}</div>}
      {children}
    </div>
  );
}

export function MenuLink({ href, on, children, n, mono }: { href: string; on?: boolean; children: ReactNode; n?: number | null; mono?: boolean }) {
  const path = usePathname();
  const cur = on ?? path === href;
  return (
    <Link href={href} aria-current={cur ? "page" : undefined} className={mono ? "mono" : undefined}>
      <span className="tx">{children}</span>
      {!!n && <span className="n">{n}</span>}
    </Link>
  );
}

// ---- connect ----
function ConnectSheet({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { project } = useProject();
  const url = typeof window === "undefined" ? "" : apiBase();
  const js = `import { createClient } from '@supabase/supabase-js'

const chronobase = createClient(
  '${url}',
  process.env.CHRONOBASE_ANON_KEY,
)`;
  const env = `CHRONOBASE_URL=${url}\nCHRONOBASE_ANON_KEY=${project.keys.anon}\nCHRONOBASE_SERVICE_ROLE_KEY=<service key: servers only>`;
  const agent = `curl -X POST ${url}/agents/v1/runs \\
  -H "apikey: $CHRONOBASE_SERVICE_ROLE_KEY" \\
  -H "authorization: Bearer $AGENT_TOKEN" \\
  -d '{"intent": "close duplicate claims"}'
# answers database_url: any Postgres driver works on the run's own world`;
  return (
    <Sheet open={open} onClose={onClose} title="Connect to your project">
      <p className="muted">Chronobase speaks the Supabase APIs, so supabase-js and the other Supabase clients work as they are.</p>
      <div className="stack">
        <span className="label">Project URL</span>
        <Secret value={url} label="the project URL" />
        <span className="label">Anon key · browsers and phones</span>
        <Secret value={project.keys.anon} label="the anon key" />
        <span className="label">Service role key · servers only</span>
        <Secret value={project.keys.service_role} label="the service_role key" />
      </div>
      <Callout tone="warn" title="Keep the service key on servers">
        It bypasses row level security. Browsers and apps use the anon key.
      </Callout>
      <div className="stack">
        <span className="label">supabase-js</span>
        <pre className="code" tabIndex={0}>{js}</pre>
        <span className="label">.env</span>
        <pre className="code" tabIndex={0}>{env}</pre>
        <span className="label">An agent run</span>
        <pre className="code" tabIndex={0}>{agent}</pre>
      </div>
    </Sheet>
  );
}

// ---- ⌘K ----
const PAGES: { label: string; href: string; g: string }[] = [
  { label: "Project overview", href: "/", g: "Page" },
  { label: "Table editor", href: "/tables/", g: "Page" },
  { label: "SQL editor", href: "/sql/", g: "Page" },
  { label: "Users", href: "/auth/users/", g: "Auth" },
  { label: "Auth events", href: "/logs/?src=auth", g: "Auth" },
  { label: "Storage buckets", href: "/storage/", g: "Storage" },
  { label: "Approvals", href: "/agents/approvals/", g: "Agents" },
  { label: "Runs", href: "/agents/runs/", g: "Agents" },
  { label: "Worlds and undo", href: "/agents/worlds/", g: "Agents" },
  { label: "Agents and tokens", href: "/agents/agents/", g: "Agents" },
  { label: "Merge policies", href: "/agents/policies/", g: "Agents" },
  { label: "Webhooks", href: "/agents/webhooks/", g: "Agents" },
  { label: "Connected apps", href: "/agents/connections/", g: "Agents" },
  { label: "Jobs", href: "/jobs/", g: "Jobs" },
  { label: "Functions", href: "/jobs/functions/", g: "Jobs" },
  { label: "Deploy a function", href: "/jobs/functions/?new=1", g: "Jobs" },
  { label: "Schedules", href: "/jobs/schedules/", g: "Jobs" },
  { label: "Triggers", href: "/jobs/triggers/", g: "Jobs" },
  { label: "API logs", href: "/logs/", g: "Logs" },
  { label: "Agent events", href: "/logs/?src=agents", g: "Logs" },
  { label: "API keys", href: "/settings/?tab=keys", g: "Settings" },
  { label: "Signing keys", href: "/settings/?tab=signing", g: "Settings" },
  { label: "General settings", href: "/settings/", g: "Settings" },
];

function Palette({ onClose }: { onClose: () => void }) {
  const [q, setQ] = useState("");
  const [i, setI] = useState(0);
  const [tables, setTables] = useState<Table[]>([]);
  const router = useRouter();
  const inRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    inRef.current?.focus();
    api<{ tables: Table[] }>("/platform/v1/tables").then((t) => setTables(t.tables), () => {});
  }, []);
  const items = useMemo(() => {
    const all = [...PAGES, ...tables.map((t) => ({ label: `${t.schema}.${t.name}`, href: `/tables/?t=${encodeURIComponent(`${t.schema}.${t.name}`)}`, g: "Table" }))];
    const s = q.trim().toLowerCase();
    return s ? all.filter((x) => x.label.toLowerCase().includes(s) || x.g.toLowerCase().includes(s)) : all;
  }, [q, tables]);
  const go = (href: string) => {
    onClose();
    router.push(href);
  };
  return (
    <>
      <div className="modal-scrim" onClick={onClose} />
      <div className="modal palette" role="dialog" aria-modal="true" aria-label="Search">
        <div className="p-in">
          <Icon name="search" />
          <input
            ref={inRef}
            value={q}
            placeholder="Go to a page or table…"
            aria-label="Search pages and tables"
            onChange={(e) => {
              setQ(e.target.value);
              setI(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") onClose();
              if (e.key === "ArrowDown") {
                e.preventDefault();
                setI((x) => Math.min(x + 1, items.length - 1));
              }
              if (e.key === "ArrowUp") {
                e.preventDefault();
                setI((x) => Math.max(x - 1, 0));
              }
              if (e.key === "Enter" && items[i]) go(items[i].href);
            }}
          />
          <kbd>Esc</kbd>
        </div>
        {items.length ? (
          <ul role="listbox" aria-label="Results">
            {items.map((x, j) => (
              <li key={x.href + x.label}>
                <button role="option" aria-selected={j === i} onMouseEnter={() => setI(j)} onClick={() => go(x.href)}>
                  <Icon name={x.g === "Table" ? "table" : "right"} size={14} />
                  <span className={x.g === "Table" ? "mono" : undefined}>{x.label}</span>
                  <span className="g">{x.g}</span>
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <div className="p-empty">Nothing matches “{q}”.</div>
        )}
      </div>
    </>
  );
}
