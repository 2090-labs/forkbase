create table if not exists tickets (
  id int primary key,
  customer text not null,
  subject text not null,
  status text not null default 'open',
  updated_at date not null
);
insert into tickets values
  (4101, 'dana', 'Desk arrived scratched', 'open', date '2026-10-02'),
  (4102, 'omar', 'Invoice address wrong', 'open', date '2026-11-28'),
  (4103, 'kim', 'Where is my monitor arm?', 'waiting', date '2026-10-11'),
  (4104, 'lee', 'Cancel my order', 'open', date '2026-12-05')
on conflict (id) do nothing;
