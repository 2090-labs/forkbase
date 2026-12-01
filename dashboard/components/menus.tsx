"use client";

import { MenuLink, MenuSec, useProject } from "./shell";
import { useQuery } from "@/lib/hooks";

export function AuthMenu() {
  return (
    <>
      <MenuSec label="Manage">
        <MenuLink href="/auth/users/">Users</MenuLink>
      </MenuSec>
      <MenuSec label="Activity">
        <MenuLink href="/logs/?src=auth" on={false}>Auth events</MenuLink>
      </MenuSec>
      <MenuSec label="Configuration">
        <MenuLink href="/settings/?tab=signing" on={false}>Signing keys</MenuLink>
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
      </MenuSec>
      <MenuSec label="Manage">
        <MenuLink href="/agents/agents/">Agents</MenuLink>
        <MenuLink href="/agents/policies/">Policies</MenuLink>
        <MenuLink href="/agents/webhooks/">Webhooks</MenuLink>
        <MenuLink href="/agents/connections/">Connected apps</MenuLink>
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
  const tab = q.get("tab") || "general";
  return (
    <MenuSec label="Project">
      <MenuLink href="/settings/" on={tab === "general"}>General</MenuLink>
      <MenuLink href="/settings/?tab=keys" on={tab === "keys"}>API keys</MenuLink>
      <MenuLink href="/settings/?tab=signing" on={tab === "signing"}>Signing keys</MenuLink>
    </MenuSec>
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
