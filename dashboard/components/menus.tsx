"use client";

import { Logo } from "./logos";
import { Branded } from "./logos";
import { MenuLink, MenuSec, useProject } from "./shell";
import { usePathname } from "next/navigation";
import { onCloud } from "@/lib/api";
import { useQuery } from "@/lib/hooks";

export function AuthMenu() {
  const [q] = useQuery();
  const path = usePathname();
  const tab = path.startsWith("/auth/settings") ? q.get("tab") || "methods" : null;
  return (
    <>
      <MenuSec label="Manage">
        <MenuLink href="/auth/users/">Users</MenuLink>
        <MenuLink href="/auth/policies/">Policies</MenuLink>
      </MenuSec>
      <MenuSec label="Configuration">
        <MenuLink href="/auth/settings/" on={tab === "methods"}>Sign-in methods</MenuLink>
        <MenuLink href="/auth/settings/?tab=urls" on={tab === "urls"}>URLs</MenuLink>
        <MenuLink href="/auth/settings/?tab=providers" on={tab === "providers"}><span className="branded"><Logo brand="google" size={14} /><Logo brand="github" size={14} /><span>Third-party</span></span></MenuLink>
        <MenuLink href="/auth/settings/?tab=phone" on={tab === "phone"}>Phone</MenuLink>
        <MenuLink href="/auth/sso/">Single sign-on</MenuLink>
        <MenuLink href="/auth/settings/?tab=email" on={tab === "email"}>Email</MenuLink>
        <MenuLink href="/auth/settings/?tab=templates" on={tab === "templates"}>Email templates</MenuLink>
        <MenuLink href="/auth/settings/?tab=security" on={tab === "security"}>Security</MenuLink>
        <MenuLink href="/auth/settings/?tab=hooks" on={tab === "hooks"}>Hooks</MenuLink>
        <MenuLink href="/settings/?tab=signing" on={false}>Signing keys</MenuLink>
      </MenuSec>
      <MenuSec label="Activity">
        <MenuLink href="/logs/?src=auth" on={false}>Auth events</MenuLink>
      </MenuSec>
    </>
  );
}

export function AgentsMenu() {
  const { project } = useProject();
  return (
    <>
      <MenuSec label="Review">
        <MenuLink href="/agents/approvals/" n={project.counts.held}>Approvals</MenuLink>
        <MenuLink href="/agents/runs/">Runs</MenuLink>
        <MenuLink href="/agents/worlds/">Worlds and undo</MenuLink>
        <MenuLink href="/agents/memory/">Memory</MenuLink>
        <MenuLink href="/agents/actions/">Actions</MenuLink>
        <MenuLink href="/agents/evals/">Evals</MenuLink>
        <MenuLink href="/agents/chat/">Chat</MenuLink>
      </MenuSec>
      <MenuSec label="Manage">
        <MenuLink href="/agents/agents/">Agents</MenuLink>
        <MenuLink href="/agents/declared/">Declared agents</MenuLink>
        <MenuLink href="/agents/policies/">Policies</MenuLink>
        <MenuLink href="/agents/guardrails/">Guardrails</MenuLink>
        <MenuLink href="/agents/models/">Models</MenuLink>
        <MenuLink href="/agents/tools/">Tools</MenuLink>
        <MenuLink href="/agents/webhooks/">Webhooks</MenuLink>
        <MenuLink href="/agents/connections/">Connected apps</MenuLink>
        <MenuLink href="/agents/accounts/">Accounts</MenuLink>
        <MenuLink href="/settings/connections/" on={false}>Connections</MenuLink>
      </MenuSec>
      <MenuSec label="Activity">
        <MenuLink href="/logs/?src=agents" on={false}>Agent events</MenuLink>
      </MenuSec>
    </>
  );
}

