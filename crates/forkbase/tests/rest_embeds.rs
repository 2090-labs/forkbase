//! Embedded tables in the REST API (`/rest/v1`) end to end, in both database modes, as PostgREST answers them: nested
//! to any depth, many-to-many through a junction table, two keys told apart by `!fk_name` and `!column`, `!inner`
//! joins, filters, order and paging inside an embed, ordering by a to-one embed's column, `embed=is.null`, spread
//! embeds, embeds in what a write returns, and embeds on the rows a function returns.

use crate::common::*;
use fb_core::DbMode;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    /// GET `/rest/v1/<path>` with the service key: (status, body).
    async fn get(&self, path: &str) -> (u16, Value) {
        let res = self
            .http
            .get(format!("{}/rest/v1/{path}", self.base))
            .header("apikey", &self.service)
            .bearer_auth(&self.service)
            .send()
            .await
            .unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn ok(&self, path: &str) -> Value {
        let (s, v) = self.get(path).await;
        assert_eq!(s, 200, "{path}: {v}");
        v
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let res = self
            .http
            .post(format!("{}/rest/v1/{path}", self.base))
            .header("apikey", &self.service)
            .bearer_auth(&self.service)
            .header("prefer", "return=representation")
            .json(&body)
            .send()
            .await
            .unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x[key].as_str().unwrap_or("").to_string()).collect()
}

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create table public.countries (id integer primary key, name text not null);
         create table public.orgs (id integer primary key, name text not null, country_id integer references public.countries(id));
         create table public.authors (id integer primary key, name text not null, org_id integer references public.orgs(id));
         create table public.books (id integer primary key, title text not null, year integer not null,
             author_id integer not null references public.authors(id), editor_id integer constraint books_editor_id_fkey references public.authors(id));
         create table public.tags (id integer primary key, name text not null);
         create table public.book_tags (book_id integer not null references public.books(id), tag_id integer not null references public.tags(id),
             primary key (book_id, tag_id));
         insert into public.countries values (1, 'NL'), (2, 'IN');
         insert into public.orgs values (1, 'Acme', 1), (2, 'Bolt', 2);
         insert into public.authors values (1, 'Ann', 1), (2, 'Bo', 2), (3, 'Cy', null);
         insert into public.books values (1, 'Alpha', 2001, 1, 2), (2, 'Beta', 2002, 1, null), (3, 'Gamma', 2003, 2, 1), (4, 'Delta', 2004, 3, null);
         insert into public.tags values (1, 'sci'), (2, 'fun'), (3, 'old');
         insert into public.book_tags values (1, 1), (1, 2), (2, 2), (3, 1);
         create function public.books_since(y integer) returns setof public.books language sql stable as $$ select * from public.books where year >= y $$;",
    )
    .await
    .unwrap();
    drop(c);

    // ---- nested, three levels down ----
    let v = t.ok("books?select=title,author:authors!author_id(name,orgs(name,countries(name)))&order=id").await;
    assert_eq!(v[0]["author"]["orgs"]["countries"]["name"], "NL", "{v}");
    assert_eq!(v[2]["author"]["orgs"]["name"], "Bolt", "{v}");
    assert_eq!(v[3]["author"]["orgs"], Value::Null, "Cy has no org: {v}");

    // ---- two keys join books and authors: refused without a hint, picked by key name or column ----
    let (s, e) = t.get("books?select=title,authors(name)").await;
    assert_eq!((s, e["code"].as_str()), (300, Some("PGRST201")), "{e}");
    let v = t.ok("books?select=title,editor:authors!books_editor_id_fkey(name)&order=id").await;
    assert_eq!(v[0]["editor"]["name"], "Bo", "{v}");
    assert_eq!(v[1]["editor"], Value::Null);
    let v = t.ok("books?select=title,editor:authors!editor_id(name)&id=eq.3").await;
    assert_eq!(v[0]["editor"]["name"], "Ann");

    // ---- one to many, the other way, with the embed's own filter, order and limit ----
    let v = t.ok("authors?select=name,books!author_id(title)&books.order=year.desc&books.limit=1&order=id").await;
    assert_eq!(v[0]["books"], json!([{ "title": "Beta" }]), "{v}");
    // Cy's one book (Delta, 2004) is past the range, so Cy keeps an empty list
    let v = t.ok("authors?select=name,books!author_id(title,year)&books.year=gte.2002&books.year=lte.2003&order=id").await;
    assert_eq!(names(&v[0]["books"], "title"), ["Beta"], "{v}");
    assert_eq!(v[2]["books"], json!([]), "an author without matching books keeps an empty list: {v}");
    let v = t.ok("authors?select=name,books!author_id(title)&books.or=(year.eq.2001,year.eq.2003)&order=id").await;
    assert_eq!(names(&v[0]["books"], "title"), ["Alpha"], "{v}");

    // ---- !inner: only parents with a match ----
    let v = t.ok("authors?select=name,books!author_id!inner(title)&books.title=eq.Gamma").await;
    assert_eq!(names(&v, "name"), ["Bo"], "{v}");
    let v = t.ok("books?select=title,author:authors!author_id!inner(name,orgs!inner(name))&author.orgs.name=eq.Acme&order=id").await;
    assert_eq!(names(&v, "title"), ["Alpha", "Beta"], "nested !inner: {v}");
    let res = t
        .http
        .get(format!("{}/rest/v1/authors?select=name,books!author_id!inner(title)&books.year=gt.2002", t.base))
        .header("apikey", &t.service)
        .header("prefer", "count=exact")
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["content-range"], "0-1/2", "the count counts the same rows");

    // ---- has one / has none ----
    let v = t.ok("books?select=title,editor:authors!editor_id(name)&editor=is.null&order=id").await;
    assert_eq!(names(&v, "title"), ["Beta", "Delta"], "{v}");
    let v = t.ok("books?select=title,editor:authors!editor_id(name)&editor=not.is.null&order=id").await;
    assert_eq!(names(&v, "title"), ["Alpha", "Gamma"], "{v}");

    // ---- many to many through book_tags ----
    let v = t.ok("books?select=title,tags(name)&tags.order=name&order=id").await;
    assert_eq!(names(&v[0]["tags"], "name"), ["fun", "sci"], "{v}");
    assert_eq!(v[3]["tags"], json!([]));
    let v = t.ok("tags?select=name,books(title)&books.order=id&order=id").await;
    assert_eq!(names(&v[1]["books"], "title"), ["Alpha", "Beta"], "{v}");
    let v = t.ok("books?select=title,tags!inner(name)&tags.name=eq.sci&order=id").await;
    assert_eq!(names(&v, "title"), ["Alpha", "Gamma"], "{v}");

    // ---- ordering by a to-one embed's column ----
    let v = t.ok("books?select=title,author:authors!author_id(name)&order=author(name).desc,id").await;
    assert_eq!(names(&v, "title"), ["Delta", "Gamma", "Alpha", "Beta"], "{v}");
    let (s, e) = t.get("books?select=title,tags(name)&order=tags(name)").await;
    assert_eq!(s, 400, "a to-many embed can't order its parent: {e}");

    // ---- spread: the author's columns in the book's object ----
    let v = t.ok("books?select=title,...authors!author_id(author:name,orgs(name))&id=eq.1").await;
    assert_eq!(v, json!([{ "title": "Alpha", "author": "Ann", "orgs": { "name": "Acme" } }]));

    // ---- an embed the select doesn't have is named, not ignored ----
    let (s, e) = t.get("books?select=title&author.name=eq.Ann").await;
    assert_eq!(s, 400, "{e}");

    // ---- embeds in what a write returns ----
    let (s, v) = t.post("books?select=title,author:authors!author_id(name,orgs(name))", json!({ "id": 5, "title": "Epsilon", "year": 2005, "author_id": 2 })).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v[0]["author"]["orgs"]["name"], "Bolt", "{v}");

    // ---- embeds on the rows a function returns ----
    let v = t.ok("rpc/books_since?y=2003&select=title,author:authors!author_id(name),tags(name)&order=id").await;
    assert_eq!(names(&v, "title"), ["Gamma", "Delta", "Epsilon"], "{v}");
    assert_eq!(v[0]["author"]["name"], "Bo");
    assert_eq!(names(&v[0]["tags"], "name"), ["sci"]);
}

#[tokio::test]
async fn rest_embeds_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("embeds-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn rest_embeds_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("embeds-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
