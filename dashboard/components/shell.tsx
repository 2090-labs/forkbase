"use client";

import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { createContext, ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError, apiBase, getKey, Project, setApiBase, setKey, Table } from "@/lib/api";
import { Dialog as D } from "@animate-ui/react/primitives/radix-ui";
import { RotatingText, RotatingTextContainer } from "@animate-ui/react/primitives/texts/rotating";
import { AgentPrompt, agentPrompt, CopyRow, projectPrompt, useOrigin } from "./connect";
import { Btn, Callout, Check, Icon, Lockup, Menu, Pill, Secret, Sheet, Tabs, Tip, useReturnFocus } from "./ui";

// ---- the project, once signed in ----
type Ctx = { project: Project; reload: () => Promise<void>; signOut: () => void };
const ProjectCtx = createContext<Ctx | null>(null);
export function useProject(): Ctx {
  const c = useContext(ProjectCtx);
  if (!c) throw new Error("useProject outside the gate");
  return c;
}

/** What the signed-in person may do: `admin` (the service key or an admin member), `operate` (decide runs and jobs). */
export function useCan() {
  const { project } = useProject();
  const role = project.me?.role ?? "owner";
  return { role, admin: role === "owner" || role === "admin", operate: role !== "viewer" };
}

/** Signs in with the service key or a member key, then shows the dashboard. */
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
      const k = key ?? getKey() ?? "";
      setError(
        err.status === 401 || err.status === 403
          ? k.startsWith("fbts_")
            ? "Your sign-in has ended. Sign in again."
            : "That is neither this server's service_role key nor a member key."
          : err.message,
      );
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
    // a password sign-in ends on the server too
    if (getKey()?.startsWith("fbts_")) void api("/platform/v1/logout", { method: "POST" }).catch(() => {});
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
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [remember, setRemember] = useState(false);
  const [busy, setBusy] = useState(false);
  const [other, setOther] = useState(false);
  const [base, setBase] = useState("");
  // "password" once the server says someone has one; the key form otherwise, or when asked for
  const [mode, setMode] = useState<"checking" | "password" | "key">("checking");
  const [hasPassword, setHasPassword] = useState(false);
  const [own, setOwn] = useState<string | null>(null);
  const server = other && base.trim() ? base.trim() : null;
  useEffect(() => {
    document.title = "Sign in · Forkbase";
    const b = localStorage.getItem("fb.api");
    if (b) {
      setOther(true);
      setBase(b);
    }
  }, []);
  useEffect(() => {
    let live = true;
    const t = setTimeout(async () => {
      try {
        const r = await fetch((server || window.location.origin).replace(/\/+$/, "") + "/platform/v1/login");
        const v = r.ok ? await r.json() : { password: false };
        if (!live) return;
        setHasPassword(!!v.password);
        setMode((m) => (m === "checking" ? (v.password ? "password" : "key") : m));
      } catch {
        if (live) setMode((m) => (m === "checking" ? "key" : m));
      }
    }, 250);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [server]);
  const shown = own ?? error;
  return (
    <main className="signin split">
      <section className="si-main">
      <Lockup size={23} />
      <form
        className="box"
        aria-busy={mode === "checking"}
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          setOwn(null);
          if (mode === "password") {
            setApiBase(server);
            try {
              const r = await api<{ token: string }>("/platform/v1/login", {
                method: "POST",
                key: "",
                body: { email: email.trim(), password, remember },
              });
              setPassword("");
              await onKey(r.token, remember, server);
            } catch (err) {
              setOwn((err as ApiError).status === 400 ? "Wrong email or password." : (err as ApiError).message);
            }
          } else {
            await onKey(k.trim(), remember, server);
          }
          setBusy(false);
        }}
      >
        <div>
          <h1>
            Sign in to <span className="g">Forkbase.</span>
          </h1>
          {mode === "password" ? (
            <p>With the email and password you chose when you set up Forkbase, or the ones an admin gave you.</p>
          ) : (
            <p>
              Paste your member key (<code className="inline">fbtm_…</code>, from an admin), or this server&apos;s <code className="inline">service_role</code> key. It stays in this browser tab.
            </p>
          )}
        </div>
        {mode === "password" ? (
          <>
            <label className="fl">
              <span>Email</span>
              <input className="in" type="email" name="email" autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} placeholder="you@company.com" required autoFocus />
            </label>
            <label className="fl">
              <span>Password</span>
              <input className="in" type="password" name="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} required aria-describedby={shown ? "si-err" : undefined} />
              {shown && <small className="err" id="si-err" role="alert">{shown}</small>}
            </label>
          </>
        ) : (
          <>
            {!hasPassword && mode === "key" && (
              <pre className="code" tabIndex={0}><span className="cm"># on the server: sign in with an email next time</span>{"\nforkbase owner --email you@company.com"}</pre>
            )}
            <label className="fl">
              <span>Member key or service role key</span>
              <input className="in mono" name="key" autoComplete="off" spellCheck={false} value={k} onChange={(e) => setK(e.target.value)} placeholder="fbtm_… or eyJhbGciOi…" required autoFocus />
              {shown && <small className="err" role="alert">{shown}</small>}
            </label>
          </>
        )}
        {other && (
          <label className="fl">
            <span>Server URL</span>
            <input className="in mono" value={base} onChange={(e) => setBase(e.target.value)} placeholder="http://127.0.0.1:8000" />
            <small>For `next dev`; leave empty to use this page&apos;s own server.</small>
          </label>
        )}
        <div className="gap2" style={{ justifyContent: "space-between" }}>
          <Check checked={remember} onChange={setRemember}>
            Remember on this device
          </Check>
          <Btn kind="ghost" small onClick={() => setOther(!other)}>
            {other ? "This server" : "Another server"}
          </Btn>
        </div>
        <Btn
          type="submit"
          kind="primary"
          disabled={busy || mode === "checking" || (mode === "password" ? !email.trim() || !password : !k.trim())}
          style={{ justifyContent: "center" }}
        >
          {busy ? "Checking…" : "Sign in"}
        </Btn>
        {hasPassword && (
          <Btn
            kind="ghost"
            small
            style={{ justifyContent: "center" }}
            onClick={() => {
              setOwn(null);
              setMode(mode === "password" ? "key" : "password");
            }}
          >
            {mode === "password" ? "Use a key instead" : "Use email and password"}
          </Btn>
        )}
      </form>
      <p className="si-foot">Built on the Chronos engine</p>
      </section>
      <aside className="si-aside" aria-hidden="true">
        <h2>
          Every{" "}
          <RotatingTextContainer text={["agent run", "dry run", "eval case", "replay"]} duration={2600} align="start" className="si-rot">
            <RotatingText />
          </RotatingTextContainer>{" "}
          works in a fork of your data.
        </h2>
        <p>Merge policies decide what reaches main. Anything they hold waits for you.</p>
      </aside>
    </main>
  );
}

