create table if not exists orders (
  id int primary key,
  customer text not null,
  item text not null,
  amount numeric(10, 2) not null,
  status text not null default 'delivered'
);
insert into orders values
  (812, 'dana', 'standing desk', 449.00, 'delivered'),
  (813, 'dana', 'desk lamp', 39.00, 'delivered'),
  (901, 'omar', 'monitor arm', 89.00, 'shipped')
on conflict (id) do nothing;
