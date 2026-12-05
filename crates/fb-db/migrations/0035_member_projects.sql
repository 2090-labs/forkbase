-- A team member's role in one project of the install (`/p/<name>`), over their role everywhere else: `viewer`,
-- `operator`, `admin`, or `none` (no access to that project).
create table forkbase.member_projects (
    member_id text not null,
    project text not null,
    role text not null,
    primary key (member_id, project)
);