// ---- frame ----
type Section = "home" | "tables" | "sql" | "database" | "auth" | "storage" | "realtime" | "agents" | "jobs" | "logs" | "api" | "settings";
type NavItem = { s: Section; href: string; icon: string; label: string };
const NAV: { label?: string; items: NavItem[] }[] = [
  { items: [{ s: "home", href: "/", icon: "home", label: "Overview" }] },
  {
    label: "Data",
    items: [
      { s: "tables", href: "/tables/", icon: "table", label: "Table editor" },
      { s: "sql", href: "/sql/", icon: "sql", label: "SQL editor" },
      { s: "database", href: "/database/", icon: "db", label: "Database" },
      { s: "storage", href: "/storage/", icon: "folder", label: "Storage" },
      { s: "realtime", href: "/realtime/", icon: "radio", label: "Realtime" },
    ],
  },
  {
    label: "Agents",
    items: [
      { s: "agents", href: "/agents/approvals/", icon: "bot", label: "Agents" },
      { s: "jobs", href: "/jobs/", icon: "zap", label: "Jobs" },
    ],
  },
  {
    label: "Platform",
    items: [
      { s: "auth", href: "/auth/users/", icon: "lock", label: "Authentication" },
      { s: "logs", href: "/logs/", icon: "logs", label: "Logs" },
      { s: "api", href: "/api/", icon: "code", label: "API docs" },
    ],
  },
];

