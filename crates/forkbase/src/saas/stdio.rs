//! Local MCP transport. Use the console's normal HTTP authorization and one project per call.
use super::config::Config;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    time::Duration,
};

pub(super) async fn serve(config: &Config, file: &Path) -> Result<()> {
    ensure!(config.local_development, "stdio requires local_development");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()?;
    let endpoint = format!("http://{}/mcp", config.listen);
    let host = config.console_fqdn();
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = serde_json::from_str(&line)?;
        // Re-read on each call to support atomic credential rotation.
        let secret = std::fs::File::open(file)?;
        ensure!(
            secret.metadata()?.permissions().mode() & 0o077 == 0,
            "MCP token must be private (chmod 600)"
        );
        let token = std::io::read_to_string(secret)?;
        ensure!(token.trim().starts_with("fbmc_"), "expected an organization MCP token");
        let result = async {
            let response = client
                .post(&endpoint)
                .header("host", &host)
                .bearer_auth(token.trim())
                .json(&message)
                .send()
                .await?
                .error_for_status()?;
            if response.status() == reqwest::StatusCode::ACCEPTED {
                return Ok(None);
            }
            let value = response
                .json::<Value>()
                .await
                .context("invalid response from local Forkbase")?;
            Ok::<_, anyhow::Error>(Some(value))
        }
        .await;
        let reply = match result {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(e) if message.get("id").is_some() => crate::mcp::rpc_error(message["id"].clone(), -32000, &e.to_string()),
            Err(_) => continue,
        };
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
    Ok(())
}
