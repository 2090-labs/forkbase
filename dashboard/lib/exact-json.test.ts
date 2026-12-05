// node --test: big numbers inside json and array cells survive a read, a display and a write back.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Big, jsonText, parseExact, parseRows } from "./exact-json.ts";

const BIG = "9007199254740993"; // 2^53 + 1: a JS number rounds it to ...992

test("a row's own big value is its decimal string, as before", () => {
  const rows = parseRows(`[{"id":${BIG},"n":12}]`);
  assert.equal(rows[0].id, BIG);
  assert.equal(rows[0].n, 12);
});

test("big numbers inside json and array cells are kept exactly", () => {
  const text = `[{"id":1,"doc":{"a":${BIG},"b":[1,${BIG}],"c":1.5,"d":"x"},"arr":[${BIG},2],"dec":[0.1234567890123456789]}]`;
  const rows = parseRows(text);
  assert.ok(rows[0].doc.a instanceof Big);
  assert.equal(rows[0].doc.c, 1.5);
  assert.equal(jsonText(rows[0].doc), `{"a":${BIG},"b":[1,${BIG}],"c":1.5,"d":"x"}`);
  assert.equal(jsonText(rows[0].arr), `[${BIG},2]`);
  assert.equal(jsonText(rows[0].dec), `[0.1234567890123456789]`);
  // the whole list, written back, is the text read
  assert.equal(jsonText(rows), text);
});

test("an edited value is parsed exactly and sent as a number, not a string", () => {
  const v = parseExact(`{"a": ${BIG}, "neg": -${BIG}, "s": "${BIG}"}`);
  assert.equal(jsonText({ doc: v }), `{"doc":{"a":${BIG},"neg":-${BIG},"s":"${BIG}"}}`);
  assert.equal(jsonText(parseExact(BIG)), BIG);
  assert.equal(jsonText(parseExact(`[${BIG}]`), 2), `[\n  ${BIG}\n]`);
});

test("strings that look like the marker or hold numbers are left alone", () => {
  const v = parseRows(`[{"t":"big:123","u":"a\\"b ${BIG}"}]`);
  assert.equal(v[0].t, "big:123");
  assert.equal(jsonText(v), `[{"t":"big:123","u":"a\\"b ${BIG}"}]`);
});

test("safe numbers stay plain numbers", () => {
  const v = parseRows(`[{"doc":{"a":9007199254740991,"b":-3,"c":1e3}}]`);
  assert.equal(v[0].doc.a, 9007199254740991);
  assert.equal(v[0].doc.c, 1000);
});
