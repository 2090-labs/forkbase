"use client";

// The prompts at the top of the header's Connect sheet: one line to paste into a coding agent (Claude Code, Codex,
// Cursor). "Connect project" points at this server's setup skill (/skill/setup.md), which wires the developer's app to
// this project. "Connect agent" adds this server's MCP endpoint and points at the agent skill (/skill/SKILL.md).
// Both name only this server's address: keys never travel through the agent's chat.
import { ReactNode, useEffect, useState } from "react";
import { Btn, useToast } from "@/components/ui";
import { apiBase } from "@/lib/api";

const AGENTS = ["Claude Code", "Codex", "Cursor"];

/** The server the dashboard talks to: this page's origin, or the one picked under "Another server". */
export function useOrigin() {
  const [origin, setOrigin] = useState("");
  useEffect(() => setOrigin(apiBase()), []);
  return origin;
}

export function projectPrompt(origin: string) {
  return `Read ${origin}/skill/setup.md and connect this project to my Forkbase at ${origin}.`;
}

export function agentPrompt(origin: string) {
  return `Add the Forkbase MCP server at ${origin}/mcp, sign in when the browser opens and connect as an agent, then read ${origin}/skill/SKILL.md and follow it for every change you make to this project's data.`;
}

export function AgentPrompt({ id, prompt, children, note }: { id: string; prompt: string | null; children: ReactNode; note?: ReactNode }) {
  const toast = useToast();
  return (
    <section className="connect" aria-labelledby={id}>
      <div className="connect-h">
        <h3 id={id}>With an AI coding agent</h3>
        <span className="sp" />
        <span className="connect-agents">{AGENTS.join(" · ")}</span>
      </div>
      <p className="muted">{children}</p>
      <div className="connect-prompt">
        <code>{prompt ?? "…"}</code>
        <Btn
          kind="primary"
          small
          icon="copy"
          disabled={!prompt}
          onClick={() => {
            if (!prompt) return;
            void navigator.clipboard?.writeText(prompt);
            toast.ok("Copied the prompt");
          }}
        >
          Copy prompt
        </Btn>
      </div>
      {note && <p className="connect-note muted">{note}</p>}
    </section>
  );
}

/** A value that is not secret (a URL), shown whole with a copy button. */
export function CopyRow({ value, label }: { value: string; label: string }) {
  const toast = useToast();
  return (
    <div className="secret">
      <code>{value}</code>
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
