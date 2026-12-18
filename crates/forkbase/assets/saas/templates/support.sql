-- Support desk: customers, their tickets and the messages on each.
create table customers (
  id bigint generated always as identity primary key,
  name text not null,
  email text not null unique,
  created_at timestamptz not null default now()
);

create table tickets (
  id bigint generated always as identity primary key,
  customer_id bigint not null references customers (id) on delete cascade,
  subject text not null,
  status text not null default 'open' check (status in ('open', 'waiting', 'closed')),
  priority text not null default 'normal' check (priority in ('low', 'normal', 'high')),
  assignee text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);
create index tickets_customer on tickets (customer_id);
create index tickets_status on tickets (status);

create table ticket_messages (
  id bigint generated always as identity primary key,
  ticket_id bigint not null references tickets (id) on delete cascade,
  author text not null check (author in ('customer', 'agent', 'person')),
  body text not null,
  created_at timestamptz not null default now()
);
create index ticket_messages_ticket on ticket_messages (ticket_id);

-- No policies: only your server and your agents read these. Add a policy to let signed-in people in.
alter table customers enable row level security;
alter table tickets enable row level security;
alter table ticket_messages enable row level security;

insert into customers (name, email) values
  ('Maya Okafor', 'maya@example.com'),
  ('Leo Brandt', 'leo@example.com');
insert into tickets (customer_id, subject, priority)
  select id, 'Charged twice this month', 'high' from customers where email = 'maya@example.com';
insert into tickets (customer_id, subject)
  select id, 'How do I export my data?' from customers where email = 'leo@example.com';
insert into ticket_messages (ticket_id, author, body)
  select id, 'customer', 'I see two charges on my card for the same invoice.' from tickets where subject = 'Charged twice this month';
insert into ticket_messages (ticket_id, author, body)
  select id, 'customer', 'Is there a CSV export?' from tickets where subject = 'How do I export my data?';