export function Frame({ section, menu, menuTitle, children, full, wide }: { section: Section; menu?: ReactNode; menuTitle?: ReactNode; children: ReactNode; full?: boolean; wide?: boolean }) {
  const { project } = useProject();
  const [connect, setConnect] = useState<ConnectTab | null>(null);
  const [palette, setPalette] = useState(false);
  const [nav, setNav] = useState(false);
  // The sidebar folds to a rail on its own and opens over the page while the pointer (or focus) is on it. Pinning keeps
  // it open beside the page. Stored as "pinned" in fb.side; anything else is the folding rail.
  const [pinned, setPinned] = useState(false);
  const [peek, setPeek] = useState(false);
  const peekTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const peekSoon = (on: boolean) => {
    clearTimeout(peekTimer.current);
    peekTimer.current = setTimeout(() => setPeek(on), on ? 120 : 220);
  };
  useEffect(() => () => clearTimeout(peekTimer.current), []);
  const collapsed = !pinned && !peek;
  const path = usePathname();
  const search = useSearchParams();
  useEffect(() => setNav(false), [path, search]);
  useEffect(() => setPinned(localStorage.getItem("fb.side") === "pinned"), []);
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
  const pin = () => {
    const next = !pinned;
    setPinned(next);
    setPeek(false);
    localStorage.setItem("fb.side", next ? "pinned" : "auto");
  };
  const held = project.counts.held ?? 0;
  return (
    <div className={`app ${pinned ? "" : "rail"} ${collapsed ? "collapsed" : ""} ${peek && !pinned ? "peek" : ""} ${nav ? "nav-open" : ""}`}>
      <nav
        className="side"
        id="fb-nav"
        aria-label="Products"
        onMouseEnter={() => !pinned && peekSoon(true)}
        onMouseLeave={() => !pinned && peekSoon(false)}
        onFocus={(e) => !pinned && e.target.matches(":focus-visible") && peekSoon(true)}
        onBlur={(e) => !pinned && !e.currentTarget.contains(e.relatedTarget as Node | null) && peekSoon(false)}
      >
        <div className="side-brand">
          <Link href="/" aria-label="Forkbase home">
            <Lockup size={23} />
          </Link>
          {!collapsed && (
            <Tip label={pinned ? "Fold sidebar on its own" : "Keep sidebar open"}>
              <Btn kind="ghost" small iconOnly icon={pinned ? "left" : "right"} className="side-collapse" aria-label={pinned ? "Fold sidebar on its own" : "Keep sidebar open"} aria-pressed={pinned} onClick={pin} />
            </Tip>
          )}
        </div>
        {NAV.map((g, i) => (
          <div className="side-group" key={i}>
            {g.label && <h6>{g.label}</h6>}
            {g.items.map((r) => (
              <SideLink key={r.s} r={r} on={r.s === section} count={r.s === "agents" ? held : 0} collapsed={collapsed} />
            ))}
          </div>
        ))}
        <span className="sp" />
        <div className="side-foot">
          <SideLink r={{ s: "settings", href: "/settings/", icon: "settings", label: "Settings" }} on={section === "settings"} count={0} collapsed={collapsed} />
          <ModeCard />
        </div>
      </nav>
      {nav && <div className="scrim nav-scrim" onClick={() => setNav(false)} aria-hidden="true" />}
      <div className="main">
        <TopBar onConnect={setConnect} onSearch={() => setPalette(true)} nav={nav} onNav={() => setNav(!nav)} />
        <div className={`body ${menu ? "" : "nomenu"} ${nav ? "nav-open" : ""}`}>
          {menu && (
            <aside className="menu" aria-label={`${typeof menuTitle === "string" ? menuTitle : section} menu`}>
              <div className="menu-head">{menuTitle}</div>
              {menu}
            </aside>
          )}
          <main className="page">
            <div className={`wrap ${full ? "full" : ""} ${wide ? "wide" : ""}`}>{children}</div>
          </main>
        </div>
      </div>
      <ConnectSheet tab={connect} onTab={setConnect} onClose={() => setConnect(null)} />
      <Palette open={palette} onClose={() => setPalette(false)} />
    </div>
  );
}

