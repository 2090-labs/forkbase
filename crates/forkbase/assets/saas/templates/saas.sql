-- SaaS app: teams, who is in them, and the projects each team owns.
create table teams (
  id uuid primary key default gen_random_uuid(),
  name text not null,
  created_by text not null default auth.uid(),
  created_at timestamptz not null default now()
);

create table team_members (
  team_id uuid not null references teams (id) on delete cascade,
  user_id text not null,
  role text not null default 'member' check (role in ('owner', 'member')),
  joined_at timestamptz not null default now(),
  primary key (team_id, user_id)
);
create index team_members_user on team_members (user_id);

create table projects (
  id uuid primary key default gen_random_uuid(),
  team_id uuid not null references teams (id) on delete cascade,
  name text not null,
  status text not null default 'active' check (status in ('active', 'archived')),
  created_at timestamptz not null default now()
);
create index projects_team on projects (team_id);

alter table teams enable row level security;
alter table team_members enable row level security;
alter table projects enable row level security;

-- People see the teams they made or joined, and those teams' projects.
create policy "read own teams" on teams for select to authenticated
  using (created_by = auth.uid() or id in (select team_id from team_members where user_id = auth.uid()));
create policy "create teams" on teams for insert to authenticated
  with check (created_by = auth.uid());
create policy "read own memberships" on team_members for select to authenticated
  using (user_id = auth.uid());
create policy "team creators add members" on team_members for insert to authenticated
  with check (team_id in (select id from teams where created_by = auth.uid()));
create policy "members manage projects" on projects for all to authenticated
  using (team_id in (select team_id from team_members where user_id = auth.uid()))
  with check (team_id in (select team_id from team_members where user_id = auth.uid()));

grant select, insert on teams, team_members to authenticated;
grant select, insert, update, delete on projects to authenticated;
