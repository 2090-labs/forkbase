// Forkbase for the Vercel AI SDK (`ai` 7). See ai-sdk.mjs and docs/frameworks/ai-sdk.md.
import type { LanguageModel, ToolSet, streamText } from "ai";
import type { ForkbaseClient, Session, SessionOptions } from "./index.js";

/** A model for Forkbase's `provider/model` id, called through the model gateway with the session's run token. */
export function forkbaseModel(session: Session, id: string, opts?: { api?: "chat" | "responses" }): LanguageModel;

/** The session's tools as AI SDK tools, each run in the session's run. */
export function forkbaseTools(session: Session): ToolSet;

export interface ForkbaseOutcome {
  status: "merged" | "held" | "conflict" | "discarded" | string;
  reasons?: unknown[];
  [k: string]: unknown;
}

/** Runs `fn(session)` in a new run; proposes it when `fn` returns, discards it when `fn` throws. */
export function withForkbaseRun<T>(
  fb: ForkbaseClient,
  opts: SessionOptions,
  fn: (session: Session) => Promise<T> | T,
): Promise<{ result: T; outcome: ForkbaseOutcome; run: string; session: Session }>;

type StreamTextOptions = Parameters<typeof streamText>[0];

/**
 * `streamText` in a new run, answered as a UI message stream. `data-forkbase` parts carry `{ run, status: "open" }`
 * first and `{ run, status, reasons? }` once the run is proposed (or discarded after an error).
 */
export function forkbaseChatResponse(
  fb: ForkbaseClient,
  opts: SessionOptions,
  options: Omit<StreamTextOptions, "model"> & { model: string | StreamTextOptions["model"]; api?: "chat" | "responses" },
  init?: ResponseInit,
): Promise<Response>;
