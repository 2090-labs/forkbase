-- Vault (Supabase's `vault` schema): secrets kept encrypted in the database, read in SQL by the roles allowed to.
--
-- No extension does the crypto (none may be used), so it is done here in plain SQL, the same on Postgres 16 and on
-- the Chronos engine: SHA-256 in counter mode as the cipher and HMAC-SHA256 over the id, nonce and ciphertext as the
-- seal (encrypt-then-MAC). The key is made by Forkbase at start (32 random bytes from the system, in Rust) and kept
-- in vault.keys as the HMAC pads of its two subkeys; only the database's own user reads that table, through the
-- definer functions and the view below. Forkbase grants `service_role` the use of all this at start (the roles are
-- made after the migrations). See docs/vault.md for what this protects against and what it does not.
create schema if not exists vault;

create table vault.keys (
    id uuid primary key,
    -- HMAC-SHA256 pads (64 bytes each) of the encryption and the authentication subkeys
    enc_ipad bytea not null,
    enc_opad bytea not null,
    mac_ipad bytea not null,
    mac_opad bytea not null,
    created_at timestamptz not null default now()
);

create table vault.secrets (
    id uuid primary key,
    name text,
    description text not null default '',
    -- base64 of the ciphertext and its 32-byte seal
    secret text not null,
    key_id uuid,
    nonce bytea,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create unique index secrets_name_idx on vault.secrets (name) where name is not null;

-- The crypto. These hold no secret (the key is passed in), so anyone may run them.
create or replace function vault._hmac(ipad bytea, opad bytea, msg bytea) returns bytea language sql immutable as $$
    select sha256(opad || sha256(ipad || msg))
$$;
-- n bytes of key stream: HMAC(key, nonce || 4-byte block number), block after block
create or replace function vault._stream(ipad bytea, opad bytea, nonce bytea, n integer) returns bytea language sql immutable as $$
    select coalesce(string_agg(vault._hmac(ipad, opad, nonce || decode(lpad(to_hex(i), 8, '0'), 'hex')), ''::bytea order by i), ''::bytea)
    from generate_series(0, (n + 31) / 32 - 1) as i
$$;
create or replace function vault._xor(a bytea, b bytea) returns bytea language sql immutable as $$
    select coalesce(decode(string_agg(lpad(to_hex(get_byte(a, i) # get_byte(b, i)), 2, '0'), '' order by i), 'hex'), ''::bytea)
    from generate_series(0, length(a) - 1) as i
$$;
create or replace function vault._seal(enc_ipad bytea, enc_opad bytea, mac_ipad bytea, mac_opad bytea, id uuid, nonce bytea, plain text)
returns text language sql immutable as $$
    select translate(encode(ct || vault._hmac(mac_ipad, mac_opad, convert_to(id::text, 'UTF8') || nonce || ct), 'base64'), chr(10), '')
    from (select vault._xor(convert_to(plain, 'UTF8'), vault._stream(enc_ipad, enc_opad, nonce, octet_length(convert_to(plain, 'UTF8')))) as ct) as s
$$;
-- the plaintext, or null when the seal does not match (another key, a changed row)
create or replace function vault._open(enc_ipad bytea, enc_opad bytea, mac_ipad bytea, mac_opad bytea, id uuid, nonce bytea, sealed text)
returns text language sql immutable as $$
    select case when length(b) >= 32
        and vault._hmac(mac_ipad, mac_opad, convert_to(id::text, 'UTF8') || nonce || substr(b, 1, length(b) - 32)) = substr(b, length(b) - 31)
        then convert_from(vault._xor(substr(b, 1, length(b) - 32), vault._stream(enc_ipad, enc_opad, nonce, length(b) - 32)), 'UTF8') end
    from (select decode(sealed, 'base64') as b) as s
$$;
-- a new secret's id, shaped as a version 4 UUID (an id, not a secret: uniqueness is what matters)
create or replace function vault._new_id() returns uuid language sql volatile as $$
    select (substr(h, 1, 12) || '4' || substr(h, 14, 3) || '8' || substr(h, 18, 15))::uuid
    from (select md5(random()::text || clock_timestamp()::text || random()::text) as h) as s
$$;

-- Supabase's signature: the new secret's id.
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
    select * into k from vault.keys where new_key_id is null or id = new_key_id order by created_at, id limit 1;
    if k.id is null then
        raise exception 'vault.create_secret: no vault key %', coalesce(new_key_id::text, '(Forkbase makes one when it starts)');
    end if;
    insert into vault.secrets (id, name, description, secret, key_id, nonce, created_at, updated_at)
    values (sid, new_name, coalesce(new_description, ''), vault._seal(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, sid, n, new_secret), k.id, n, now(), now());
    return sid;
end
$$;

-- Supabase's signature: what is null is left as it was. A new value is sealed with a new nonce.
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
    if new_key_id is not null then
        select * into k from vault.keys where id = new_key_id;
        if k.id is null then
            raise exception 'vault.update_secret: no vault key %', new_key_id;
        end if;
    end if;
    n := decode(md5(s.id::text || clock_timestamp()::text || random()::text), 'hex');
    update vault.secrets set name = coalesce(new_name, name), description = coalesce(new_description, description),
        secret = vault._seal(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, s.id, n, plain), key_id = k.id, nonce = n, updated_at = now()
    where id = secret_id;
end
$$;

-- The plaintext, for the roles granted this view: it reads the key with its owner's rights.
create or replace view vault.decrypted_secrets as
select s.id, s.name, s.description, s.secret,
    vault._open(k.enc_ipad, k.enc_opad, k.mac_ipad, k.mac_opad, s.id, s.nonce, s.secret) as decrypted_secret,
    s.key_id, s.nonce, s.created_at, s.updated_at
from vault.secrets as s left join vault.keys as k on k.id = s.key_id;

revoke all on vault.keys from public;
revoke all on vault.secrets from public;
revoke all on vault.decrypted_secrets from public;
revoke execute on function vault.create_secret(text, text, text, uuid) from public;
revoke execute on function vault.update_secret(uuid, text, text, text, uuid) from public;