export function LogsMenu() {
  const [q] = useQuery();
  const src = q.get("src") || "api";
  const { project } = useProject();
  return (
    <MenuSec label="Sources">
      <MenuLink href="/logs/" on={src === "api"}>API requests</MenuLink>
      <MenuLink href="/logs/?src=auth" on={src === "auth"}>Auth events</MenuLink>
      {project.agents && <MenuLink href="/logs/?src=agents" on={src === "agents"}>Agent events</MenuLink>}
    </MenuSec>
  );
}

export function SettingsMenu() {
  const [q] = useQuery();
  const path = usePathname();
  const cloud = onCloud();
  const tab = path === "/settings/" || path === "/settings" ? q.get("tab") || "general" : null;
  return (
    <>
      <MenuSec label="Project">
        <MenuLink href="/settings/" on={tab === "general"}>General</MenuLink>
        <MenuLink href="/settings/?tab=keys" on={tab === "keys"}>API keys</MenuLink>
        <MenuLink href="/settings/?tab=signing" on={tab === "signing"}>Signing keys</MenuLink>
        {!cloud && <MenuLink href="/settings/server/">Server</MenuLink>}
        <MenuLink href="/settings/branches/">Branches</MenuLink>
        <MenuLink href="/settings/log-drains/">Log drains</MenuLink>
        <MenuLink href="/database/connection/">Connection</MenuLink>
        <MenuLink href="/settings/connections/">Connections</MenuLink>
        <MenuLink href="/settings/slack/"><Branded name="Slack" brand="slack" size={14} /></MenuLink>
      </MenuSec>
      {cloud ? (
        <MenuSec label="Forkbase Cloud">
          <a href="/_cloud/projects"><span className="tx">Projects</span></a>
          <a href="/_cloud/team"><span className="tx">Team</span></a>
          <MenuLink href="/settings/audit/">Audit log</MenuLink>
        </MenuSec>
      ) : (
        <MenuSec label="Install">
          <MenuLink href="/settings/projects/">Projects</MenuLink>
          <MenuLink href="/settings/team/">Team</MenuLink>
          <MenuLink href="/settings/audit/">Audit log</MenuLink>
          <MenuLink href="/settings/upgrades/">Upgrades</MenuLink>
        </MenuSec>
      )}
    </>
  );
}

export const DB_TABS = [
  ["diagram", "Visualiser"],
  ["indexes", "Indexes"],
  ["views", "Views"],
  ["functions", "Functions"],
  ["triggers", "Triggers"],
  ["enums", "Enums"],
  ["roles", "Roles"],
] as const;

export function DatabaseMenu() {
  const [q] = useQuery();
  const path = usePathname();
  const onDb = path === "/database/" || path === "/database";
  const tab = onDb ? q.get("tab") || "diagram" : null;
  const schema = q.get("schema");
  return (
    <>
      <MenuSec label="Schema">
        {DB_TABS.map(([id, label]) => (
          <MenuLink key={id} href={`/database/?tab=${id}${schema ? `&schema=${schema}` : ""}`} on={tab === id}>{label}</MenuLink>
        ))}
      </MenuSec>
      <MenuSec label="Operations">
        <MenuLink href="/database/vectors/">Vectors</MenuLink>
        <MenuLink href="/database/vault/">Vault</MenuLink>
        <MenuLink href="/database/backups/">Backups</MenuLink>
        <MenuLink href="/database/connection/">Connection</MenuLink>
        <MenuLink href="/realtime/" on={false}>Realtime</MenuLink>
      </MenuSec>
    </>
  );
}

export function JobsMenu() {
  const { project } = useProject();
  return (
    <>
      <MenuSec label="Activity">
        <MenuLink href="/jobs/">Jobs</MenuLink>
      </MenuSec>
      <MenuSec label="Manage">
        <MenuLink href="/jobs/functions/" n={project.counts.functions}>Functions</MenuLink>
        <MenuLink href="/jobs/schedules/">Schedules</MenuLink>
        <MenuLink href="/jobs/triggers/">Triggers</MenuLink>
      </MenuSec>
    </>
  );
}