function SideLink({ r, on, count, collapsed }: { r: NavItem; on: boolean; count: number; collapsed: boolean }) {
  const link = (
    <Link className="nav" href={r.href} aria-label={count ? `${r.label}, ${count} waiting` : r.label} aria-current={on ? "page" : undefined}>
      <Icon name={r.icon} />
      <span className="tx">{r.label}</span>
      {count > 0 && <span className="count">{count}</span>}
    </Link>
  );
  return collapsed ? <Tip label={r.label}>{link}</Tip> : link;
}

function TopBar({ onConnect, onSearch, nav, onNav }: { onConnect: (t: ConnectTab) => void; onSearch: () => void; nav: boolean; onNav: () => void }) {
  const router = useRouter();
  const { project, signOut } = useProject();
  const [dark, setDark] = useState(true);
  useEffect(() => setDark(document.documentElement.classList.contains("dark")), []);
  const flip = () => {
    const r = document.documentElement;
    const next = r.classList.contains("dark") ? "light" : "dark";
    r.classList.remove("dark", "light");
    r.classList.add(next);
    localStorage.setItem("fb.theme", next);
    setDark(next === "dark");
  };
  const host = typeof window === "undefined" ? "" : new URL(apiBase()).host;
  const me = project.me ?? { kind: "service", role: "owner" };
  const who = me.kind === "member" ? `${me.email} · ${me.role}` : "Service role key";
  const initials = me.kind === "member" ? (me.email ?? "?").slice(0, 2).toUpperCase() : "SR";
  return (
    <header className="top">
      <Btn kind="ghost" iconOnly icon={nav ? "x" : "menu"} className="nav-btn" aria-label={nav ? "Close navigation" : "Open navigation"} aria-expanded={nav} aria-controls="fb-nav" onClick={onNav} />
      <nav className="crumb" aria-label="Project">
        <Link href="/settings/" className="hide-sm">
          <span className="host">{host}</span>
          <Pill>{project.mode}</Pill>
        </Link>
        <span className="slash hide-sm" aria-hidden="true">/</span>
        <Link href="/agents/worlds/" aria-label="World: main">
          <Icon name="branch" style={{ color: "var(--fg-lighter)" }} />
          <span className="world">main</span>
        </Link>
      </nav>
      <span className="sp" />
      {me.kind === "member" && me.role !== "admin" && <span className="pill hide-sm" title="What your role lets you do: Project settings, Team">{me.role}</span>}
      <button className="search" aria-label="Search (Command K)" onClick={onSearch}>
        <Icon name="search" size={14} />
        <span>Search pages and tables…</span>
        <kbd>⌘K</kbd>
      </button>
      <span className="hide-sm">
        <Menu
          label="Connect"
          trigger={
            <button type="button" className="btn">
              <Icon name="plug" />
              Connect
              <Icon name="down" size={14} style={{ color: "var(--fg-lighter)" }} />
            </button>
          }
          items={[
            { label: "Connect project", icon: "plug", onSelect: () => onConnect("project") },
            { label: "Connect agent", icon: "bot", onSelect: () => onConnect("agent") },
          ]}
        />
      </span>
      <Tip label={dark ? "Light theme" : "Dark theme"}>
        <Btn iconOnly icon={dark ? "sun" : "moon"} aria-label={dark ? "Switch to light theme" : "Switch to dark theme"} onClick={flip} />
      </Tip>
      <Menu
        label="Account"
        trigger={
          <button className="avatar" aria-label={`Account and theme: ${who}`}>
            {initials}
          </button>
        }
        items={[
          { group: who },
          { label: dark ? "Light theme" : "Dark theme", icon: dark ? "sun" : "moon", onSelect: flip },
          { label: "Connect project", icon: "plug", onSelect: () => onConnect("project") },
          { label: "Connect agent", icon: "bot", onSelect: () => onConnect("agent") },
          { label: "API keys", icon: "key2", onSelect: () => router.push("/settings/?tab=keys") },
          { label: "Search", icon: "search", hint: <kbd>⌘K</kbd>, onSelect: onSearch },
          "sep",
          { label: "Sign out", icon: "out", danger: true, onSelect: signOut },
        ]}
      />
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
        <span>forkbase</span>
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
type ConnectTab = "project" | "agent";

/** The header's Connect sheet: wire an app to this project, or connect an AI client as an agent. Each tab opens with a
 * prompt for a coding agent, then the same thing by hand. */
function ConnectSheet({ tab, onTab, onClose }: { tab: ConnectTab | null; onTab: (t: ConnectTab) => void; onClose: () => void }) {
  const { project } = useProject();
  const origin = useOrigin();
  const url = origin;
  const js = `import { createClient } from '@supabase/supabase-js'

const forkbase = createClient(
  '${url}',
  process.env.FORKBASE_ANON_KEY,
  { auth: { flowType: 'pkce' } },
)`;
  const env = `FORKBASE_URL=${url}\nFORKBASE_ANON_KEY=${project.keys.anon}\nFORKBASE_SERVICE_ROLE_KEY=<service key: servers only>`;
  const claude = `claude mcp add --transport http forkbase ${url}/mcp`;
  const cursor = `{ "mcpServers": { "forkbase": { "url": "${url}/mcp" } } }`;
  const codex = `[mcp_servers.forkbase]\nurl = "${url}/mcp"`;
  const run = `curl -X POST ${url}/agents/v1/runs \\
  -H "apikey: $FORKBASE_SERVICE_ROLE_KEY" \\
  -H "authorization: Bearer $AGENT_TOKEN" \\
  -d '{"intent": "close duplicate claims"}'
# answers database_url: any Postgres driver works on the run's own world`;
  const t = tab ?? "project";
  return (
    <Sheet
      open={tab !== null}
      onClose={onClose}
      title={t === "project" ? "Connect project" : "Connect agent"}
      head={
        <Tabs
          small
          label="Connect"
          value={t}
          onChange={onTab}
          tabs={[
            { id: "project", label: "Connect project" },
            { id: "agent", label: "Connect agent" },
          ]}
        />
      }
    >
      {t === "project" ? (
        <>
          <AgentPrompt
            id="connect-project-h"
            prompt={origin ? projectPrompt(origin) : null}
            note={
              <>
                Keys stay out of the chat: the agent asks you to put them in your env file from{" "}
                <Link href="/settings/?tab=keys" onClick={onClose}>Settings</Link>.
              </>
            }
          >
            Paste this into your coding agent, in your app&apos;s folder. It asks a few questions, one at a time, then wires
            the app to this project: clients, tables with row-level security, sign-in, and agents with a merge policy.
          </AgentPrompt>
          <h3 className="connect-sec">By hand</h3>
          <p className="muted">Forkbase speaks the Supabase APIs, so supabase-js and the other Supabase clients work as they are.</p>
          <div className="stack">
            <span className="label">Project URL</span>
            <CopyRow value={url} label="the project URL" />
            <span className="label">Anon key · browsers and phones</span>
            <Secret value={project.keys.anon} label="the anon key" />
            <span className="label">Service role key · servers only</span>
            {project.keys.service_role ? <Secret value={project.keys.service_role} label="the service_role key" /> : <span className="muted">Admins only.</span>}
          </div>
          <Callout tone="warn" title="Keep the service key on servers">
            It bypasses row level security. Browsers and apps use the anon key.
          </Callout>
          <div className="stack">
            <span className="label">supabase-js</span>
            <pre className="code" tabIndex={0}>{js}</pre>
            <span className="label">.env</span>
            <pre className="code" tabIndex={0}>{env}</pre>
          </div>
        </>
      ) : (
        <>
          <AgentPrompt
            id="connect-agent-h"
            prompt={origin ? agentPrompt(origin) : null}
            note={
              <>
                No key goes in the chat. The browser asks you to sign in and pick which agent the client works as, and its
                merge policy decides what reaches the data.
              </>
            }
          >
            Paste this into your coding agent. It adds this project as an MCP server, then works through runs: every change
            happens in a fork and is proposed for merge.
          </AgentPrompt>
          <h3 className="connect-sec">By hand</h3>
          <div className="stack">
            <span className="label">MCP server</span>
            <CopyRow value={`${url}/mcp`} label="the MCP URL" />
            <span className="label">Claude Code</span>
            <pre className="code" tabIndex={0}>{claude}</pre>
            <span className="label">Cursor · .cursor/mcp.json</span>
            <pre className="code" tabIndex={0}>{cursor}</pre>
            <span className="label">Codex · ~/.codex/config.toml</span>
            <pre className="code" tabIndex={0}>{codex}</pre>
          </div>
          <p className="muted">
            Clients without OAuth send an agent&apos;s <code>fba_</code> token as a bearer token. Make one under{" "}
            <Link className="ul" href="/agents/agents/" onClick={onClose}>Agents and tokens</Link>.
          </p>
          <div className="stack">
            <span className="label">An agent run over HTTP</span>
            <pre className="code" tabIndex={0}>{run}</pre>
          </div>
        </>
      )}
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
  { label: "Row level security policies", href: "/auth/policies/", g: "Auth" },
  { label: "Sign-in methods", href: "/auth/settings/", g: "Auth" },
  { label: "Redirect URLs", href: "/auth/settings/?tab=urls", g: "Auth" },
  { label: "Google and GitHub sign-in", href: "/auth/settings/?tab=providers", g: "Auth" },
  { label: "Email and SMTP", href: "/auth/settings/?tab=email", g: "Auth" },
  { label: "Email templates", href: "/auth/settings/?tab=templates", g: "Auth" },
  { label: "API docs", href: "/api/", g: "Page" },
  { label: "Storage buckets", href: "/storage/", g: "Storage" },
  { label: "Approvals", href: "/agents/approvals/", g: "Agents" },
  { label: "Runs", href: "/agents/runs/", g: "Agents" },
  { label: "Evals", href: "/agents/evals/", g: "Agents" },
  { label: "Worlds and undo", href: "/agents/worlds/", g: "Agents" },
  { label: "Agents and tokens", href: "/agents/agents/", g: "Agents" },
  { label: "Declared agents", href: "/agents/declared/", g: "Agents" },
  { label: "Tools", href: "/agents/tools/", g: "Agents" },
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
  { label: "Schema diagram", href: "/database/?tab=diagram", g: "Database" },
  { label: "Indexes", href: "/database/?tab=indexes", g: "Database" },
  { label: "Views", href: "/database/?tab=views", g: "Database" },
  { label: "Functions (SQL)", href: "/database/?tab=functions", g: "Database" },
  { label: "Database triggers", href: "/database/?tab=triggers", g: "Database" },
  { label: "Enums", href: "/database/?tab=enums", g: "Database" },
  { label: "Database roles", href: "/database/?tab=roles", g: "Database" },
  { label: "Backups and restore", href: "/database/backups/", g: "Database" },
  { label: "Connection string", href: "/database/connection/", g: "Database" },
  { label: "Realtime clients and channels", href: "/realtime/", g: "Realtime" },
  { label: "Team members", href: "/settings/team/", g: "Settings" },
  { label: "Audit log", href: "/settings/audit/", g: "Settings" },
  { label: "API keys", href: "/settings/?tab=keys", g: "Settings" },
  { label: "Signing keys", href: "/settings/?tab=signing", g: "Settings" },
  { label: "General settings", href: "/settings/", g: "Settings" },
];

function Palette({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [q, setQ] = useState("");
  const [i, setI] = useState(0);
  const [tables, setTables] = useState<Table[]>([]);
  const router = useRouter();
  const inRef = useRef<HTMLInputElement>(null);
  const onCloseAutoFocus = useReturnFocus(open);
  useEffect(() => {
    if (!open) return;
    setQ("");
    setI(0);
    api<{ tables: Table[] }>("/platform/v1/tables").then((t) => setTables(t.tables), () => {});
  }, [open]);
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
    <D.Root open={open} onOpenChange={(o) => !o && onClose()}>
      <D.Portal>
      <D.Overlay className="modal-scrim" />
      <D.Content
        className="modal palette"
        aria-label="Search"
        onCloseAutoFocus={onCloseAutoFocus}
        aria-describedby={undefined}
        onOpenAutoFocus={(e) => {
          e.preventDefault();
          inRef.current?.focus();
        }}
      >
        <D.Title className="sr">Search</D.Title>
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
      </D.Content>
      </D.Portal>
    </D.Root>
  );
}
