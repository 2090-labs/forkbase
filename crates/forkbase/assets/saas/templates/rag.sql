-- Knowledge base: documents split into chunks, each with an embedding to search by meaning.
create table documents (
  id bigint generated always as identity primary key,
  title text not null,
  source text,
  created_at timestamptz not null default now()
);

-- 1536 numbers fit OpenAI's text-embedding-3-small. Change the size before adding rows if your model differs.
create table document_chunks (
  id bigint generated always as identity primary key,
  document_id bigint not null references documents (id) on delete cascade,
  position integer not null default 0,
  content text not null,
  embedding vector(1536)
);
create index document_chunks_document on document_chunks (document_id);
create index document_chunks_embedding on document_chunks using hnsw (embedding vector_cosine_ops);

-- No policies: only your server and your agents read these. Add a policy to let signed-in people in.
alter table documents enable row level security;
alter table document_chunks enable row level security;

-- The chunks closest in meaning to a question's embedding.
create function match_chunks(query vector(1536), k integer default 5)
  returns table (id bigint, document_id bigint, content text, similarity double precision)
  language sql stable as $$
    select id, document_id, content, 1 - (embedding <=> query)
    from document_chunks where embedding is not null
    order by embedding <=> query limit k
  $$;
