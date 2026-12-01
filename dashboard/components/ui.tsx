"use client";

import { createContext, ReactNode, useCallback, useContext, useEffect, useRef, useState } from "react";
import { ApiError } from "@/lib/api";

// ---- icons (1.6 stroke, 24 grid, as Studio's lucide set) ----
const P: Record<string, ReactNode> = {
  home: <path d="M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5v-6H9v6H4a1 1 0 0 1-1-1z" />,
  table: (<><rect x="3" y="4" width="18" height="16" rx="2" /><path d="M3 10h18M9 10v10" /></>),
  sql: (<><rect x="3" y="4" width="18" height="16" rx="2" /><path d="m7 10 3 2-3 2M13 15h4" /></>),
  lock: (<><rect x="5" y="11" width="14" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 8 0v4" /></>),
  folder: <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />,
  bot: (<><rect x="5" y="8" width="14" height="12" rx="2" /><path d="M12 4v4M9 13v2M15 13v2" /></>),
  logs: <path d="M4 6h16M4 10h16M4 14h10M4 18h6" />,
  menu: <path d="M4 7h16M4 12h16M4 17h16" />,
  settings: (<><circle cx="12" cy="12" r="3" /><path d="M12 2v3M12 19v3M4.2 4.2l2.1 2.1M17.7 17.7l2.1 2.1M2 12h3M19 12h3M4.2 19.8l2.1-2.1M17.7 6.3l2.1-2.1" /></>),
  logo: (<><path d="M4 12h5" /><path d="M9 12 15 6" /><path d="M9 12l6 6" /><circle cx="17" cy="5" r="2" /><circle cx="17" cy="19" r="2" /></>),
  branch: (<><circle cx="6" cy="6" r="2" /><circle cx="6" cy="18" r="2" /><circle cx="18" cy="8" r="2" /><path d="M6 8v8M18 10c0 4-6 3-11 6" /></>),
  plug: <path d="M12 3v6M8 5v4M16 5v4M6 9h12v3a6 6 0 0 1-12 0zM12 18v3" />,
  search: (<><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></>),
  sun: (<><circle cx="12" cy="12" r="4" /><path d="M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5 19 19M5 19l1.5-1.5M17.5 6.5 19 5" /></>),
  moon: <path d="M21 13A9 9 0 1 1 11 3a7 7 0 0 0 10 10z" />,
  shield: <path d="M12 3 4 6v6c0 5 3.5 8 8 9 4.5-1 8-4 8-9V6z" />,
  refresh: <path d="M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5" />,
  plus: <path d="M12 5v14M5 12h14" />,
  x: <path d="M18 6 6 18M6 6l12 12" />,
  up: <path d="m18 15-6-6-6 6" />,
  down: <path d="m6 9 6 6 6-6" />,
  right: <path d="m9 6 6 6-6 6" />,
  copy: (<><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M5 15V5a1 1 0 0 1 1-1h10" /></>),
  check: <path d="M20 6 9 17l-5-5" />,
  checkc: (<><circle cx="12" cy="12" r="9" /><path d="m8 12 3 3 5-6" /></>),
  warn: <path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0zM12 9v4M12 17h.01" />,
  info: (<><circle cx="12" cy="12" r="9" /><path d="M12 11v5M12 8h.01" /></>),
  term: <path d="m4 17 6-5-6-5M12 19h8" />,
  trash: <path d="M4 7h16M10 11v6M14 11v6M5 7l1 13h12l1-13M9 7V4h6v3" />,
  edit: <path d="M4 20h4L19 9l-4-4L4 16zM14 6l4 4" />,
  play: <path d="m7 5 12 7-12 7z" />,
  upload: <path d="M12 16V4M7 9l5-5 5 5M4 20h16" />,
  download: <path d="M12 4v12M7 11l5 5 5-5M4 20h16" />,
  file: (<><path d="M14 3H6a1 1 0 0 0-1 1v16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8z" /><path d="M14 3v5h5" /></>),
  key: (<><circle cx="8" cy="15" r="4" /><path d="m11 12 9-9M17 6l3 3" /></>),
  undo: <path d="M9 14 4 9l5-5M4 9h10a6 6 0 0 1 0 12h-3" />,
  out: <path d="M15 4h4a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1h-4M10 17l5-5-5-5M15 12H3" />,
  ext: <path d="M7 17 17 7M8 7h9v9" />,
  eye: (<><path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z" /><circle cx="12" cy="12" r="3" /></>),
  hook: <path d="M18 16.98h-5.99c-1.1 0-1.95.94-2.48 1.9A4 4 0 0 1 2 17c.01-.7.2-1.4.57-2M6 17l3.13-5.78c.53-.97.1-2.18-.5-3.1a4 4 0 1 1 6.89-4.06M12 6l3.13 5.73C15.66 12.7 16.9 13 18 13a4 4 0 0 1 0 8" />,
  key2: <path d="M7 17 3 21M14 4l6 6-7 7-6-6z" />,
  zap: <path d="M13 2 4 14h7l-1 8 9-12h-7z" />,
  clock: (<><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></>),
  code: <path d="m8 7-5 5 5 5M16 7l5 5-5 5" />,
};

export function Icon({ name, size, className = "", style }: { name: keyof typeof P | string; size?: number; className?: string; style?: React.CSSProperties }) {
  return (
    <svg className={`i ${className}`} viewBox="0 0 24 24" aria-hidden="true" style={size ? { width: size, height: size, ...style } : style}>
      {P[name]}
    </svg>
  );
}

// ---- buttons, pills ----
type BtnProps = React.ButtonHTMLAttributes<HTMLButtonElement> & {
  kind?: "primary" | "danger" | "ghost" | "default";
  icon?: string;
  iconOnly?: boolean;
  small?: boolean;
  ref?: React.Ref<HTMLButtonElement>;
};
export function Btn({ kind = "default", icon, iconOnly, small, className = "", children, type = "button", ...rest }: BtnProps) {
  const k = kind === "default" ? "" : `btn-${kind}`;
  return (
    <button type={type} className={`btn ${k} ${iconOnly ? "btn-icon" : ""} ${small ? "btn-sm" : ""} ${className}`} {...rest}>
      {icon && <Icon name={icon} />}
      {children}
    </button>
  );
}

const STATUS: Record<string, string> = {
  open: "info-p",
  held: "held",
  merged: "ok-p",
  merging: "info-p",
  rejected: "bad-p",
  discarded: "",
  expired: "",
  undone: "info-p",
  queued: "",
  running: "info-p",
  succeeded: "ok-p",
  failed: "bad-p",
  canceled: "",
  timed_out: "bad-p",
  slept: "info-p",
};
export function Pill({ children, tone = "" }: { children: ReactNode; tone?: string }) {
  return <span className={`pill ${tone}`}>{children}</span>;
}
export function StatusPill({ status }: { status: string }) {
  return <Pill tone={STATUS[status] ?? ""}>{status}</Pill>;
}

export function SearchField({ value, onChange, placeholder, label }: { value: string; onChange: (v: string) => void; placeholder: string; label: string }) {
  return (
    <label className="field">
      <Icon name="search" size={14} />
      <span className="sr">{label}</span>
      <input value={value} onChange={(e) => onChange(e.target.value)} placeholder={placeholder} />
    </label>
  );
}

// ---- tabs ----
export function Tabs<T extends string>({ tabs, value, onChange, label, small }: { tabs: { id: T; label: ReactNode; n?: number | string | null }[]; value: T; onChange: (v: T) => void; label: string; small?: boolean }) {
  return (
    <div className={small ? "sh-tabs" : "tabs"} role="tablist" aria-label={label}>
      {tabs.map((t) => (
        <button key={t.id} className="tab" role="tab" aria-selected={t.id === value} onClick={() => onChange(t.id)}>
          {t.label}
          {t.n !== undefined && t.n !== null && <span className="n">{t.n}</span>}
        </button>
      ))}
    </div>
  );
}

// ---- page parts ----
export function PageHead({ title, sub, children }: { title: string; sub?: ReactNode; children?: ReactNode }) {
  useEffect(() => {
    document.title = `${title} · Chronobase`;
  }, [title]);
  return (
    <div className="head">
      <div>
        <h1>{title}</h1>
        {sub && <p>{sub}</p>}
      </div>
      <span className="sp" />
      {children}
    </div>
  );
}

export function Empty({ icon = "check", title, children }: { icon?: string; title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <Icon name={icon} />
      <b>{title}</b>
      {children && <p>{children}</p>}
    </div>
  );
}

export function Callout({ tone = "warn", title, children, icon }: { tone?: "warn" | "info" | "bad" | "ok"; title: ReactNode; children?: ReactNode; icon?: string }) {
  const cls = tone === "warn" ? "" : tone;
  const ic = icon || (tone === "ok" ? "checkc" : tone === "info" ? "info" : "warn");
  return (
    <div className={`callout ${cls}`} role={tone === "bad" ? "alert" : "note"}>
      <Icon name={ic} />
      <div>
        <b>{title}</b>
        {children && <p>{children}</p>}
      </div>
    </div>
  );
}

export function Failed({ error, what }: { error: ApiError | Error | null; what: string }) {
  if (!error) return null;
  return (
    <Callout tone="bad" title={`Couldn't load ${what}`}>
      {error.message}
    </Callout>
  );
}

export function LoadingRows({ cols, rows = 3 }: { cols: number; rows?: number }) {
  return (
    <tbody className="loading-rows" aria-busy="true">
      {Array.from({ length: rows }).map((_, i) => (
        <tr key={i}>
          {Array.from({ length: cols }).map((_, j) => (
            <td key={j}>
              <div className="skel" style={{ width: j === 0 ? 180 : 80 }} />
            </td>
          ))}
        </tr>
      ))}
    </tbody>
  );
}

export function Kv({ rows }: { rows: [ReactNode, ReactNode][] }) {
  return (
    <dl className="kv">
      {rows.map(([k, v], i) => (
        <Fragment2 key={i} k={k} v={v} />
      ))}
    </dl>
  );
}
function Fragment2({ k, v }: { k: ReactNode; v: ReactNode }) {
  return (
    <>
      <dt>{k}</dt>
      <dd>{v}</dd>
    </>
  );
}

export function Cli({ cmd }: { cmd: string }) {
  return (
    <div className="cli" title="The same from a terminal">
      <Icon name="term" size={14} />
      <code>{cmd}</code>
    </div>
  );
}

// ---- copy ----
export function Copy({ text, label, show }: { text: string; label?: string; show?: string }) {
  const toast = useToast();
  return (
    <button
      type="button"
      className="copy"
      aria-label={`Copy ${label || text}`}
      onClick={(e) => {
        e.stopPropagation();
        void navigator.clipboard?.writeText(text);
        toast.ok(`Copied ${label || "to the clipboard"}`);
      }}
    >
      <span className="ellip" style={{ maxWidth: 240 }}>{show ?? text}</span>
      <Icon name="copy" />
    </button>
  );
}

export function Secret({ value, label }: { value: string; label: string }) {
  const [shown, setShown] = useState(false);
  const toast = useToast();
  return (
    <div className="secret">
      <code>{shown ? value : value.slice(0, 12) + "•".repeat(24)}</code>
      <Btn kind="ghost" iconOnly small icon="eye" aria-label={shown ? `Hide ${label}` : `Show ${label}`} onClick={() => setShown(!shown)} />
      <Btn
        kind="ghost"
        iconOnly
        small
        icon="copy"
        aria-label={`Copy ${label}`}
        onClick={() => {
          void navigator.clipboard?.writeText(value);
          toast.ok(`Copied ${label}`);
        }}
      />
    </div>
  );
}

// ---- sheet ----
export function Sheet({ open, onClose, title, head, children, foot, wide }: { open: boolean; onClose: () => void; title: string; head?: ReactNode; children: ReactNode; foot?: ReactNode; wide?: boolean }) {
  const ref = useRef<HTMLElement>(null);
  const back = useRef<Element | null>(null);
  useEffect(() => {
    if (!open) return;
    back.current = document.activeElement;
    const t = setTimeout(() => {
      const first = ref.current?.querySelector<HTMLElement>("[data-autofocus], input, textarea, select") || ref.current?.querySelector<HTMLElement>("button");
      first?.focus();
    }, 0);
    const k = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !document.querySelector(".modal")) onClose();
      if (e.key === "Tab" && ref.current) {
        const f = [...ref.current.querySelectorAll<HTMLElement>("button:not([disabled]),[href],input,select,textarea,[tabindex]:not([tabindex='-1'])")];
        if (!f.length) return;
        const [a, z] = [f[0], f[f.length - 1]];
        if (e.shiftKey && document.activeElement === a) {
          z.focus();
          e.preventDefault();
        } else if (!e.shiftKey && document.activeElement === z) {
          a.focus();
          e.preventDefault();
        }
      }
    };
    document.addEventListener("keydown", k);
    return () => {
      clearTimeout(t);
      document.removeEventListener("keydown", k);
      (back.current as HTMLElement | null)?.focus?.();
    };
  }, [open, onClose]);
  if (!open) return null;
  return (
    <>
      <div className="scrim" onClick={onClose} />
      <aside ref={ref} className="sheet" role="dialog" aria-modal="true" aria-label={title} style={wide ? { width: "min(880px,100vw)" } : undefined}>
        <div className="sh-head">
          <h2>{title}</h2>
          {head}
          <span className="sp" />
          <Btn kind="ghost" iconOnly icon="x" aria-label="Close (Esc)" onClick={onClose} />
        </div>
        <div className="sh-body">{children}</div>
        {foot && <div className="sh-foot">{foot}</div>}
      </aside>
    </>
  );
}

// ---- confirm ----
type Ask = { title: string; body?: ReactNode; ok: string; danger?: boolean; resolve: (v: boolean) => void; type?: string };
const ConfirmCtx = createContext<(a: Omit<Ask, "resolve">) => Promise<boolean>>(async () => false);
export const useConfirm = () => useContext(ConfirmCtx);

function Modal({ ask, done }: { ask: Ask; done: (v: boolean) => void }) {
  const [typed, setTyped] = useState("");
  const okRef = useRef<HTMLButtonElement>(null);
  const inRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    (ask.type ? inRef.current : okRef.current)?.focus();
    const k = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        done(false);
      }
    };
    document.addEventListener("keydown", k, true);
    return () => document.removeEventListener("keydown", k, true);
  }, [ask, done]);
  const can = !ask.type || typed === ask.type;
  return (
    <>
      <div className="modal-scrim" onClick={() => done(false)} />
      <div className="modal" role="alertdialog" aria-modal="true" aria-label={ask.title}>
        <div className="m-body">
          <h2>{ask.title}</h2>
          {ask.body && <div className="muted">{ask.body}</div>}
          {ask.type && (
            <label className="fl">
              <span>
                Type <code className="inline">{ask.type}</code> to confirm
              </span>
              <input ref={inRef} className="in mono" value={typed} onChange={(e) => setTyped(e.target.value)} onKeyDown={(e) => e.key === "Enter" && can && done(true)} />
            </label>
          )}
        </div>
        <div className="m-foot">
          <Btn onClick={() => done(false)}>Cancel</Btn>
          <Btn ref={okRef} kind={ask.danger ? "danger" : "primary"} disabled={!can} onClick={() => done(true)}>
            {ask.ok}
          </Btn>
        </div>
      </div>
    </>
  );
}

