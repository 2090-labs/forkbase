"use client";

import { createContext, ReactNode, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "motion/react";
import { AlertDialog as AD, Checkbox as CB, Dialog as D, DropdownMenu as DM, Select as SL, Switch as SW, Tabs as TB, Tooltip as TT } from "@animate-ui/react/primitives/radix-ui";
import { AnimateUIProvider } from "@animate-ui/react/provider";
import { SlidingNumber } from "@animate-ui/react/primitives/texts/sliding-number";
import { ApiError } from "@/lib/api";

// ---- icons (1.75 stroke, 24 grid, lucide-style) ----
const P: Record<string, ReactNode> = {
  home: <path d="M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5v-6H9v6H4a1 1 0 0 1-1-1z" />,
  table: (<><rect x="3" y="4" width="18" height="16" rx="2" /><path d="M3 10h18M9 10v10" /></>),
  sql: (<><rect x="3" y="4" width="18" height="16" rx="2" /><path d="m7 10 3 2-3 2M13 15h4" /></>),
  lock: (<><rect x="5" y="11" width="14" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 8 0v4" /></>),
  folder: <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />,
  bot: (<><rect x="5" y="8" width="14" height="12" rx="2" /><path d="M12 4v4M9 13v2M15 13v2" /></>),
  logs: <path d="M4 6h16M4 10h16M4 14h10M4 18h6" />,
  chart: <path d="M3 20h18M6 16v-5M11 16V6M16 16v-8M21 16v-3" />,
  menu: <path d="M4 7h16M4 12h16M4 17h16" />,
  settings: (<><circle cx="12" cy="12" r="3" /><path d="M12 2v3M12 19v3M4.2 4.2l2.1 2.1M17.7 17.7l2.1 2.1M2 12h3M19 12h3M4.2 19.8l2.1-2.1M17.7 6.3l2.1-2.1" /></>),
  branch: (<><circle cx="6" cy="6" r="2" /><circle cx="6" cy="18" r="2" /><circle cx="18" cy="8" r="2" /><path d="M6 8v8M18 10c0 4-6 3-11 6" /></>),
  plug: <path d="M12 3v6M8 5v4M16 5v4M6 9h12v3a6 6 0 0 1-12 0zM12 18v3" />,
  search: (<><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></>),
  sun: (<><circle cx="12" cy="12" r="4" /><path d="M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5 19 19M5 19l1.5-1.5M17.5 6.5 19 5" /></>),
  moon: <path d="M21 13A9 9 0 1 1 11 3a7 7 0 0 0 10 10z" />,
  shield: <path d="M12 3 4 6v6c0 5 3.5 8 8 9 4.5-1 8-4 8-9V6z" />,
  refresh: <path d="M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5" />,
  plus: <path d="M12 5v14M5 12h14" />,
  minus: <path d="M5 12h14" />,
  expand: <path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" />,
  collapse: <path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" />,
  graph: (<><path d="M3 6h18" /><circle cx="7" cy="6" r="1.6" /><circle cx="17" cy="6" r="1.6" /><path d="M7 7.6c0 4 2 5.4 5 5.4h4" /><circle cx="17.6" cy="13" r="1.6" /><path d="M10 6c0 7 2 11.5 5 11.5h1" /><circle cx="17.6" cy="17.5" r="1.6" /></>),
  x: <path d="M18 6 6 18M6 6l12 12" />,
  up: <path d="m18 15-6-6-6 6" />,
  down: <path d="m6 9 6 6 6-6" />,
  more: (<><circle cx="5" cy="12" r="1.2" /><circle cx="12" cy="12" r="1.2" /><circle cx="19" cy="12" r="1.2" /></>),
  right: <path d="m9 6 6 6-6 6" />,
  left: <path d="m15 6-6 6 6 6" />,
  copy: (<><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M5 15V5a1 1 0 0 1 1-1h10" /></>),
  check: <path d="M20 6 9 17l-5-5" />,
  filter: <path d="M4 5h16l-6 7.5V19l-4 1.5v-8z" />,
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
  db: (<><ellipse cx="12" cy="5" rx="8" ry="3" /><path d="M4 5v14c0 1.7 3.6 3 8 3s8-1.3 8-3V5" /><path d="M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3" /></>),
  radio: (<><circle cx="12" cy="12" r="2" /><path d="M16.2 7.8a6 6 0 0 1 0 8.4M7.8 16.2a6 6 0 0 1 0-8.4M19 5a10 10 0 0 1 0 14M5 19A10 10 0 0 1 5 5" /></>),
  users: (<><circle cx="9" cy="8" r="3.5" /><path d="M2.5 20c.6-3.4 3.3-5.5 6.5-5.5s5.9 2.1 6.5 5.5" /><path d="M16 4.6a3.5 3.5 0 0 1 0 6.8M18 14.8c2 .7 3.2 2.6 3.5 5.2" /></>),
  archive: (<><rect x="3" y="4" width="18" height="5" rx="1" /><path d="M5 9v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9M10 13h4" /></>),
  code: <path d="m8 7-5 5 5 5M16 7l5 5-5 5" />,
};

// ---- the mark: a fork. Main runs along the bottom; a world lifts off it up a 45 degree spine and runs alongside.
// The same drawing as Chronos's mark (chronos-cloud web/src/design/mark.ts): Forkbase is built on the Chronos engine.
export function Mark({ size = 22 }: { size?: number }) {
  return (
    <svg className="mark" viewBox="0 0 32 16" width={size} height={size / 2} aria-hidden="true">
      <path d="M0 16L6 10H32L26 16Z" fill="var(--mark-main)" />
      <path d="M7.4 8.6L16 0H32L26 6H18.49L15.89 8.6Z" fill="var(--mark-world)" />
    </svg>
  );
}

/** The mark and the word, as the site's lockup sets them. */
export function Lockup({ size = 22 }: { size?: number }) {
  return (
    <span className="lockup" role="img" aria-label="Forkbase">
      <Mark size={size} />
      <span className="word" aria-hidden="true">forkbase</span>
    </span>
  );
}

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
export function Tabs<V extends string>({ tabs, value, onChange, label, small }: { tabs: { id: V; label: ReactNode; n?: number | string | null }[]; value: V; onChange: (v: V) => void; label: string; small?: boolean }) {
  // Animate UI's tabs: one indicator (a copy of the active tab's look, here its underline) slides between tabs.
  return (
    <TB.Root value={value} onValueChange={(v) => onChange(v as V)} activationMode="manual">
      <TB.List className={small ? "sh-tabs" : "tabs"} aria-label={label}>
        {tabs.map((t) => (
          <TB.Trigger key={t.id} value={t.id} className="tab">
            {t.label}
            {t.n !== undefined && t.n !== null && <span className="n">{t.n}</span>}
          </TB.Trigger>
        ))}
      </TB.List>
    </TB.Root>
  );
}

// ---- page parts ----
/** An (i) button; its tooltip carries the longer note about a page or card. Opens on hover and on keyboard focus. */
export function Info({ children, label }: { children: ReactNode; label: string }) {
  return (
    <Tip label={<span className="tip-note">{children}</span>} side="bottom">
      <button type="button" className="info-btn" aria-label={label}>
        <Icon name="info" size={16} />
      </button>
    </Tip>
  );
}

export function PageHead({ title, sub, children }: { title: string; sub?: ReactNode; children?: ReactNode }) {
  useEffect(() => {
    document.title = `${title} · Forkbase`;
  }, [title]);
  return (
    <div className="head">
      <div>
        <div className="ov-h1">
          <h1>{title}</h1>
          {sub && <Info label={`About ${title}`}>{sub}</Info>}
        </div>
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
  // A 404 from a route this dashboard knows means the server is an older release without that feature.
  if ((error as ApiError).status === 404)
    return (
      <Callout tone="info" title={`This server has no ${what}`}>
        Its Forkbase release is older than this dashboard. Update the server to use them.
      </Callout>
    );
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

// ---- a stat's number: Animate UI's sliding number, each digit rolling to its new value ----
export function Num({ n }: { n: number | null | undefined }) {
  if (n === null || n === undefined) return <>—</>;
  return <SlidingNumber number={n} thousandSeparator="," aria-label={n.toLocaleString("en-US")} />;
}

// ---- form controls: Animate UI's Radix select, checkbox and switch ----
// Radix's select can't hold an empty value, so "" (none chosen) travels as NONE inside it.
const NONE = "\u0000none";
export type Opt = { value: string; label: ReactNode };
export function Select({ value, onChange, options, placeholder = "Choose one", mono, label, required, disabled, name, width, autoFocus }: { value: string; onChange: (v: string) => void; options: Opt[]; placeholder?: string; mono?: boolean; label?: string; required?: boolean; disabled?: boolean; name?: string; width?: number | string; autoFocus?: boolean }) {
  const hasNone = options.some((o) => o.value === "");
  return (
    <SL.Root value={value === "" ? (hasNone ? NONE : undefined) : value} onValueChange={(v) => onChange(v === NONE ? "" : v)} required={required} disabled={disabled} name={name}>
      <SL.Trigger className={`in sel-trig ${mono ? "mono" : ""}`} aria-label={label} style={width ? { width } : undefined} data-autofocus={autoFocus ? "" : undefined}>
        <SL.Value placeholder={placeholder} />
        <SL.Icon className="sel-chev">
          <Icon name="down" size={14} />
        </SL.Icon>
      </SL.Trigger>
      <SL.Portal>
        <SL.Content className="pop sel-pop" position="popper" sideOffset={6} align="start">
          <SL.Viewport className="sel-vp">
            {options.map((o) => (
              <SL.Item key={o.value || NONE} value={o.value === "" ? NONE : o.value} className={`pop-item ${mono ? "mono" : ""}`}>
                <SL.ItemText>{o.label}</SL.ItemText>
                <SL.ItemIndicator className="pop-check">
                  <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true"><path d="M2.5 6.2l2.3 2.3 4.7-5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>
                </SL.ItemIndicator>
              </SL.Item>
            ))}
          </SL.Viewport>
        </SL.Content>
      </SL.Portal>
    </SL.Root>
  );
}

/** A checkbox whose tick draws itself. With children it is a labelled row. */
export function Check({ checked, onChange, label, children, disabled }: { checked: boolean; onChange: (v: boolean) => void; label?: string; children?: ReactNode; disabled?: boolean }) {
  const box = (
    <CB.Root className="cbx" checked={checked} onCheckedChange={(v) => onChange(v === true)} aria-label={children ? undefined : label} disabled={disabled}>
      <CB.Indicator className="cbx-i">
        <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true"><path d="M2.5 6.2l2.3 2.3 4.7-5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" /></svg>
      </CB.Indicator>
    </CB.Root>
  );
  if (!children) return box;
  return (
    <label className="check">
      {box}
      {children}
    </label>
  );
}

/** An on/off switch, for a setting that takes effect as a whole (a bucket being public). */
export function Toggle({ checked, onChange, children, disabled }: { checked: boolean; onChange: (v: boolean) => void; children: ReactNode; disabled?: boolean }) {
  return (
    <label className="check toggle">
      <SW.Root className="sw" checked={checked} onCheckedChange={onChange} disabled={disabled}>
        <SW.Thumb className="sw-t" />
      </SW.Root>
      {children}
    </label>
  );
}

// ---- dropdown menu ----
export type MenuItem = { label: ReactNode; icon?: string; onSelect: () => void; danger?: boolean; disabled?: boolean; hint?: ReactNode } | "sep" | { group: string };
/** Animate UI's dropdown menu: the items open from the trigger, the highlight glides from item to item. */
export function Menu({ trigger, items, align = "end", label }: { trigger: React.ReactElement; items: MenuItem[]; align?: "start" | "end"; label?: string }) {
  return (
    <DM.Root modal={false}>
      <DM.Trigger asChild>{trigger}</DM.Trigger>
      <DM.Portal>
        <DM.Content className="pop menu-pop" align={align} sideOffset={6} aria-label={label}>
          {items.map((it, i) =>
            it === "sep" ? (
              <DM.Separator key={i} className="pop-sep" />
            ) : "group" in it ? (
              <DM.Label key={i} className="pop-label">
                {it.group}
              </DM.Label>
            ) : (
              <DM.Item key={i} className={`pop-item ${it.danger ? "danger" : ""}`} disabled={it.disabled} onSelect={it.onSelect}>
                {it.icon && <Icon name={it.icon} size={14} />}
                <span>{it.label}</span>
                {it.hint && <span className="pop-hint">{it.hint}</span>}
              </DM.Item>
            ),
          )}
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}

// ---- tooltip ----
/** A label that appears beside a control, Animate UI's tooltip (it springs out from the side it opens on). */
export function Tip({ label, side = "right", children }: { label: ReactNode; side?: "top" | "right" | "bottom" | "left"; children: React.ReactElement }) {
  return (
    <TT.Root>
      <TT.Trigger asChild data-radix-tip="">{children}</TT.Trigger>
      <TT.Portal>
        <TT.Content className="tip" side={side} sideOffset={8}>
          {label}
        </TT.Content>
      </TT.Portal>
    </TT.Root>
  );
}

/** One tooltip for the whole app. Anything with a `title` or `data-tip`, an icon-only control named by `aria-label`,
 *  and text cut off with an ellipsis shows its words on hover or keyboard focus. Native `title` popups are slow and
 *  unstyled, so the title moves to `data-tip` the first time the pointer reaches it. Radix `Tip` triggers keep theirs. */
function tipOf(start: EventTarget | null): { el: HTMLElement; text: string } | null {
  let el = start instanceof Element ? (start as HTMLElement) : null;
  for (let i = 0; el && i < 6; i++, el = el.parentElement) {
    if (el.closest("[data-no-tip]")) return null;
    if (el.hasAttribute("title")) {
      const v = el.getAttribute("title") || "";
      el.removeAttribute("title");
      if (v) el.setAttribute("data-tip", v);
    }
    const tip = el.getAttribute("data-tip");
    if (tip) return { el, text: tip };
    const interactive = el.matches("button,a,[role=button],[role=tab],[role=menuitem],summary");
    if (interactive) {
      if (el.hasAttribute("data-radix-tip")) return null;
      const label = el.getAttribute("aria-label");
      const visible = (el.innerText || "").trim();
      if (label && (!visible || visible.length <= 2)) return { el, text: label };
    }
    if (el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).textOverflow === "ellipsis") {
      const full = (el.innerText || "").trim();
      if (full) return { el, text: full };
    }
    if (interactive) return null;
  }
  return null;
}

function TipLayer() {
  const [tip, setTip] = useState<{ text: string; x: number; y: number; below: boolean } | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const cur = useRef<HTMLElement | null>(null);
  const box = useRef<HTMLDivElement | null>(null);
  const [left, setLeft] = useState<number | null>(null);
  // keep the tip inside the window: centre it on the control, then slide it in from either edge
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || !tip) return setLeft(null);
    const w = el.offsetWidth;
    setLeft(Math.min(Math.max(tip.x - w / 2, 8), window.innerWidth - w - 8));
  }, [tip]);
  useEffect(() => {
    const hide = () => {
      window.clearTimeout(timer.current);
      cur.current = null;
      setTip(null);
    };
    const show = (e: Event, delay: number) => {
      const hit = tipOf(e.target);
      if (!hit) return void (cur.current && !cur.current.contains(e.target as Node) && hide());
      if (hit.el === cur.current) return;
      hide();
      cur.current = hit.el;
      timer.current = window.setTimeout(() => {
        if (cur.current !== hit.el || !hit.el.isConnected) return;
        const r = hit.el.getBoundingClientRect();
        if (!r.width || !r.height) return;
        const below = r.top < 48;
        setTip({ text: hit.text, x: r.left + r.width / 2, y: below ? r.bottom + 8 : r.top - 8, below });
      }, delay);
    };
    const over = (e: PointerEvent) => e.pointerType !== "touch" && show(e, 350);
    const focus = (e: FocusEvent) => (e.target as HTMLElement)?.matches?.(":focus-visible") && show(e, 0);
    document.addEventListener("pointerover", over);
    document.addEventListener("focusin", focus);
    document.addEventListener("focusout", hide);
    document.addEventListener("pointerdown", hide, true);
    document.addEventListener("keydown", hide, true);
    window.addEventListener("scroll", hide, true);
    window.addEventListener("blur", hide);
    return () => {
      document.removeEventListener("pointerover", over);
      document.removeEventListener("focusin", focus);
      document.removeEventListener("focusout", hide);
      document.removeEventListener("pointerdown", hide, true);
      document.removeEventListener("keydown", hide, true);
      window.removeEventListener("scroll", hide, true);
      window.removeEventListener("blur", hide);
      window.clearTimeout(timer.current);
    };
  }, []);
  return (
    <AnimatePresence>
      {tip && (
        <motion.div
          key={tip.text + tip.x + tip.y}
          className="tip tip-float"
          ref={box}
          role="tooltip"
          style={{ left: left ?? 0, visibility: left === null ? "hidden" : undefined, ...(tip.below ? { top: tip.y } : { bottom: window.innerHeight - tip.y }) }}
          initial={{ opacity: 0, y: tip.below ? -3 : 3 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, transition: { duration: 0.08 } }}
          transition={{ duration: 0.14, ease: [0.22, 1, 0.36, 1] }}
        >
          {tip.text}
        </motion.div>
      )}
    </AnimatePresence>
  );
}

/** Where focus goes back to when a dialog opened from code (no Radix trigger) closes: what had it when it opened. */
export function useReturnFocus(open: boolean) {
  const back = useRef<HTMLElement | null>(null);
  const was = useRef(false);
  if (open && !was.current && typeof document !== "undefined") back.current = document.activeElement as HTMLElement | null;
  was.current = open;
  return (e: Event) => {
    if (back.current?.isConnected) {
      e.preventDefault();
      back.current.focus();
    }
  };
}

// ---- sheet ----
export function Sheet({ open, onClose, title, head, children, foot, wide }: { open: boolean; onClose: () => void; title: string; head?: ReactNode; children: ReactNode; foot?: ReactNode; wide?: boolean }) {
  // Animate UI's Dialog with data-side="right" slides in from the edge; Radix traps focus, closes on Esc and returns
  // focus. What it showed is kept while it slides out, since callers often clear the thing it was showing on close.
  const kept = useRef({ title, head, children, foot });
  const onCloseAutoFocus = useReturnFocus(open);
  if (open) kept.current = { title, head, children, foot };
  const k = kept.current;
  return (
    <D.Root open={open} onOpenChange={(o) => !o && onClose()}>
      <D.Portal>
        <D.Overlay className="scrim" />
        <D.Content
          data-side="right"
          className="sheet"
          onCloseAutoFocus={onCloseAutoFocus}
          aria-describedby={undefined}
          style={wide ? { width: "min(880px,100vw)" } : undefined}
          onOpenAutoFocus={(e) => {
            const el = e.currentTarget as HTMLElement;
            const first = el.querySelector<HTMLElement>("[data-autofocus], .sh-body input, .sh-body textarea, .sh-body select");
            // With no field to fill, focus the sheet itself: Radix would otherwise put focus (and its ring) on the
            // first tab or button in the header.
            e.preventDefault();
            (first ?? el).focus();
          }}
        >
          <div className="sh-head">
            <D.Title asChild>
              <h2>{k.title}</h2>
            </D.Title>
            {k.head}
            <span className="sp" />
            <D.Close asChild>
              <Btn kind="ghost" iconOnly icon="x" aria-label="Close (Esc)" />
            </D.Close>
          </div>
          <div className="sh-body">{k.children}</div>
          {k.foot && <div className="sh-foot">{k.foot}</div>}
        </D.Content>
      </D.Portal>
    </D.Root>
  );
}

// ---- confirm ----
type Ask = { title: string; body?: ReactNode; ok: string; danger?: boolean; resolve: (v: boolean) => void; type?: string };
const ConfirmCtx = createContext<(a: Omit<Ask, "resolve">) => Promise<boolean>>(async () => false);
export const useConfirm = () => useContext(ConfirmCtx);

function Modal({ ask, open, done }: { ask: Ask; open: boolean; done: (v: boolean) => void }) {
  const [typed, setTyped] = useState("");
  const inRef = useRef<HTMLInputElement>(null);
  useEffect(() => setTyped(""), [ask]);
  const onCloseAutoFocus = useReturnFocus(open);
  const can = !ask.type || typed === ask.type;
  return (
    <AD.Root open={open} onOpenChange={(o) => !o && done(false)}>
      <AD.Portal>
        <AD.Overlay className="modal-scrim" />
        <AD.Content
          className="modal"
          aria-describedby={undefined}
          onCloseAutoFocus={onCloseAutoFocus}
          onOpenAutoFocus={(e) => {
            if (ask.type) {
              e.preventDefault();
              inRef.current?.focus();
            }
          }}
        >
          <div className="m-body">
            <AD.Title asChild>
              <h2>{ask.title}</h2>
            </AD.Title>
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
            <AD.Cancel asChild>
              <Btn>Cancel</Btn>
            </AD.Cancel>
            <Btn kind={ask.danger ? "danger" : "primary"} disabled={!can} onClick={() => done(true)} autoFocus={!ask.type}>
              {ask.ok}
            </Btn>
          </div>
        </AD.Content>
      </AD.Portal>
    </AD.Root>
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
  // the last question stays mounted so the dialog can animate out after it is answered
  const lastAsk = useRef<Ask | null>(null);
  if (ask) lastAsk.current = ask;
  const last = lastAsk.current;
  return (
    <AnimateUIProvider tempo={0.9}>
    <TT.Provider delayDuration={300}>
    <ToastCtx.Provider value={api}>
      <ConfirmCtx.Provider value={confirm}>
        {children}
        {last && (
          <Modal
            ask={last}
            open={!!ask}
            done={(v) => {
              if (!ask) return;
              ask.resolve(v);
              setAsk(null);
            }}
          />
        )}
        <div className="toast-at" role="status" aria-live="polite">
        <AnimatePresence>
        {toast && (
          <motion.div
            className={`toast ${toast.bad ? "bad" : ""}`}
            key={toast.id}
            initial={{ opacity: 0, y: 12, scale: 0.97, filter: "blur(4px)" }}
            animate={{ opacity: 1, y: 0, scale: 1, filter: "blur(0px)" }}
            exit={{ opacity: 0, y: 8, scale: 0.98, filter: "blur(4px)" }}
            transition={{ type: "spring", stiffness: 380, damping: 32 }}
          >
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
          </motion.div>
        )}
        </AnimatePresence>
        </div>
        <TipLayer />
      </ConfirmCtx.Provider>
    </ToastCtx.Provider>
    </TT.Provider>
    </AnimateUIProvider>
  );
}
