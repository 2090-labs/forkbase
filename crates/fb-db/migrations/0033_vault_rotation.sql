-- Vault key rotation. A key is `active` (new values are sealed with it; one at a time), `retiring` (a rotation is
-- moving its secrets to the active key; they still decrypt with it meanwhile) or `retired` (no secret uses it and its
-- pads are gone). Forkbase does the moving in Rust, a batch at a time, with vault._reseal below: per row, and a row
-- already on the active key is left alone, so a rotation stopped halfway (a crash, a restart) just carries on.
alter table vault.keys add column status text not null default 'active';
alter table vault.keys add column retired_at timestamptz;

-- Two servers starting together on a new database could each make a key (docs/vault.md). The oldest one stays
-- active, as vault.create_secret already used it; any other is retired by the next start's rotation worker.
update vault.keys set status = 'retiring' where id <> (select id from vault.keys order by created_at, id limit 1);

-- one active key at most: two rotations at once can't both win
create unique index keys_one_active on vault.keys (status) where status = 'active';
create index secrets_key_idx on vault.secrets (key_id);

-- New secrets go to the active key, and a key named outright must be the active one. The key row is locked, so a
-- rotation waits for a create in flight (and the create sees the rotation once it is done), and no secret can land
-- on a key after the check that it has none.
create or replace function vault.create_secret(new_secret text, new_name text default null, new_description text default '', new_key_id uuid default null)
returns uuid language plpgsql volatile security definer set search_path = '' as $$
declare
    k record;
    sid uuid := vault._new_id();
    n bytea := decode(md5(sid::text || clock_timestamp()::text || random()::text), 'hex');
begin
    if new_secret is null then
        raise exception 'vault.create_secret: the secret is null';
    end if;
    select * into k from vault.keys where status = 'active' and (new_key_id is null or id = new_key_id) for update;
    if k.id is null then
        raise exception 'vault.create_secret: no active vault key %', coalesce(new_key_id::text, '(Forkbase makes one when it starts)');
    end if;
    insert into vault.secrets (id, name, description, secret, key_id, nonce, created_at, updated_at)
    values (sid, new_name, coalesce(new_description, ''), vault._seal(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, sid, n, new_secret), k.id, n, now(), now());
    return sid;
end
$$;

-- A new value, or a move to another key, is sealed with the active key (a secret moves forward when it is written).
create or replace function vault.update_secret(secret_id uuid, new_secret text default null, new_name text default null, new_description text default null, new_key_id uuid default null)
returns void language plpgsql volatile security definer set search_path = '' as $$
declare
    s record;
    k record;
    plain text;
    n bytea;
begin
    select * into s from vault.secrets where id = secret_id for update;
    if s.id is null then
        raise exception 'vault.update_secret: no secret %', secret_id;
    end if;
    if new_secret is null and (new_key_id is null or new_key_id = s.key_id) then
        update vault.secrets set name = coalesce(new_name, name), description = coalesce(new_description, description), updated_at = now()
        where id = secret_id;
        return;
    end if;
    select * into k from vault.keys where id = s.key_id;
    plain := coalesce(new_secret, vault._open(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, s.id, s.nonce, s.secret));
    if plain is null then
        raise exception 'vault.update_secret: secret % can''t be decrypted to move it to another key', secret_id;
    end if;
    select * into k from vault.keys where status = 'active' and (new_key_id is null or id = new_key_id) for update;
    if k.id is null then
        raise exception 'vault.update_secret: no active vault key %', coalesce(new_key_id::text, '');
    end if;
    n := decode(md5(s.id::text || clock_timestamp()::text || random()::text), 'hex');
    update vault.secrets set name = coalesce(new_name, name), description = coalesce(new_description, description),
        secret = vault._seal(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, s.id, n, plain), key_id = k.id, nonce = n, updated_at = now()
    where id = secret_id;
end
$$;

-- Rotation's step for one secret: sealed again with the active key `to_key`, under a new nonce. False when there is
-- nothing to do (gone, or on that key already); an error, naming no value, when its key can't open it. The value,
-- name and updated_at stay as they were.
create or replace function vault._reseal(secret_id uuid, to_key uuid)
returns boolean language plpgsql volatile security definer set search_path = '' as $$
declare
    s record;
    k record;
    nk record;
    plain text;
    n bytea;
begin
    select * into s from vault.secrets where id = secret_id for update;
    if s.id is null or s.key_id = to_key then
        return false;
    end if;
    select * into nk from vault.keys where id = to_key and status = 'active' for update;
    if nk.id is null then
        raise exception 'vault._reseal: key % is not the active key', to_key;
    end if;
    select * into k from vault.keys where id = s.key_id;
    plain := vault._open(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, s.id, s.nonce, s.secret);
    if plain is null then
        raise exception 'vault._reseal: secret % can''t be decrypted with its key', secret_id;
    end if;
    n := decode(md5(s.id::text || clock_timestamp()::text || random()::text), 'hex');
    update vault.secrets set secret = vault._seal(nk.enc_ipad, nk.enc_opad, nk.mac_ipad, nk.mac_opad, s.id, n, plain), key_id = nk.id, nonce = n
    where id = secret_id;
    return true;
end
$$;
revoke execute on function vault._reseal(uuid, uuid) from public;
