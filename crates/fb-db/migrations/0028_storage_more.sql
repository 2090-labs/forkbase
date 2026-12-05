-- Storage, more (fb-storage): resumable uploads (TUS), S3 multipart uploads and S3 access keys. These tables are
-- Forkbase's own: no request role is granted them, and only the server reads and writes them. An upload's bytes
-- wait in the storage backend as parts (uploads/<id>/...) until the upload completes and becomes a file in
-- storage.objects (whose policies then decide, as for any upload). Times are Unix milliseconds; ids are made in Rust.

-- A resumable upload (TUS 1.0 at /storage/v1/upload/resumable): who started it, where it goes, how much has come.
create table storage.resumable_uploads (
    id text primary key,
    bucket_id text not null,
    name text not null,
    -- the person who started it (their token's sub), '' for an API key; every later request must be theirs
    owner text not null,
    -- anon, authenticated or service_role: the role it was started with
    role text not null,
    -- SHA-256 of the signed upload URL token it was started with, if any (its later requests carry that token)
    signed text,
    upsert boolean not null,
    -- bytes in all; null while the client defers it (Upload-Defer-Length)
    length bigint,
    -- bytes received so far, kept as parts
    received bigint not null,
    mime_type text not null,
    cache_control text,
    user_metadata text,
    created_at bigint not null,
    expires_at bigint not null
);
create index resumable_uploads_expiry on storage.resumable_uploads (expires_at);

-- An S3 multipart upload (CreateMultipartUpload ... CompleteMultipartUpload at /storage/v1/s3).
create table storage.multipart_uploads (
    id text primary key,
    bucket_id text not null,
    name text not null,
    owner text not null,
    role text not null,
    mime_type text not null,
    cache_control text,
    user_metadata text,
    created_at bigint not null,
    expires_at bigint not null
);
create index multipart_uploads_expiry on storage.multipart_uploads (expires_at);

-- The parts of a resumable or multipart upload, in order (a resumable upload's PATCHes are numbered as they come);
-- each part's bytes are at uploads/<upload_id>/<version>.
create table storage.multipart_parts (
    upload_id text not null,
    part_number integer not null,
    version text not null,
    size bigint not null,
    etag text not null,
    created_at bigint not null,
    primary key (upload_id, part_number)
);

-- S3 access keys: requests signed with one act with the service role. The secret is sealed with a key made from
-- the instance's secret (it is needed in full to check AWS signatures, so it can't be hashed).
create table storage.s3_credentials (
    id text primary key,
    access_key text not null unique,
    secret text not null,
    description text not null,
    created_at bigint not null,
    created_by text
);
