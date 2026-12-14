use std::process::Command;

#[tokio::test]
async fn fresh_install_serves_console_and_locks_registry() {
    let dir = std::env::temp_dir().join(fb_core::id("forkbase-saas-cli-"));
    std::fs::create_dir(&dir).unwrap();
    let config = dir.join("saas.toml");
    let command = || {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_forkbase"));
        cli.arg("-c").arg(&config).arg("saas");
        cli
    };
    assert!(command().arg("init").output().unwrap().status.success());
    assert!(!command().arg("init").output().unwrap().status.success());
    let mut local: toml::Value = std::fs::read_to_string(&config).unwrap().parse().unwrap();
    let listeners: Vec<_> = (0..3).map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    for (key, listener) in ["listen", "admin_listen", "hooks_listen"].into_iter().zip(&listeners) {
        local[key] = listener.local_addr().unwrap().to_string().into();
    }
    let addr = listeners[0].local_addr().unwrap();
    std::fs::write(&config, toml::to_string(&local).unwrap()).unwrap();
    drop(listeners);
    let mut server = tokio::process::Command::from(command())
        .arg("serve")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let client = reqwest::Client::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Ok(response) = client
                .get(format!("http://{addr}/signin"))
                .header("host", "app.localhost")
                .send()
                .await
            {
                assert!(response.text().await.unwrap().contains("Sign in"));
                break;
            }
            assert!(server.try_wait().unwrap().is_none(), "server exited at startup");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let second = command().arg("serve").output().unwrap();
    assert!(String::from_utf8_lossy(&second.stderr).contains("another server"));
    assert!(command().arg("list").output().unwrap().status.success());
    server.kill().await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn aws_template_accepts_public_domain_with_smtp() {
    use forkbase::saas::config::{Config, MailConfig};

    let file = std::env::temp_dir().join(fb_core::id("forkbase-aws-"));
    let template = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/aws/saas.toml"
    ))
    .unwrap()
    .replace("__DOMAIN__", "example.test")
    .replace("__BUCKET__", "test-archives")
    .replace("__SMTP_HOST__", "email-smtp.eu-west-1.amazonaws.com")
    .replace("__TENANT_IMAGE__", "forkbase:test")
    .replace("__SMTP_USER__", "testuser");
    std::fs::write(&file, template).unwrap();
    let config = Config::load(&file);
    std::fs::remove_file(file).unwrap();
    let config = config.unwrap();
    assert!(config.resident("free"));
    let env = &config.plans["free"].env;
    assert_eq!(env["FORKBASE_JOBS"], "true");
    assert_eq!(env["FORKBASE_BRANCHES"], "true");
    assert_eq!(env["FORKBASE_GATEWAY_ACTIONS"], "auto");
    assert_eq!(env["FORKBASE_ALLOW_PRIVATE_URLS"], "false");
    let MailConfig::Smtp {
        url,
        user,
        password_file,
        from,
    } = config.mail
    else {
        panic!("public console requires SMTP");
    };
    assert_eq!(url, "smtp://email-smtp.eu-west-1.amazonaws.com:587");
    assert_eq!(user, "testuser");
    assert_eq!(
        password_file,
        std::path::Path::new("/etc/forkbase/smtp-password")
    );
    assert_eq!(from, "Forkbase <noreply@example.test>");
}