// ---- toast ----
type T = { id: number; text: ReactNode; bad?: boolean; action?: { label: string; run: () => void } };
type ToastApi = { ok: (t: ReactNode, action?: T["action"]) => void; bad: (t: ReactNode) => void };
const ToastCtx = createContext<ToastApi>({ ok: () => {}, bad: () => {} });
export const useToast = () => useContext(ToastCtx);

export function Providers({ children }: { children: ReactNode }) {
  const [toast, setToast] = useState<T | null>(null);
  const [ask, setAsk] = useState<Ask | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const show = useCallback((t: Omit<T, "id">) => {
    clearTimeout(timer.current);
    setToast({ ...t, id: Date.now() });
    timer.current = setTimeout(() => setToast(null), t.action ? 8000 : 4000);
  }, []);
  const api: ToastApi = {
    ok: useCallback((text: ReactNode, action?: T["action"]) => show({ text, action }), [show]),
    bad: useCallback((text: ReactNode) => show({ text, bad: true }), [show]),
  };
  const confirm = useCallback((a: Omit<Ask, "resolve">) => new Promise<boolean>((resolve) => setAsk({ ...a, resolve })), []);
  return (
    <ToastCtx.Provider value={api}>
      <ConfirmCtx.Provider value={confirm}>
        {children}
        {ask && (
          <Modal
            ask={ask}
            done={(v) => {
              ask.resolve(v);
              setAsk(null);
            }}
          />
        )}
        {toast && (
          <div className={`toast ${toast.bad ? "bad" : ""}`} role="status" key={toast.id}>
            <Icon name={toast.bad ? "warn" : "checkc"} />
            <span>{toast.text}</span>
            {toast.action && (
              <Btn
                onClick={() => {
                  toast.action!.run();
                  setToast(null);
                }}
              >
                {toast.action.label}
              </Btn>
            )}
            <Btn kind="ghost" iconOnly small icon="x" aria-label="Dismiss" onClick={() => setToast(null)} />
          </div>
        )}
      </ConfirmCtx.Provider>
    </ToastCtx.Provider>
  );
}
