"use client";

// "Connect with an AI agent": one prompt to paste into a coding agent (Claude Code, Codex, Cursor). It points at this
// server's setup skill (/skill/setup.md), which asks the developer one question at a time and wires their app to this
// project. The prompt names only this server's address: keys never travel through the agent's chat.
import Link from "next/link";
import { useEffect, useState } from "react";
import { Btn, Icon, useToast } from "@/components/ui";
import { apiBase } from "@/lib/api";

const AGENTS = ["Claude Code", "Codex", "Cursor"];

export function ConnectAgent() {
  const toast = useToast();
  // The server the dashboard talks to: this page's origin, or the one picked under "Another server".
  const [origin, setOrigin] = useState("");
  useEffect(() => setOrigin(apiBase()), []);
  const prompt = `Read ${origin}/skill/setup.md and connect this project to my Forkbase at ${origin}.`;
  return (
    <section className="panel connect" aria-labelledby="connect-h">
      <div className="gap2">
        <Icon name="bot" />
        <h2 id="connect-h">Connect with an AI agent</h2>
        <span className="sp" />
        <span className="connect-agents">{AGENTS.join(" · ")}</span>
      </div>
      <p>
        Paste this into your coding agent, in your app&apos;s folder. It asks a few questions, one at a time, then wires
        the app to this project: clients, tables with row-level security, sign-in, and agents with a merge policy.
      </p>
      <div className="connect-prompt">
        <code>{origin ? prompt : "…"}</code>
        <Btn
          kind="primary"
          small
          icon="copy"
          disabled={!origin}
          onClick={() => {
            void navigator.clipboard?.writeText(prompt);
            toast.ok("Copied the prompt");
          }}
        >
          Copy prompt
        </Btn>
      </div>
      <p className="connect-note">
        Keys stay out of the chat: the agent asks you to put them in your env file from{" "}
        <Link href="/settings/">Settings</Link>.
      </p>
    </section>
  );
}
