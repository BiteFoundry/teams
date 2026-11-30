use anyhow::{bail, Result};
use serde_json::json;

use crate::{
    cli::runtime::open_runtime, config::AppConfig, graph::GraphClient,
    safe_text::sanitize_terminal_inline,
};

pub(crate) async fn fetch_presence_after_set(
    graph: &GraphClient,
    availability: &str,
    activity: &str,
) -> (
    Option<crate::models::PresenceStatus>,
    Option<crate::models::PresenceStatus>,
) {
    let latest = graph.get_my_presence().await.ok();
    let my_uid = latest
        .as_ref()
        .map(|p| p.user_id.clone())
        .filter(|id| !id.is_empty())
        .or_else(|| graph.my_user_id().map(str::to_string));
    let my_uid = match my_uid {
        Some(id) if !id.is_empty() => Some(id),
        _ => graph
            .auth()
            .current_tokens()
            .await
            .and_then(|t| t.user_id)
            .filter(|id| !id.is_empty()),
    };
    let to_cache = if availability.eq_ignore_ascii_case("Reset") {
        latest.clone().filter(|p| !p.user_id.is_empty())
    } else {
        my_uid.map(|uid| {
            latest.clone().unwrap_or(crate::models::PresenceStatus {
                user_id: uid,
                availability: availability.to_string(),
                activity: activity.to_string(),
            })
        })
    };
    (latest, to_cache)
}

pub(in crate::cli) async fn cmd_presence(
    cfg: &AppConfig,
    set: Option<&str>,
    activity: Option<&str>,
    expiration_mins: Option<u32>,
    json_out: bool,
) -> Result<()> {
    let (_auth, graph, storage) = open_runtime(cfg, true).await?;

    if let Some(raw_avail) = set {
        let availability = normalize_presence_availability(raw_avail)?;
        let act = activity
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
            .unwrap_or(&availability);
        graph
            .set_my_presence(&availability, act, expiration_mins)
            .await?;

        let (latest, to_cache) = fetch_presence_after_set(&graph, &availability, act).await;
        if let Some(status) = to_cache {
            let _ = storage.upsert_presences(std::slice::from_ref(&status));
        }
        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "availability": availability,
                    "activity": act,
                    "expiration_mins": expiration_mins,
                    "presence": latest,
                }))?
            );
        } else {
            println!("Presence updated: {availability} ({act})");
        }
    } else {
        let status = graph.get_my_presence().await?;
        if json_out {
            println!("{}", serde_json::to_string_pretty(&status)?);
        } else {
            println!(
                "Current presence: {} ({})",
                sanitize_terminal_inline(&status.availability),
                sanitize_terminal_inline(&status.activity)
            );
        }
    }
    Ok(())
}

pub(crate) fn normalize_presence_availability(raw: &str) -> Result<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "available" => Ok("Available".to_string()),
        "busy" => Ok("Busy".to_string()),
        "donotdisturb" | "do_not_disturb" | "dnd" => Ok("DoNotDisturb".to_string()),
        "berightback" | "be_right_back" | "brb" => Ok("BeRightBack".to_string()),
        "away" => Ok("Away".to_string()),
        "reset" => Ok("Reset".to_string()),
        other => bail!(
            "Unsupported presence availability: '{other}' (Available|Busy|DoNotDisturb|BeRightBack|Away|Reset)"
        ),
    }
}
