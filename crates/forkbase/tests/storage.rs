//! Storage (`/storage/v1`) end to end, the same flow in both database modes: buckets made by the service key; two
//! people uploading under row-level security policies (raw bodies and forms, upserts, replacements); downloads,
//! info, listings, moves, copies, deletes; signed URLs to read and to upload; a public bucket with its type and size
//! limits; and the backend holding exactly the bytes the rows point at.


use fb_core::DbMode;
use crate::common::*;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

struct Res {
    status: u16,
    headers: reqwest::header::HeaderMap,
    bytes: Vec<u8>,
}

impl Res {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&self.bytes).into()))
    }
    fn header(&self, k: &str) -> &str {
        self.headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

impl T {
    /// A call to `/storage/v1<path>` with `key` (None: no API key at all) and a person's token.
    async fn call(&self, m: M, path: &str, key: Option<&str>, who: Option<&str>, headers: &[(&str, &str)], body: Option<Vec<u8>>) -> Res {
        let mut r = self.http.request(m, format!("{}/storage/v1{path}", self.base));
        if let Some(k) = key {
            r = r.header("apikey", k);
        }
        if let Some(b) = who {
            r = r.bearer_auth(b);
        }
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        if let Some(b) = body {
            r = r.body(b);
        }
        let res = r.send().await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.bytes().await.unwrap().to_vec();
        Res { status, headers, bytes }
    }

    async fn json(&self, m: M, path: &str, key: &str, who: Option<&str>, body: Value) -> Res {
        self.call(m, path, Some(key), who, &[("content-type", "application/json")], Some(body.to_string().into_bytes())).await
    }

    async fn upload(&self, path: &str, who: Option<&str>, mime: &str, bytes: &[u8], extra: &[(&str, &str)]) -> Res {
        let mut h = vec![("content-type", mime)];
        h.extend_from_slice(extra);
        self.call(M::POST, &format!("/object/{path}"), Some(&self.anon), who, &h, Some(bytes.to_vec())).await
    }

    async fn download(&self, path: &str, who: Option<&str>) -> Res {
        self.call(M::GET, &format!("/object/{path}"), Some(&self.anon), who, &[], None).await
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

fn files_under(dir: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten().map(|e| if e.path().is_dir() { files_under(&e.path()) } else { 1 }).sum()
}

async fn flow(r: &forkbase::Running, data: &std::path::Path) {
    let t = T {
        base: format!("http://{}", r.addr),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
    };
    let (anon, service) = (t.anon.clone(), t.service.clone());
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, _bob_id) = t.person("bob@example.com").await;

    // ---- buckets: the service key makes them; nobody else may ----
    let res = t.json(M::POST, "/bucket", &anon, Some(&ann), json!({"id": "docs", "name": "docs"})).await;
    assert_eq!(res.status, 403, "{}", res.json());
    let res = t.json(M::POST, "/bucket", &service, None, json!({"id": "docs", "name": "docs", "public": false})).await;
    assert_eq!((res.status, res.json()), (200, json!({"name": "docs"})));
    let res = t
        .json(M::POST, "/bucket", &service, None, json!({"id": "avatars", "public": true, "file_size_limit": 100, "allowed_mime_types": ["image/*"]}))
        .await;
    assert_eq!(res.status, 200, "{}", res.json());
    let res = t.json(M::POST, "/bucket", &service, None, json!({"id": "docs"})).await;
    assert_eq!(res.status, 409, "a bucket's id is taken once");
    let res = t.call(M::GET, "/bucket/avatars", Some(&service), None, &[], None).await;
    let b = res.json();
    assert_eq!((b["public"].as_bool(), b["file_size_limit"].as_i64(), &b["allowed_mime_types"]), (Some(true), Some(100), &json!(["image/*"])));
    let names = |v: Value| v.as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(t.call(M::GET, "/bucket", Some(&service), None, &[], None).await.json()), ["avatars", "docs"]);
    assert_eq!(names(t.call(M::GET, "/bucket", Some(&anon), Some(&ann), &[], None).await.json()), Vec::<String>::new(), "no bucket policy: none shown");

    // ---- policies: each person their own folder in docs; avatars written by their owner ----
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create policy own_folder on storage.objects for all to authenticated
           using (bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid())
           with check (bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid());
         create policy own_avatar on storage.objects for all to authenticated
           using (bucket_id = 'avatars' and owner = auth.uid())
           with check (bucket_id = 'avatars' and owner = auth.uid());",
    )
    .await
    .unwrap();
    drop(c);

    // ---- uploads and downloads under those policies ----
    let mine = format!("docs/{ann_id}");
    let res = t.upload(&format!("{mine}/notes.txt"), Some(&ann), "text/plain", b"first", &[]).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(res.json()["Key"], format!("{mine}/notes.txt"));
    let res = t.upload(&format!("{mine}/notes.txt"), Some(&bob), "text/plain", b"bob's", &[]).await;
    assert_eq!(res.status, 403, "Bob can't write in Ann's folder: {}", res.json());
    let res = t.upload("docs/elsewhere.txt", None, "text/plain", b"anon", &[]).await;
    assert_eq!(res.status, 403, "the anon key has no policy: {}", res.json());
    let res = t.download(&format!("{mine}/notes.txt"), Some(&ann)).await;
    assert_eq!((res.status, res.bytes.as_slice(), res.header("content-type")), (200, &b"first"[..], "text/plain"));
    let etag = res.header("etag").to_string();
    assert!(etag.starts_with('"'), "{etag}");
    let res = t.call(M::GET, &format!("/object/{mine}/notes.txt"), Some(&anon), Some(&ann), &[("if-none-match", &etag)], None).await;
    assert_eq!(res.status, 304);
    assert_eq!(t.download(&format!("{mine}/notes.txt"), Some(&bob)).await.status, 404, "Bob can't read it");
    assert_eq!(t.download(&format!("{mine}/notes.txt"), None).await.status, 404);
    assert_eq!(t.call(M::GET, &format!("/object/{mine}/notes.txt"), None, None, &[], None).await.status, 401, "every call carries an API key");

    // a file already there: a conflict, unless upserted or replaced
    let res = t.upload(&format!("{mine}/notes.txt"), Some(&ann), "text/plain", b"again", &[]).await;
    assert_eq!(res.status, 409, "{}", res.json());
    let res = t.upload(&format!("{mine}/notes.txt"), Some(&ann), "text/plain", b"second", &[("x-upsert", "true")]).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(t.download(&format!("{mine}/notes.txt"), Some(&ann)).await.bytes, b"second");
    let res = t.call(M::PUT, &format!("/object/{mine}/notes.txt"), Some(&anon), Some(&ann), &[("content-type", "text/plain")], Some(b"third".to_vec())).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(t.download(&format!("{mine}/notes.txt"), Some(&ann)).await.bytes, b"third");
    let res = t.call(M::PUT, &format!("/object/{mine}/none.txt"), Some(&anon), Some(&ann), &[("content-type", "text/plain")], Some(b"x".to_vec())).await;
    assert_eq!(res.status, 404, "replacing needs a file there");

    // a form upload, as supabase-js sends a Blob
    let boundary = "XyZ123";
    let form = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"cacheControl\"\r\n\r\n3600\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"\"; filename=\"blob\"\r\nContent-Type: application/pdf\r\n\r\n%PDF-1\r\n\
         --{boundary}--\r\n"
    );
    let res = t
        .call(M::POST, &format!("/object/{mine}/sub/report.pdf"), Some(&anon), Some(&ann), &[("content-type", &format!("multipart/form-data; boundary={boundary}"))], Some(form.into_bytes()))
        .await;
    assert_eq!(res.status, 200, "{}", res.json());
    let res = t.download(&format!("{mine}/sub/report.pdf"), Some(&ann)).await;
    assert_eq!((res.bytes.as_slice(), res.header("content-type"), res.header("cache-control")), (&b"%PDF-1"[..], "application/pdf", "max-age=3600"));

    // names: any text but empty, . and .. parts; encoded in URLs
    // (a `..` part never arrives: URLs drop it before sending, so the name check is shown with other bad names)
    for bad in [format!("{mine}/a%5Cb.txt"), format!("{mine}//empty-part.txt")] {
        let res = t.upload(&bad, Some(&ann), "text/plain", b"x", &[]).await;
        assert_eq!(res.status, 400, "{bad}: {}", res.json());
    }
    let res = t.upload(&format!("{mine}/caf%C3%A9%20menu.txt"), Some(&ann), "text/plain", b"cafe", &[]).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(res.json()["Key"], format!("{mine}/café menu.txt"));

    // ---- info and listings ----
    let res = t.call(M::GET, &format!("/object/info/{mine}/notes.txt"), Some(&anon), Some(&ann), &[], None).await;
    let i = res.json();
    assert_eq!((i["metadata"]["size"].as_i64(), i["metadata"]["mimetype"].as_str(), i["owner"].as_str()), (Some(5), Some("text/plain"), Some(ann_id.as_str())));
    let listed = |v: Value| v.as_array().unwrap().iter().map(|x| (x["name"].as_str().unwrap().to_string(), x["id"].is_null())).collect::<Vec<_>>();
    let res = t.json(M::POST, "/object/list/docs", &anon, Some(&ann), json!({"prefix": ann_id, "limit": 100, "offset": 0})).await;
    assert_eq!(
        listed(res.json()),
        [("café menu.txt".to_string(), false), ("notes.txt".into(), false), ("sub".into(), true)],
        "files, and folders with no id"
    );
    let res = t.json(M::POST, "/object/list/docs", &anon, Some(&ann), json!({"prefix": format!("{ann_id}/sub")})).await;
    assert_eq!(listed(res.json()), [("report.pdf".to_string(), false)]);
    let res = t.json(M::POST, "/object/list/docs", &anon, Some(&ann), json!({"prefix": ann_id, "search": "no"})).await;
    assert_eq!(listed(res.json()), [("notes.txt".to_string(), false)]);
    let res = t.json(M::POST, "/object/list/docs", &anon, Some(&bob), json!({"prefix": ann_id})).await;
    assert_eq!(res.json(), json!([]), "Bob sees none of Ann's");
    let res = t.json(M::POST, "/object/list/docs", &service, None, json!({"prefix": ""})).await;
    assert_eq!(listed(res.json()), [(ann_id.clone(), true)]);

    // ---- signed URLs ----
    let res = t.json(M::POST, &format!("/object/sign/{mine}/caf%C3%A9%20menu.txt"), &anon, Some(&ann), json!({"expiresIn": 60})).await;
    assert_eq!(res.status, 200, "{}", res.json());
    let url = res.json()["signedURL"].as_str().unwrap().to_string();
    let got = t.call(M::GET, &url, None, None, &[], None).await;
    assert_eq!((got.status, got.bytes.as_slice()), (200, &b"cafe"[..]), "anyone with the URL, no key needed");
    let got = t.call(M::GET, &format!("{url}x"), None, None, &[], None).await;
    assert_eq!(got.status, 400, "a changed token fails");
    let other = url.replace("caf%C3%A9%20menu.txt", "notes.txt");
    assert_eq!(t.call(M::GET, &other, None, None, &[], None).await.status, 400, "the token is for one file");
    let res = t.json(M::POST, &format!("/object/sign/{mine}/notes.txt"), &anon, Some(&bob), json!({"expiresIn": 60})).await;
    assert_eq!(res.status, 404, "only someone who may read it signs it");
    let res = t.json(M::POST, "/object/sign/docs", &anon, Some(&ann), json!({"expiresIn": 60, "paths": [format!("{ann_id}/notes.txt"), format!("{ann_id}/nope.txt")]})).await;
    let s = res.json();
    assert!(s[0]["signedURL"].is_string() && s[0]["error"].is_null(), "{s}");
    assert!(s[1]["signedURL"].is_null() && s[1]["error"].is_string(), "{s}");

    // a signed upload URL: checked against the maker's policies when made, then used without a key
    let res = t.call(M::POST, &format!("/object/upload/sign/{mine}/dropped.txt"), Some(&anon), Some(&ann), &[], None).await;
    assert_eq!(res.status, 200, "{}", res.json());
    let up = res.json()["url"].as_str().unwrap().to_string();
    let res = t.call(M::PUT, &up, None, None, &[("content-type", "text/plain")], Some(b"dropped".to_vec())).await;
    assert_eq!(res.status, 200, "{}", res.json());
    let i = t.call(M::GET, &format!("/object/info/{mine}/dropped.txt"), Some(&anon), Some(&ann), &[], None).await.json();
    assert_eq!(i["owner"], ann_id.as_str(), "the file is the URL maker's");
    let res = t.call(M::PUT, &up, None, None, &[("content-type", "text/plain")], Some(b"again".to_vec())).await;
    assert_eq!(res.status, 409, "without x-upsert the URL makes the file once");
    // the upload runs as the URL's maker: a policy on the real file still applies
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create policy small_docs on storage.objects as restrictive for insert to authenticated with check (bucket_id <> 'docs' or size <= 64)").await.unwrap();
    drop(c);
    let res = t.call(M::POST, &format!("/object/upload/sign/{mine}/big.txt"), Some(&anon), Some(&ann), &[], None).await;
    assert_eq!(res.status, 200, "{}", res.json());
    let big = res.json()["url"].as_str().unwrap().to_string();
    let res = t.call(M::PUT, &big, None, None, &[("content-type", "text/plain")], Some(vec![b'x'; 100])).await;
    assert_eq!(res.status, 403, "Ann's own uploads may not be over 64 bytes, so neither may her URL's: {}", res.json());
    let res = t.call(M::POST, &format!("/object/upload/sign/{mine}/bobs.txt"), Some(&anon), Some(&bob), &[], None).await;
    assert_eq!(res.status, 200, "{}", res.json());
    let bobs = res.json()["url"].as_str().unwrap().to_string();
    let res = t.call(M::PUT, &bobs, None, None, &[("content-type", "text/plain")], Some(b"bob".to_vec())).await;
    assert_eq!(res.status, 403, "Bob's URL uploads as Bob, who may not write there: {}", res.json());

    // ---- move and copy ----
    let res = t.json(M::POST, "/object/move", &anon, Some(&ann), json!({"bucketId": "docs", "sourceKey": format!("{ann_id}/notes.txt"), "destinationKey": format!("{ann_id}/moved.txt")})).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(t.download(&format!("{mine}/notes.txt"), Some(&ann)).await.status, 404);
    assert_eq!(t.download(&format!("{mine}/moved.txt"), Some(&ann)).await.bytes, b"third");
    let res = t.json(M::POST, "/object/move", &anon, Some(&ann), json!({"bucketId": "docs", "sourceKey": format!("{ann_id}/moved.txt"), "destinationKey": "elsewhere/stolen.txt"})).await;
    assert_eq!(res.status, 403, "the new path must pass the policy too: {}", res.json());
    let res = t.json(M::POST, "/object/copy", &anon, Some(&ann), json!({"bucketId": "docs", "sourceKey": format!("{ann_id}/moved.txt"), "destinationKey": format!("{ann_id}/copy.txt")})).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(t.download(&format!("{mine}/copy.txt"), Some(&ann)).await.bytes, b"third");
    assert_eq!(t.download(&format!("{mine}/moved.txt"), Some(&ann)).await.bytes, b"third", "a copy leaves the file");

    // ---- a public bucket, with its limits ----
    let res = t.upload("avatars/ann.png", Some(&ann), "image/png", b"\x89PNG", &[]).await;
    assert_eq!(res.status, 200, "{}", res.json());
    let res = t.upload("avatars/ann.txt", Some(&ann), "text/plain", b"hi", &[]).await;
    assert_eq!(res.status, 415, "{}", res.json());
    let res = t.upload("avatars/big.png", Some(&ann), "image/png", &[0u8; 200], &[]).await;
    assert_eq!(res.status, 413, "{}", res.json());
    let res = t.call(M::GET, "/object/public/avatars/ann.png", None, None, &[], None).await;
    assert_eq!((res.status, res.bytes.as_slice()), (200, &b"\x89PNG"[..]), "a public bucket's files need no key");
    let res = t.call(M::GET, &format!("/object/public/{mine}/moved.txt"), None, None, &[], None).await;
    assert_eq!(res.status, 404, "a private bucket's do");
    let res = t.upload("avatars/bob.png", Some(&bob), "image/png", b"\x89PNG", &[]).await;
    assert_eq!(res.status, 200);
    let res = t.call(M::DELETE, "/object/avatars/bob.png", Some(&anon), Some(&ann), &[], None).await;
    assert_eq!(res.status, 404, "Ann can't delete Bob's avatar");

    // ---- deletes, and the backend keeps only the bytes rows point at ----
    let res = t
        .json(M::DELETE, "/object/docs", &anon, Some(&ann), json!({"prefixes": [format!("{ann_id}/moved.txt"), format!("{ann_id}/copy.txt"), format!("{ann_id}/nope.txt")]}))
        .await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(res.json().as_array().unwrap().len(), 2, "the two that were there");
    let c = r.app.db.conn().await.unwrap();
    let rows: i64 = c.query_one("select count(*) from storage.objects", &[]).await.unwrap().get(0);
    drop(c);
    assert_eq!(files_under(&data.join("storage").join("objects")), rows as usize, "replaced and deleted files leave no bytes behind");

    // ---- buckets: emptied, then deleted ----
    let res = t.call(M::DELETE, "/bucket/docs", Some(&service), None, &[], None).await;
    assert_eq!(res.status, 409, "a bucket with files stays");
    let res = t.json(M::PUT, "/bucket/docs", &service, None, json!({"public": true, "file_size_limit": "1MB"})).await;
    assert_eq!(res.status, 200, "{}", res.json());
    assert_eq!(t.call(M::GET, "/bucket/docs", Some(&service), None, &[], None).await.json()["file_size_limit"], 1024 * 1024);
    assert_eq!(t.call(M::POST, "/bucket/docs/empty", Some(&service), None, &[], None).await.status, 200);
    assert_eq!(t.call(M::DELETE, "/bucket/docs", Some(&service), None, &[], None).await.status, 200);
    assert_eq!(t.call(M::GET, "/bucket/docs", Some(&service), None, &[], None).await.status, 404);
}

