// Forkbase runs one attempt of a job with this: it imports the function's entry file, calls its default export (or
// its `handler`) with the job's payload and context, and writes how it ended to FORKBASE_RESULT_FILE.
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { context, Suspend } from "forkbase";

const out = (v) => writeFileSync(process.env.FORKBASE_RESULT_FILE, JSON.stringify(v));
try {
  const mod = await import(pathToFileURL(process.env.FORKBASE_ENTRY).href);
  const fn = typeof mod.default === "function" ? mod.default : typeof mod.handler === "function" ? mod.handler : null;
  const request = process.env.FORKBASE_REQUEST_FILE ? JSON.parse(readFileSync(process.env.FORKBASE_REQUEST_FILE, "utf8")) : null;
  const ctx = context(JSON.parse(readFileSync(process.env.FORKBASE_PAYLOAD_FILE, "utf8") || "null"), request);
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
