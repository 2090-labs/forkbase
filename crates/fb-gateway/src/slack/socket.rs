//! The Socket Mode connection: Slack sends clicks and modal submissions over a WebSocket the server opens itself, so
//! Forkbase needs no public URL and checks no request signatures. `apps.connections.open` (with the app-level token)
//! gives a one-use URL; every envelope is acknowledged within Slack's 3 seconds, with a modal's answer when it has one.

use super::App;
use crate::Gateway;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

static CONNECTED: AtomicBool = AtomicBool::new(false);

/// Whether this server holds a Socket Mode connection now.
pub(crate) fn connected() -> bool {
    CONNECTED.load(Ordering::Relaxed)
}

/// What a connection was opened for: when it changes, the connection is opened again.
fn key(app: &App) -> (String, String, String) {
    (app.conn.name.clone(), app.app_token().unwrap_or_default().to_string(), app.channel.clone())
}

pub(crate) fn start(g: Gateway) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut wait = Duration::from_secs(1);
        loop {
            match g.slack_app().await {
                Ok(Some(app)) if app.app_token().is_some() => match session(&g, &app).await {
                    Ok(()) => wait = Duration::from_secs(1),
                    Err(e) => {
                        tracing::warn!("the Slack app's Socket Mode connection: {e}");
                        wait = (wait * 2).min(Duration::from_secs(60));
                    }
                },
                Ok(_) => wait = Duration::from_secs(5),
                Err(e) => tracing::debug!("the Slack app: {}", e.message),
            }
            CONNECTED.store(false, Ordering::Relaxed);
            tokio::time::sleep(wait).await;
        }
    })
}

/// One connection, until Slack ends it or the app's settings change.
async fn session(g: &Gateway, app: &App) -> Result<(), String> {
    let token = app.app_token().unwrap_or_default();
    let v = g.slack_call(&app.conn, token, "apps.connections.open", None, &[]).await?;
    let url = v["url"].as_str().ok_or("apps.connections.open gave no url")?;
    let (ws, _) = tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| "connecting took too long".to_string())?
        .map_err(|e| format!("connecting: {e}"))?;
    let (mut tx, mut rx) = ws.split();
    let opened = key(app);
    let mut check = tokio::time::interval(Duration::from_secs(30));
    check.tick().await;
    loop {
        tokio::select! {
            m = tokio::time::timeout(Duration::from_secs(120), rx.next()) => {
                let m = match m {
                    Err(_) => return Err("nothing from Slack for 2 minutes".into()),
                    Ok(None) => return Ok(()),
                    Ok(Some(Err(e))) => return Err(e.to_string()),
                    Ok(Some(Ok(m))) => m,
                };
                let text = match m {
                    Message::Text(t) => t.to_string(),
                    Message::Ping(p) => {
                        tx.send(Message::Pong(p)).await.map_err(|e| e.to_string())?;
                        continue;
                    }
                    Message::Close(_) => return Ok(()),
                    _ => continue,
                };
                let Ok(env) = serde_json::from_str::<Value>(&text) else { continue };
                match env["type"].as_str() {
                    Some("hello") => {
                        CONNECTED.store(true, Ordering::Relaxed);
                        tracing::info!("the Slack app is connected (Socket Mode)");
                    }
                    Some("disconnect") => return Ok(()),
                    _ => {}
                }
                let Some(id) = env["envelope_id"].as_str().map(String::from) else { continue };
                let answer = g.slack_envelope(app, &env).await;
                let mut ack = json!({ "envelope_id": id });
                if let Some(p) = answer {
                    ack["payload"] = p;
                }
                tx.send(Message::Text(ack.to_string().into())).await.map_err(|e| e.to_string())?;
            }
            _ = check.tick() => {
                // a changed token or channel, or the connection deleted: open again
                match g.slack_app().await {
                    Ok(Some(now)) if key(&now) == opened => {}
                    Ok(_) => return Ok(()),
                    Err(_) => {}
                }
            }
        }
    }
}
