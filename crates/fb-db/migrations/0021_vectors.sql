-- Vector collections: each is a table vectors.<name> (id, content, metadata, embedding), made when the collection is.
-- storage: vector (pgvector's type, built into the Chronos engine) or array (real[], in postgres mode without
-- pgvector: searched exactly, without an index). metric: cosine, l2 or inner_product. model: connection/model that
-- embeds content sent without an embedding, or null.

create schema if not exists vectors;

create table forkbase.vector_collections (
    name text primary key,
    dimension integer not null,
    metric text not null,
    model text,
    storage text not null,
    created_at bigint not null,
    created_by text
);
