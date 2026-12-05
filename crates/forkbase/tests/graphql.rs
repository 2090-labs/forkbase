//! The GraphQL API (`/graphql/v1`) end to end, the same flow in both database modes: pg_graphql's names (inflected
//! by the schema's comment), introspection, collections with filters, order, cursors both ways, counts and page info,
//! relationships both ways, `node(nodeId:)`, variables, fragments, aliases and operation names; inserts, updates and
//! deletes with `atMost`; functions as queries and mutations; and each caller's role and row-level security, as REST
//! applies them.

use crate::common::*;
use fb_core::DbMode;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
}

impl T {
    /// POSTs a document as `who` (a person's token, the service key, or None for the anon key alone).
    async fn gql(&self, who: Option<&str>, query: &str, variables: Value) -> (u16, Value) {
        let mut r = self.http.post(format!("{}/graphql/v1", self.base)).header("apikey", &self.anon);
        if let Some(b) = who {
            r = r.bearer_auth(b);
        }
        let res = r.json(&json!({"query": query, "variables": variables})).send().await.unwrap();
        let status = res.status().as_u16();
        (status, res.json().await.unwrap())
    }

    /// The data of a document that must succeed.
    async fn data(&self, who: Option<&str>, query: &str, variables: Value) -> Value {
        let (s, b) = self.gql(who, query, variables).await;
        assert_eq!(s, 200, "{b}");
        assert!(b.get("errors").is_none(), "{query}: {b}");
        b["data"].clone()
    }

    /// The first error's message of a document that must fail.
    async fn error(&self, who: Option<&str>, query: &str, variables: Value) -> String {
        let (s, b) = self.gql(who, query, variables).await;
        assert_eq!(s, 200, "{b}");
        assert_eq!(b["data"], Value::Null, "{query}: {b}");
        b["errors"][0]["message"].as_str().unwrap_or_default().to_string()
    }

