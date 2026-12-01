-- Storage (fb-storage): buckets of files, each file a row here and its bytes in the storage backend (a folder, or
-- S3). Every request reads and writes these rows as the caller (their role, their claims), so row-level security
-- policies on storage.objects and storage.buckets decide who may upload, read, move and delete, as in Supabase:
--   create policy "own folder" on storage.objects for all to authenticated
--     using (bucket_id = 'avatars' and (storage.foldername(name))[1] = auth.uid())
--     with check (bucket_id = 'avatars' and (storage.foldername(name))[1] = auth.uid());
-- With no policy, only the service key reaches them. Times are Unix milliseconds; ids are made in Rust.
create schema if not exists storage;

create table storage.buckets (
    id text primary key,
    name text not null unique,
    owner text,
    public boolean not null default false,
    -- bytes; null: the server's limit
    file_size_limit bigint,
    -- a JSON array of types (image/png, image/*); null: any
    allowed_mime_types text,
    created_at bigint not null,
    updated_at bigint not null
);

create table storage.objects (
    id text primary key,
    bucket_id text not null references storage.buckets (id),
    -- the path within the bucket: folders/and/a/file.png
    name text not null,
    owner text,
    -- where its bytes are in the backend (objects/<ab>/<version>): a new version on every upload, so a reader
    -- never sees half of one; a move between buckets keeps it
    version text not null,
    size bigint not null,
    mime_type text not null,
    etag text not null,
    cache_control text,
    -- the uploader's own metadata, JSON
    user_metadata text,
    created_at bigint not null,
    updated_at bigint not null,
    unique (bucket_id, name)
);
create index objects_version on storage.objects (version);

alter table storage.buckets enable row level security;
alter table storage.objects enable row level security;

-- For policies: the folders of a path, its file name, and its extension.
create or replace function storage.foldername(name text) returns text[] language sql immutable as $$
    select (string_to_array(name, '/'))[1:array_length(string_to_array(name, '/'), 1) - 1]
$$;
create or replace function storage.filename(name text) returns text language sql immutable as $$
    select (string_to_array(name, '/'))[array_length(string_to_array(name, '/'), 1)]
$$;
create or replace function storage.extension(name text) returns text language sql immutable as $$
    select case when storage.filename(name) like '%.%'
        then lower((string_to_array(storage.filename(name), '.'))[array_length(string_to_array(storage.filename(name), '.'), 1)])
        else '' end
$$;
