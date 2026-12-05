import { jsonText } from "./exact-json";

export function ago(t: number | string | null | undefined): string {
  if (t === null || t === undefined || t === "") return "—";
  const ms = typeof t === "number" ? t : Date.parse(t);
  if (!Number.isFinite(ms)) return "—";
  const s = Math.round((Date.now() - ms) / 1000);
  const fut = s < 0;
  const a = Math.abs(s);
  const v = a < 60 ? `${a}s` : a < 3600 ? `${Math.floor(a / 60)}m` : a < 86400 ? `${Math.floor(a / 3600)}h` : `${Math.floor(a / 86400)}d`;
  return fut ? `in ${v}` : `${v} ago`;
}

export function when(t: number | string | null | undefined): string {
  if (t === null || t === undefined || t === "") return "—";
  const d = new Date(typeof t === "number" ? t : Date.parse(t));
  if (Number.isNaN(d.getTime())) return "—";
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

export function bytes(n: number | null | undefined): string {
  if (n === null || n === undefined) return "—";
  if (n < 1024) return `${n} B`;
  const u = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${u[i]}`;
}

export function num(n: number | null | undefined): string {
  if (n === null || n === undefined) return "—";
  return n.toLocaleString("en-US");
}

export function plural(n: number, one: string, many = one + "s") {
  return `${num(n)} ${n === 1 ? one : many}`;
}

/** A cell as text: null, objects as JSON. */
export function cell(v: any): string {
  if (v === null || v === undefined) return "NULL";
  if (typeof v === "object") return jsonText(v);
  return String(v);
}

const KW =
  /\b(select|from|where|and|or|not|in|is|null|insert|into|values|update|set|delete|create|table|alter|drop|add|column|primary|key|references|default|on|join|left|right|inner|outer|group|by|order|limit|offset|as|distinct|having|union|all|begin|commit|rollback|returning|with|case|when|then|else|end|true|false|if|exists|index|unique|grant|revoke|to|cascade|view|schema|constraint|check|foreign|asc|desc|like|ilike|between|count|sum|avg|min|max|now|text|int|integer|bigint|numeric|boolean|timestamptz|timestamp|jsonb|json|uuid|serial|varchar|policy|enable|row|level|security)\b/gi;

function esc(s: string) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** SQL as HTML with spans for keywords, strings, numbers and comments (escaped). */
export function highlight(sql: string): string {
  let out = "";
  const re = /(--[^\n]*)|('(?:[^']|'')*'?)|("(?:[^"]|"")*"?)|(\b\d+(?:\.\d+)?\b)|([A-Za-z_][A-Za-z0-9_]*)|([\s\S])/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(sql))) {
    if (m[1]) out += `<span class="cm">${esc(m[1])}</span>`;
    else if (m[2]) out += `<span class="st">${esc(m[2])}</span>`;
    else if (m[3]) out += esc(m[3]);
    else if (m[4]) out += `<span class="nb">${m[4]}</span>`;
    else if (m[5]) out += m[5].match(new RegExp(`^${KW.source}$`, "i")) ? `<span class="kw">${m[5]}</span>` : m[5];
    else out += esc(m[6]);
  }
  return out;
}

/** JSON as HTML: keys, strings, numbers and literals in the SQL colours (escaped). */
export function highlightJson(text: string): string {
  let out = "";
  const re = /("(?:[^"\\]|\\.)*")(\s*:)?|(-?\b\d+(?:\.\d+)?(?:[eE][+-]?\d+)?\b)|\b(true|false|null)\b|([\s\S])/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text))) {
    if (m[1]) out += m[2] ? `<span class="kw">${esc(m[1])}</span>${m[2]}` : `<span class="st">${esc(m[1])}</span>`;
    else if (m[3]) out += `<span class="nb">${m[3]}</span>`;
    else if (m[4]) out += `<span class="cm">${m[4]}</span>`;
    else out += esc(m[5]);
  }
  return out;
}

/** A literal for SQL. */
export function lit(v: any): string {
  if (v === null || v === undefined) return "null";
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (typeof v === "object") return `'${jsonText(v).replace(/'/g, "''")}'`;
  return `'${String(v).replace(/'/g, "''")}'`;
}

export function ident(s: string) {
  return /^[a-z_][a-z0-9_]*$/.test(s) ? s : `"${s.replace(/"/g, '""')}"`;
}