    async fn person(&self, email: &str) -> (String, String) {
        let r = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({"email": email, "password": "correct horse"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 201);
        let b: Value = r.json().await.unwrap();
        (b["access_token"].as_str().unwrap().to_string(), b["user"]["id"].as_str().unwrap().to_string())
    }
}

fn names(v: &Value) -> Vec<String> {
    v["edges"].as_array().unwrap().iter().map(|e| e["node"]["name"].as_str().unwrap_or_default().to_string()).collect()
}

fn titles(v: &Value) -> Vec<String> {
    v["edges"].as_array().unwrap().iter().map(|e| e["node"]["title"].as_str().unwrap_or_default().to_string()).collect()
}

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), anon: r.keys.anon.clone() };
    let service = r.keys.service_role.clone();
    let svc = Some(service.as_str());
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, bob_id) = t.person("bob@example.com").await;

    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create type public.mood as enum ('sad', 'happy');
         create table public.blog (id bigint primary key, name text not null, mood public.mood, data jsonb, created_at timestamptz default now());
         create table public.blog_post (id integer primary key, blog_id bigint not null references public.blog(id), owner text not null, title text, tags text[]);
         comment on schema public is '@graphql({\"inflect_names\": true})';
         comment on table public.blog is 'The blogs.';
         grant select on public.blog, public.blog_post to anon;
         grant select, insert, update, delete on public.blog, public.blog_post to authenticated;
         alter table public.blog_post enable row level security;
         create policy readable on public.blog_post for select to anon using (title not like 'secret%');
         create policy own on public.blog_post for all to authenticated using (owner = auth.uid()) with check (owner = auth.uid());
         create function public.add_one(n integer) returns integer language sql immutable as $$ select n + 1 $$;
         create function public.blogs_named(pattern text) returns setof public.blog language sql stable as $$ select * from public.blog where name like pattern $$;
         create function public.first_blog() returns public.blog language sql stable as $$ select * from public.blog order by id limit 1 $$;
         create function public.double_it(n integer) returns integer language sql volatile as $$ select n * 2 $$;
         revoke execute on function public.double_it(integer) from public;
         grant execute on function public.double_it(integer) to service_role;",
    )
    .await
    .unwrap();
    drop(c);

    // ---- a key is needed ----
    let res = t.http.post(format!("{}/graphql/v1", t.base)).json(&json!({"query": "{ __typename }"})).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 401);

    // ---- the schema, per role ----
    let d = t.data(None, "{ __schema { queryType { name } mutationType { name } } __type(name: \"Blog\") { description fields { name } } }", json!({})).await;
    assert_eq!(d["__schema"]["queryType"]["name"], "Query");
    assert_eq!(d["__schema"]["mutationType"], Value::Null, "anon may only select: {d}");
    assert_eq!(d["__type"]["description"], "The blogs.");
    let fields: Vec<&str> = d["__type"]["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert!(fields.contains(&"nodeId") && fields.contains(&"createdAt") && fields.contains(&"blogPostCollection"), "{fields:?}");
    let d = t.data(svc, "{ __schema { mutationType { fields { name } } } }", json!({})).await;
    let muts: Vec<&str> = d["__schema"]["mutationType"]["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    for m in ["insertIntoBlogCollection", "updateBlogPostCollection", "deleteFromBlogCollection", "doubleIt"] {
        assert!(muts.contains(&m), "{m}: {muts:?}");
    }
    // the introspection GraphiQL sends, with its fragments, works
    let d = t.data(None, INTROSPECTION, json!({})).await;
    assert!(d["__schema"]["types"].as_array().unwrap().len() > 20);

    // ---- inserts ----
    let d = t
        .data(
            svc,
            r#"mutation($rows: [BlogInsertInput!]!) {
                 insertIntoBlogCollection(objects: $rows) { affectedCount records { id name mood data __typename } }
               }"#,
            json!({"rows": [
                {"id": "1", "name": "alpha", "mood": "happy", "data": "{\"k\": 1}"},
                {"id": "2", "name": "beta"},
                {"id": "3", "name": "gamma", "mood": "sad"},
                {"id": "4", "name": "delta"}
            ]}),
        )
        .await;
    let ins = &d["insertIntoBlogCollection"];
    assert_eq!(ins["affectedCount"], 4);
    assert_eq!(ins["records"][0], json!({"id": "1", "name": "alpha", "mood": "happy", "data": "{\"k\": 1}", "__typename": "Blog"}));
    assert_eq!(ins["records"][1]["mood"], Value::Null);

    let posts = r#"mutation($rows: [BlogPostInsertInput!]!) { insertIntoBlogPostCollection(objects: $rows) { affectedCount } }"#;
    let d = t
        .data(
            Some(&ann),
            posts,
            json!({"rows": [
                {"id": 1, "blogId": "1", "owner": ann_id, "title": "first", "tags": ["a", "b"]},
                {"id": 2, "blogId": "1", "owner": ann_id, "title": "secret draft"},
                {"id": 3, "blogId": "2", "owner": ann_id, "title": "third"}
            ]}),
        )
        .await;
    assert_eq!(d["insertIntoBlogPostCollection"]["affectedCount"], 3);
    t.data(Some(&bob), posts, json!({"rows": [{"id": 10, "blogId": "1", "owner": bob_id, "title": "bob's"}]})).await;
    let e = t.error(Some(&ann), posts, json!({"rows": [{"id": 11, "blogId": "1", "owner": bob_id, "title": "forged"}]})).await;
    assert!(e.contains("row-level security"), "a row for someone else: {e}");
    let e = t.error(None, posts, json!({"rows": []})).await;
    assert!(e.contains("Unknown type") || e.contains("no mutations"), "anon has no mutations: {e}");

    // ---- each caller sees what their policies show ----
    let q = "{ blogPostCollection(orderBy: [{id: AscNullsLast}]) { edges { node { title } } } }";
    assert_eq!(titles(&t.data(Some(&ann), q, json!({})).await["blogPostCollection"]), ["first", "secret draft", "third"]);
    assert_eq!(titles(&t.data(Some(&bob), q, json!({})).await["blogPostCollection"]), ["bob's"]);
    assert_eq!(titles(&t.data(None, q, json!({})).await["blogPostCollection"]), ["first", "third", "bob's"], "anon: no secrets");
    assert_eq!(titles(&t.data(svc, q, json!({})).await["blogPostCollection"]).len(), 4, "the service key bypasses policies");

    // ---- filters, order, counts ----
    let q = r#"query($f: BlogFilter, $o: [BlogOrderBy!]) { blogCollection(filter: $f, orderBy: $o) { totalCount edges { node { name } } } }"#;
    let run = |f: Value, o: Value| {
        let t = &t;
        async move { t.data(None, q, json!({"f": f, "o": o})).await["blogCollection"].clone() }
    };
    let all = run(Value::Null, json!([{"name": "DescNullsLast"}])).await;
    assert_eq!((names(&all), all["totalCount"].clone()), (vec!["gamma".to_string(), "delta".into(), "beta".into(), "alpha".into()], json!(4)));
    assert_eq!(names(&run(json!({"id": {"gt": "2"}}), Value::Null).await), ["gamma", "delta"]);
    assert_eq!(names(&run(json!({"id": {"in": ["1", "4"]}}), Value::Null).await), ["alpha", "delta"]);
    assert_eq!(names(&run(json!({"name": {"ilike": "%ELT%"}}), Value::Null).await), ["delta"]);
    assert_eq!(names(&run(json!({"name": {"startsWith": "be"}}), Value::Null).await), ["beta"]);
    assert_eq!(names(&run(json!({"mood": {"is": "NULL"}}), Value::Null).await), ["beta", "delta"]);
    assert_eq!(names(&run(json!({"mood": {"eq": "sad"}}), Value::Null).await), ["gamma"]);
    assert_eq!(names(&run(json!({"or": [{"id": {"eq": "1"}}, {"name": {"eq": "delta"}}]}), Value::Null).await), ["alpha", "delta"]);
    assert_eq!(names(&run(json!({"not": {"id": {"lte": "2"}}, "name": {"neq": "gamma"}}), Value::Null).await), ["delta"]);
    assert_eq!(names(&run(json!({"and": [{"id": {"gte": "2"}}, {"id": {"lt": "4"}}]}), json!([{"mood": "AscNullsFirst"}])).await), ["beta", "gamma"]);
    let d = t.data(None, r#"{ blogPostCollection(filter: {tags: {contains: ["a"]}}) { edges { node { title tags } } } }"#, json!({})).await;
    assert_eq!(d["blogPostCollection"]["edges"][0]["node"], json!({"title": "first", "tags": ["a", "b"]}));

    // ---- paging both ways, by cursor ----
    let page = r#"query($first: Int, $last: Int, $after: Cursor, $before: Cursor) {
        blogCollection(first: $first, last: $last, after: $after, before: $before) {
          edges { cursor node { name } }
          pageInfo { hasNextPage hasPreviousPage startCursor endCursor }
        } }"#;
    let p1 = t.data(None, page, json!({"first": 2})).await["blogCollection"].clone();
    assert_eq!(names(&p1), ["alpha", "beta"]);
    assert_eq!((p1["pageInfo"]["hasNextPage"].as_bool(), p1["pageInfo"]["hasPreviousPage"].as_bool()), (Some(true), Some(false)));
    assert_eq!(p1["pageInfo"]["endCursor"], p1["edges"][1]["cursor"]);
    let p2 = t.data(None, page, json!({"first": 2, "after": p1["pageInfo"]["endCursor"]})).await["blogCollection"].clone();
    assert_eq!(names(&p2), ["gamma", "delta"]);
    assert_eq!((p2["pageInfo"]["hasNextPage"].as_bool(), p2["pageInfo"]["hasPreviousPage"].as_bool()), (Some(false), Some(true)));
    let back = t.data(None, page, json!({"last": 2, "before": p2["pageInfo"]["endCursor"]})).await["blogCollection"].clone();
    assert_eq!(names(&back), ["beta", "gamma"]);
    assert_eq!((back["pageInfo"]["hasNextPage"].as_bool(), back["pageInfo"]["hasPreviousPage"].as_bool()), (Some(true), Some(true)));
    let tail = t.data(None, page, json!({"last": 1})).await["blogCollection"].clone();
    assert_eq!(names(&tail), ["delta"]);
    let d = t.data(None, "{ blogCollection(first: 1, offset: 2) { edges { node { name } } } }", json!({})).await;
    assert_eq!(names(&d["blogCollection"]), ["gamma"]);
    let e = t.error(None, "{ blogCollection(after: \"bm90IGEgY3Vyc29y\") { totalCount edges { cursor } } }", json!({})).await;
    assert!(e.contains("cursor"), "{e}");

    // ---- relationships both ways, under the caller's policies ----
    let d = t
        .data(
            Some(&ann),
            r#"{ blogCollection(filter: {id: {eq: "1"}}) { edges { node {
                   name
                   posts: blogPostCollection(orderBy: [{id: DescNullsLast}]) { totalCount edges { node { title blog { name } } } }
               } } } }"#,
            json!({}),
        )
        .await;
    let blog = &d["blogCollection"]["edges"][0]["node"];
    assert_eq!(blog["posts"]["totalCount"], 2, "Ann's own posts only: {blog}");
    assert_eq!(titles(&blog["posts"]), ["secret draft", "first"]);
    assert_eq!(blog["posts"]["edges"][0]["node"]["blog"]["name"], "alpha");

    // ---- node(nodeId:), fragments, aliases, operation names, @skip ----
    let d = t.data(None, "{ blogCollection(first: 1) { edges { node { nodeId } } } }", json!({})).await;
    let id = d["blogCollection"]["edges"][0]["node"]["nodeId"].as_str().unwrap().to_string();
    let doc = r#"
        query Other { __typename }
        query One($id: ID!, $hide: Boolean!) {
          a: node(nodeId: $id) { nodeId __typename ...B }
          b: node(nodeId: $id) { ... on Blog { name @skip(if: $hide) id } }
        }
        fragment B on Blog { name createdAt }"#;
    let (s, b) = t
        .http
        .post(format!("{}/graphql/v1", t.base))
        .header("apikey", &t.anon)
        .json(&json!({"query": doc, "variables": {"id": id, "hide": true}, "operationName": "One"}))
        .send()
        .await
        .map(|r| (r.status().as_u16(), r))
        .unwrap();
    assert_eq!(s, 200);
    let b: Value = b.json().await.unwrap();
    assert_eq!(b["data"]["a"]["nodeId"], id.as_str(), "{b}");
    assert_eq!((b["data"]["a"]["__typename"].as_str(), b["data"]["a"]["name"].as_str()), (Some("Blog"), Some("alpha")));
    assert!(b["data"]["a"]["createdAt"].is_string());
    assert_eq!(b["data"]["b"], json!({"id": "1"}), "skipped");
    let d = t.data(svc, "{ node(nodeId: \"WyJwdWJsaWMiLCJibG9nIiw5OV0=\") { nodeId } }", json!({})).await;
    assert_eq!(d["node"], Value::Null, "no such row");

    // ---- updates and deletes, at most so many ----
    let up = r#"mutation($n: Int!) { updateBlogCollection(set: {mood: happy}, filter: {id: {gt: "1"}}, atMost: $n) { affectedCount records { name mood } } }"#;
    let e = t.error(Some(&ann), up, json!({"n": 2})).await;
    assert!(e.contains("atMost"), "{e}");
    let d = t.data(Some(&ann), "{ blogCollection(filter: {mood: {eq: happy}}) { totalCount } }", json!({})).await;
    assert_eq!(d["blogCollection"]["totalCount"], 1, "nothing was changed");
    let d = t.data(Some(&ann), up, json!({"n": 3})).await;
    assert_eq!(d["updateBlogCollection"]["affectedCount"], 3);
    let d = t.data(Some(&bob), r#"mutation { updateBlogPostCollection(set: {title: "x"}, filter: {id: {eq: 1}}) { affectedCount } }"#, json!({})).await;
    assert_eq!(d["updateBlogPostCollection"]["affectedCount"], 0, "Bob can't touch Ann's post");
    let d = t
        .data(
            Some(&ann),
            r#"mutation { gone: deleteFromBlogPostCollection(filter: {title: {eq: "third"}}) { affectedCount records { id } } __typename }"#,
            json!({}),
        )
        .await;
    assert_eq!(d, json!({"gone": {"affectedCount": 1, "records": [{"id": 3}]}, "__typename": "Mutation"}));

    // ---- a failing mutation keeps nothing of the ones before it ----
    let e = t
        .error(
            svc,
            r#"mutation { a: insertIntoBlogCollection(objects: [{id: "9", name: "nine"}]) { affectedCount } b: insertIntoBlogCollection(objects: [{id: "9", name: "again"}]) { affectedCount } }"#,
            json!({}),
        )
        .await;
    assert!(e.contains("duplicate") || e.contains("unique"), "{e}");
    let d = t.data(svc, r#"{ blogCollection(filter: {id: {eq: "9"}}) { totalCount } }"#, json!({})).await;
    assert_eq!(d["blogCollection"]["totalCount"], 0);

    // ---- functions ----
    let d = t.data(None, "{ addOne(n: 41) blogsNamed(pattern: \"%a\", first: 2) { totalCount edges { node { name } } } }", json!({})).await;
    assert_eq!(d["addOne"], 42);
    assert_eq!(d["blogsNamed"]["totalCount"], 4);
    assert_eq!(names(&d["blogsNamed"]), ["alpha", "beta"]);
    let d = t.data(None, "{ firstBlog { id name } }", json!({})).await;
    assert_eq!(d["firstBlog"], json!({"id": "1", "name": "alpha"}));
    let d = t.data(svc, "mutation { doubleIt(n: 21) }", json!({})).await;
    assert_eq!(d["doubleIt"], 42);
    let e = t.error(Some(&ann), "mutation { doubleIt(n: 21) }", json!({})).await;
    assert!(e.contains("doubleIt") || e.contains("no mutations"), "not granted to authenticated: {e}");

    // ---- mistakes come back as GraphQL errors ----
    assert!(t.error(None, "{ blogCollection { nope } }", json!({})).await.contains("Cannot query field \"nope\""));
    assert!(t.error(None, "{ blogCollection(", json!({})).await.contains("Syntax Error"));
    let (_, b) = t.gql(None, "{ nope }", json!({})).await;
    assert!(b["errors"][0]["locations"][0]["line"] == 1, "{b}");

    // ---- a table made a moment ago is found ----
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create table public.fresh (id integer primary key, label text); insert into public.fresh values (1, 'new'); grant select on public.fresh to anon;")
        .await
        .unwrap();
    drop(c);
    let d = t.data(None, "{ freshCollection { edges { node { label } } } }", json!({})).await;
    assert_eq!(d["freshCollection"]["edges"][0]["node"]["label"], "new");

    // ---- GET reads; it never writes ----
    let res = t
        .http
        .get(format!("{}/graphql/v1", t.base))
        .header("apikey", &t.anon)
        .query(&[("query", "query($n: Int!) { addOne(n: $n) }"), ("variables", "{\"n\": 1}")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.json::<Value>().await.unwrap(), json!({"data": {"addOne": 2}}));
    let res = t
        .http
        .get(format!("{}/graphql/v1", t.base))
        .header("apikey", &service)
        .query(&[("query", "mutation { deleteFromBlogCollection { affectedCount } }")])
        .send()
        .await
        .unwrap();
    let b: Value = res.json().await.unwrap();
    assert!(b["errors"][0]["message"].as_str().unwrap().contains("POST"), "{b}");
}

const INTROSPECTION: &str = r#"
query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
    directives { name description locations args { ...InputValue } }
  }
}
fragment FullType on __Type {
  kind name description
  fields(includeDeprecated: true) { name description args { ...InputValue } type { ...TypeRef } isDeprecated deprecationReason }
  inputFields { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue }
fragment TypeRef on __Type {
  kind name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } } } }
}"#;

#[tokio::test]
async fn graphql_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("graphql-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn graphql_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("graphql-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
