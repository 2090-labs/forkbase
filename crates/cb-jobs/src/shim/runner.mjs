// Chronobase runs one attempt of a job with this: it imports the function's entry file, calls its default export (or
// its `handler`) with the job's payload and context, and writes how it ended to CHRONOBASE_RESULT_FILE.
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { context, Suspend } from "chronobase";

const out = (v) => writeFileSync(process.env.CHRONOBASE_RESULT_FILE, JSON.stringify(v));
try {
  const mod = await import(pathToFileURL(process.env.CHRONOBASE_ENTRY).href);
  const fn = typeof mod.default === "function" ? mod.default : typeof mod.handler === "function" ? mod.handler : null;
  const ctx = context(JSON.parse(readFileSync(process.env.CHRONOBASE_PAYLOAD_FILE, "utf8") || "null"));
  const result = fn ? await fn(ctx.payload, ctx) : null;
  out({ ok: true, result: result === undefined ? null : result });
} catch (e) {
  if (e instanceof Suspend) {
    out({ sleep_until: e.until });
  } else {
    console.error(e);
    out({ ok: false, error: String((e && e.message) || e) });
    process.exit(1);
  }
}
process.exit(0);
