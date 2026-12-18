-- Agent backend: a work queue your agents pick tasks from, and a note of what they did.
create table tasks (
  id bigint generated always as identity primary key,
  title text not null,
  details text not null default '',
  status text not null default 'open' check (status in ('open', 'in_progress', 'done')),
  assignee text,
  result text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);
create index tasks_status on tasks (status);

create table task_notes (
  id bigint generated always as identity primary key,
  task_id bigint not null references tasks (id) on delete cascade,
  author text not null,
  body text not null,
  created_at timestamptz not null default now()
);
create index task_notes_task on task_notes (task_id);

-- No policies: only your server and your agents read these. Add a policy to let signed-in people in.
alter table tasks enable row level security;
alter table task_notes enable row level security;

insert into tasks (title, details) values
  ('Summarize last week''s signups', 'Count them by day and note anything unusual.'),
  ('Draft a reply to the refund request', 'Keep it short and friendly.'),
  ('Check the pricing page for broken links', '');
