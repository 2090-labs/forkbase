//! Exercise the actual embedded application, including cold starts and cross-project keys.
use forkbase::saas::{
    archive, mail, router,
    runtime::{Native, Runtime},
    service::{Cloud, SystemClock},
    store::Store,
};
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_projects_use_separate_engines_and_survive_restore() {
    if fb_engine::find_bin(None).is_err() {
        assert!(std::env::var_os("FORKBASE_E2E_REQUIRED").is_none(), "Chronos required");
        return;
    }
    let root = std::env::temp_dir().join(fb_core::id("forkbase-saas-"));
    std::fs::create_dir_all(root.join("data")).unwrap();
    let mut cfg = crate::common::config(&root, 41650, "", "");
    cfg.local_development = true;
    assert!(Native::new(&cfg).is_err());
    cfg.base_domain = "localhost".into();
    cfg.listen = "0.0.0.0:8080".into();
    assert!(Native::new(&cfg).is_err());
    cfg.listen = "127.0.0.1:8080".into();
    cfg.plans
        .get_mut("free")
        .unwrap()
        .env
        .insert("FORKBASE_BIN".into(), env!("CARGO_BIN_EXE_forkbase").into());
    let runtime = Arc::new(Native::new(&cfg).unwrap());
    let store = Store::open(&cfg.state_db).unwrap();
    let owner = store.create_account("one@example.test", "test", 1, true).unwrap().unwrap();
    let org = store.new_org(owner, "First").unwrap().unwrap();
    let other = store.new_org(owner, "Second").unwrap().unwrap();
    let cloud = Cloud::new(
        cfg.clone(),
        store,
        runtime.clone(),
        Arc::from(archive::from_config(&cfg.archive)),
        Arc::new(mail::Log),
        Arc::new(SystemClock),
    );
    cloud.reconcile().await.unwrap();
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listen.local_addr().unwrap());
    let server = tokio::spawn(router::serve(listen, cloud.clone()));
    let a = cloud
        .create("One", "one@example.test", "password123", Some((owner, org)))
        .await
        .unwrap();
    let b = cloud
        .create("Two", "two@example.test", "password456", Some((owner, other)))
        .await
        .unwrap();
    let ra = &a.project.reference;
    let rb = &b.project.reference;
    let key = a.keys["service_role"].as_str().unwrap();
    assert_ne!(a.keys["service_role"], b.keys["service_role"]);
    let client = reqwest::Client::new();
    let request = |r: &str, path: &str| {
        client
            .get(format!("{url}{path}"))
            .header("host", format!("{r}.localhost"))
            .header("apikey", key)
            .bearer_auth(key)
    };
    assert!(runtime.routes(ra).is_some());
    assert!(request(ra, "/platform/v1/me").send().await.unwrap().status().is_success());
    assert!(
        request(rb, "/platform/v1/me")
            .send()
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    use serde_json::{Value, json};
    let post = |path: &str, body: Value| {
        client
            .post(format!("{url}{path}"))
            .header("host", format!("{ra}.localhost"))
            .bearer_auth(key)
            .header("apikey", key)
            .json(&body)
    };
    let info = |path: &str| {
        let req = request(ra, path);
        async move {
            req.send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(info("/platform/v1/branches").await["enabled"], true);
    assert_eq!(info("/platform/v1/projects").await["enabled"], false);
    let rt = info("/jobs/v1/runtimes").await;
    assert_eq!(rt["worker"], true);
    if std::env::var_os("FORKBASE_E2E_REQUIRED").is_some() {
        assert!(rt["node"].is_object(), "Node required for job execution");
    }
    if rt["node"].is_object() {
        let deploy = post(
            "/jobs/v1/functions",
            json!({"name":"double","source":"export default p => p.n * 2","entry":"index.mjs"}),
        );
        deploy.send().await.unwrap().error_for_status().unwrap();
        let job = post("/jobs/v1/functions/double/invoke?wait=20", json!({"payload":{"n":21}}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(job["status"], "succeeded", "{job}");
        assert_eq!(job["result"], 42, "{job}");
    }
    let branch = post("/platform/v1/branches", json!({"name":"preview","from":"migrations"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(branch["name"], "preview", "{branch}");
    assert_eq!(info("/platform/v1/branches/preview").await["status"], "running");
    client
        .delete(format!("{url}/platform/v1/branches/preview"))
        .header("host", format!("{ra}.localhost"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    // The owner has access to both projects, but each MCP token must only see one organization.
    let registry = Store::open(&cfg.state_db).unwrap();
    let issue = |write| registry.issue_mcp(owner, org, "Editor", write, cloud.now()).unwrap().unwrap();
    let read = issue(false);
    let admin = issue(true);
    let rpc = |token: &str, method: &str, params: Value| {
        let req = client
            .post(format!("{url}/mcp"))
            .header("host", "app.localhost")
            .bearer_auth(token)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}));
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let call = |token: &str, name: &str, r: &str| {
        rpc(
            token,
            "tools/call",
            json!({"name":name,"arguments":{"project_ref":r,"sql":"select 1"}}),
        )
    };
    let init = rpc(&read, "initialize", json!({})).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "forkbase-saas");
    let projects = call(&read, "list_projects", ra).await;
    assert_eq!(
        projects["result"]["structuredContent"]["projects"].as_array().unwrap().len(),
        1
    );
    assert!(!projects.to_string().contains(rb));
    assert!(!projects.to_string().contains("hook_secret"));
    assert_eq!(call(&read, "execute_sql", ra).await["error"]["code"], -32602);
    assert_eq!(call(&admin, "execute_sql", rb).await["result"]["isError"], true);
    assert_eq!(call(&admin, "execute_sql", ra).await["result"]["isError"], false);
    for name in ["list_branches", "list_functions", "list_jobs", "describe_schema"] {
        let result = call(&read, name, ra).await;
        assert_eq!(result["result"]["isError"], false, "{result}");
        assert_eq!(call(&read, name, rb).await["result"]["isError"], true);
    }
    let id = registry.mcp_tokens(owner, org, cloud.now()).unwrap()[0].0;
    assert!(registry.revoke_mcp(owner, org, id).unwrap());
    assert_eq!(call(&admin, "list_projects", ra).await["code"], "unauthorized");
    assert_eq!(call(key, "list_projects", ra).await["code"], "unauthorized");
    assert!(cloud.sleep(ra, true).await.unwrap());
    assert!(runtime.routes(ra).is_none());
    assert!(request(ra, "/platform/v1/me").send().await.unwrap().status().is_success());
    assert!(cloud.pause(ra).await.unwrap());
    assert_eq!(request(ra, "/health").send().await.unwrap().status(), 503);
    cloud.restore(ra).await.unwrap();
    assert!(request(ra, "/platform/v1/me").send().await.unwrap().status().is_success());
    server.abort();
    cloud.delete(ra).await.unwrap();
    cloud.delete(rb).await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
