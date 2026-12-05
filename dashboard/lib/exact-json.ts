/**
 * JSON that keeps numbers a JS number can't hold exactly (an integer past 2^53, a decimal with more digits than a
 * double keeps). Inside a json, jsonb or array value such a number is read as a `Big`, which `jsonText` writes back
 * as the same number literal, so a value read, shown and sent back is never rounded.
 *
 * `Big.toJSON` answers a marker string (a NUL, `big:`, the literal, a NUL) and `jsonText` swaps the marker for the
 * bare literal. A database string can't hold a NUL (Postgres refuses it in text and in jsonb), so data never
 * collides with the marker.
 */
export class Big {
  readonly text: string;
  constructor(text: string) {
    this.text = text;
  }
  toJSON(): string {
    return `\u0000big:${this.text}\u0000`;
  }
  toString(): string {
    return this.text;
  }
}

const MARK = /^\u0000big:(-?[0-9][0-9.eE+-]*)\u0000$/;
const MARKED = /"\\u0000big:(-?[0-9][0-9.eE+-]*)\\u0000"/g;

/** JSON.stringify, with every `Big` written as its exact number literal. */
export function jsonText(v: any, indent?: number): string {
  const s = JSON.stringify(v, null, indent);
  return s === undefined ? s : s.replace(MARKED, "$1");
}

/** Whether a JSON number literal survives a JS number unchanged (1.50 and 1.5 count as the same value). */
export function exact(lit: string): boolean {
  const n = Number(lit);
  if (!Number.isFinite(n)) return false;
  if (/^-?\d+$/.test(lit)) return Number.isSafeInteger(n);
  const digits = lit.replace(/^-/, "").replace(/[eE].*$/, "").replace(".", "").replace(/^0+/, "").replace(/0+$/, "");
  return digits.length <= 15;
}

/**
 * JSON.parse where a number that isn't `exact` is kept: at depth `asString` (the rows' own values, in a list of rows:
 * depth 2) as its decimal string, as the column's type (bigint, numeric) is sent and read back by the REST API; at any
 * other depth (inside a json or array value) as a `Big`, so it stays a number when written back.
 */
export function parseExact(text: string, asString = -1): any {
  let out = "";
  let depth = 0;
  let i = 0;
  let inStr = false;
  let big = false;
  while (i < text.length) {
    const ch = text[i];
    if (inStr) {
      out += ch;
      if (ch === "\\") {
        out += text[i + 1] ?? "";
        i += 2;
        continue;
      }
      if (ch === '"') inStr = false;
      i++;
      continue;
    }
    if (ch === '"') inStr = true;
    else if (ch === "[" || ch === "{") depth++;
    else if (ch === "]" || ch === "}") depth--;
    else if (ch === "-" || (ch >= "0" && ch <= "9")) {
      let j = i + 1;
      while (j < text.length && /[0-9.eE+-]/.test(text[j])) j++;
      const lit = text.slice(i, j);
      if (exact(lit)) out += lit;
      else if (depth === asString) out += `"${lit}"`;
      else {
        out += `"\\u0000big:${lit}\\u0000"`;
        big = true;
      }
      i = j;
      continue;
    }
    out += ch;
    i++;
  }
  if (!big) return JSON.parse(out);
  return JSON.parse(out, (_k, v) => {
    if (typeof v !== "string") return v;
    const m = MARK.exec(v);
    return m ? new Big(m[1]) : v;
  });
}

/** A list of rows from the REST API: each row's own big values as strings, big numbers inside values as `Big`. */
export function parseRows(text: string): any {
  return parseExact(text, 2);
}