/// A listing of a prefix with more than 10,000 files (seeded in SQL): its folders, order and pages are all there.
async fn many_files(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), anon: r.keys.anon.clone(), service: r.keys.service_role.clone() };
    let service = t.service.clone();
    let res = t.json(M::POST, "/bucket", &service, None, json!({"id": "many", "public": false})).await;
    assert_eq!(res.status, 200, "{}", res.json());
    const FILES: usize = 10_050;
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(&format!(
        "insert into storage.objects (id, bucket_id, name, owner, version, size, mime_type, etag, created_at, updated_at) \
         select 'obj_f' || cast(g as text), 'many', 'big/f' || lpad(cast(g as text), 5, '0') || '.txt', null, 'v_f' || cast(g as text), \
         1, 'text/plain', 'e', 1000 + g, 1000 + g from generate_series(1, {FILES}) g; \
         insert into storage.objects (id, bucket_id, name, owner, version, size, mime_type, etag, created_at, updated_at) \
         select 'obj_s' || cast(g as text), 'many', 'big/sub' || cast(g % 3 as text) || '/x' || cast(g as text) || '.txt', null, \
         'v_s' || cast(g as text), 1, 'text/plain', 'e', 1000 + g, 1000 + g from generate_series(1, 30) g"
    ))
    .await
    .unwrap();
    let list = |body: Value| {
        let t = &t;
        let service = service.clone();
        async move {
            let res = t.json(M::POST, "/object/list/many", &service, None, body).await;
            assert_eq!(res.status, 200, "{}", res.json());
            res.json().as_array().unwrap().iter().map(|x| (x["name"].as_str().unwrap().to_string(), x["id"].is_null())).collect::<Vec<_>>()
        }
    };
    let f = |n: usize| (format!("f{n:05}.txt"), false);
    let d = |n: usize| (format!("sub{n}"), true);
    // by name: the folders sort after every file, past the 10,000th row
    assert_eq!(list(json!({"prefix": "big", "limit": 5, "offset": FILES - 2})).await, [f(FILES - 1), f(FILES), d(0), d(1), d(2)]);
    assert_eq!(list(json!({"prefix": "big/", "limit": 4, "sortBy": {"column": "name", "order": "desc"}})).await, [d(2), d(1), d(0), f(FILES)]);
    // by date: folders (no dates) first ascending, last descending
    assert_eq!(list(json!({"prefix": "big", "limit": 4, "sortBy": {"column": "created_at"}})).await, [d(0), d(1), d(2), f(1)]);
    assert_eq!(
        list(json!({"prefix": "big", "limit": 2, "offset": FILES + 1, "sortBy": {"column": "updated_at", "order": "desc"}})).await,
        [d(1), d(0)]
    );
    // every page, together, is the whole listing once
    let mut all = vec![];
    for page in 0.. {
        let got = list(json!({"prefix": "big", "limit": 1000, "offset": page * 1000})).await;
        if got.is_empty() {
            break;
        }
        all.extend(got);
    }
    let want: Vec<_> = (1..=FILES).map(f).chain((0..3).map(d)).collect();
    assert_eq!(all.len(), want.len());
    assert!(all == want, "the pages differ from the listing");
    // a search within the prefix, and a folder's own listing
    assert_eq!(list(json!({"prefix": "big", "search": "f1004"})).await.len(), 10);
    assert_eq!(list(json!({"prefix": "big/sub1"})).await.len(), 10);
}

#[tokio::test]
async fn storage_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("storage-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r, &data).await;
    many_files(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn storage_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("storage-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r, &data).await;
    many_files(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
