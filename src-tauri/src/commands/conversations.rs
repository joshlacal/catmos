use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};

use crate::commands::blocking::{run_blocking, with_mls, with_mls_actionable};
use crate::commands::messaging::{extract_message_text_and_type, ui_message_from_row};
use crate::commands::{log_catmos, require_authenticated_did, rfc3339_from_ms};
use crate::recovery::actionable_error;
use crate::{AppState, WsHandle};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub group_id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub members: Vec<String>,
    pub last_message: Option<String>,
    pub last_message_at: Option<String>,
    pub unread_count: u32,
    pub is_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_data_url: Option<String>,
}

pub(crate) fn ui_conversation_from_row(
    row: catbird_mls::storage::ConversationRow,
    members: Vec<String>,
    meta: Option<catbird_mls::storage::GroupMetadataRow>,
    last_msg: Option<catbird_mls::storage::MessageRow>,
) -> Conversation {
    let meta_title = meta
        .as_ref()
        .and_then(|m| m.title.clone())
        .filter(|s| !s.trim().is_empty());
    let row_title = row.title.filter(|s| !s.trim().is_empty());
    let display_name = meta_title.or(row_title).unwrap_or_else(|| {
        if members.is_empty() {
            row.conversation_id.clone()
        } else {
            members.join(", ")
        }
    });
    let description = meta
        .as_ref()
        .and_then(|m| m.description.clone())
        .filter(|s| !s.trim().is_empty());
    let (last_message, last_message_at) = match last_msg {
        Some(m) => {
            let (_mt, txt) = extract_message_text_and_type(&m.plaintext_json);
            (Some(txt), Some(rfc3339_from_ms(m.created_at_ms)))
        }
        None => (None, None),
    };
    let is_group = members.len() > 2 || members.len() <= 1 || meta.is_some();
    Conversation {
        id: row.conversation_id,
        group_id: hex::encode(&row.group_id),
        display_name,
        description,
        members,
        last_message,
        last_message_at,
        unread_count: row.unread_count.max(0) as u32,
        is_group,
        avatar_data_url: None,
    }
}

async fn cleanup_ws_handle(
    handles: &Arc<tokio::sync::Mutex<std::collections::HashMap<String, WsHandle>>>,
    key: &str,
    owner: &tokio::sync::watch::Sender<bool>,
) {
    let mut handles = handles.lock().await;
    if handles.get(key).is_some_and(|handle| handle.owns(owner)) {
        handles.remove(key);
    }
}

#[tauri::command]
pub async fn get_conversations(state: State<'_, AppState>) -> Result<Vec<Conversation>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }

    let rows = with_mls(&state, move |mgr| {
        if let Err(e) = mgr.sync(&did) {
            log_catmos!(" unified sync warning in get_conversations: {}", e);
        }
        mgr.list_conversations_detailed(&did, 100)
    })
    .await?;

    Ok(rows
        .into_iter()
        .map(|(row, members, meta, last_msg)| {
            ui_conversation_from_row(row, members, meta, last_msg)
        })
        .collect())
}

#[tauri::command]
pub async fn list_direct_requests(
    state: State<'_, AppState>,
    consent_filter: Option<String>,
) -> Result<Vec<catbird_mls::storage::RequestRow>, String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    with_mls_actionable(&state, move |manager| {
        if let Err(error) = manager.sync(&did) {
            tracing::debug!("Could not refresh direct requests: {error}");
        }
        manager.list_requests(&did, consent_filter.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn accept_direct_request(
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    if !state.mls_manager.is_opted_in(&did) {
        return Err(actionable_error(
            "Enable encrypted chat before responding to direct requests",
        ));
    }
    with_mls_actionable(&state, move |manager| {
        manager.accept_direct_request(&did, &request_id)
    })
    .await
}

#[tauri::command]
pub async fn decline_direct_request(
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    if !state.mls_manager.is_opted_in(&did) {
        return Err(actionable_error(
            "Enable encrypted chat before responding to direct requests",
        ));
    }
    with_mls_actionable(&state, move |manager| {
        manager.decline_direct_request(&did, &request_id)
    })
    .await
}

async fn run_unified_sync_subscription(
    app: tauri::AppHandle,
    mgr: std::sync::Arc<crate::mls::TauriMlsManager>,
    did: String,
    target_convo: Option<String>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut seen_ids = std::collections::HashSet::<(String, String)>::new();
    {
        let mgr_seed = mgr.clone();
        let did_seed = did.clone();
        let target_seed = target_convo.clone();
        if let Ok(seeded) = run_blocking(move || -> Result<Vec<(String, String)>, String> {
            let mut pairs = Vec::new();
            let convos: Vec<String> = match target_seed {
                Some(cid) => vec![cid],
                None => mgr_seed
                    .list_conversations_detailed(&did_seed, 100)?
                    .into_iter()
                    .map(|(row, _, _, _)| row.conversation_id)
                    .collect(),
            };
            for cid in convos {
                if let Ok(msgs) = mgr_seed.list_messages(&did_seed, &cid, None, 50) {
                    for m in msgs {
                        pairs.push((cid.clone(), m.message_id));
                    }
                }
            }
            Ok(pairs)
        })
        .await
        {
            seen_ids.extend(seeded);
        }
    }

    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {},
            _ = shutdown.changed() => {
                break;
            }
        }
        if *shutdown.borrow() {
            break;
        }

        let mgr_tick = mgr.clone();
        let did_tick = did.clone();
        let target_tick = target_convo.clone();
        let sync_res = run_blocking(
            move || -> Result<Vec<catbird_mls::storage::MessageRow>, String> {
                let _ = mgr_tick.sync(&did_tick)?;
                let convos: Vec<String> = match target_tick {
                    Some(cid) => vec![cid],
                    None => mgr_tick
                        .list_conversations_detailed(&did_tick, 100)?
                        .into_iter()
                        .map(|(row, _, _, _)| row.conversation_id)
                        .collect(),
                };
                let mut rows = Vec::new();
                for cid in convos {
                    if let Ok(mut msgs) = mgr_tick.list_messages(&did_tick, &cid, None, 20) {
                        msgs.sort_by_key(|m| m.seq);
                        rows.extend(msgs);
                    }
                }
                Ok(rows)
            },
        )
        .await;

        if let Ok(rows) = sync_res {
            for row in rows {
                let key = (row.conversation_id.clone(), row.message_id.clone());
                if seen_ids.insert(key) {
                    let cid = row.conversation_id.clone();
                    let ui_msg = ui_message_from_row(row);
                    let _ = app.emit("mls-incoming-message", &ui_msg);
                    let _ = app.emit("mls-refresh-group", &cid);
                }
            }
        }
    }
}

#[tauri::command]
pub async fn subscribe_conversation(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    {
        let handles = state.ws_handles.lock().await;
        if handles.contains_key(&conversation_id) {
            return Ok(());
        }
    }

    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let owner = shutdown_tx.clone();
    state.ws_handles.lock().await.insert(
        conversation_id.clone(),
        WsHandle {
            shutdown: shutdown_tx,
        },
    );
    let mgr = state.mls_manager.clone();
    let ws_handles = state.ws_handles.clone();
    let convo_id = conversation_id.clone();
    let task_convo_id = convo_id.clone();
    tokio::spawn(async move {
        run_unified_sync_subscription(app, mgr, did, Some(task_convo_id), shutdown_rx).await;
        cleanup_ws_handle(&ws_handles, &convo_id, &owner).await;
    });
    log_catmos!(" subscribe_conversation (unified) opened");
    Ok(())
}

#[tauri::command]
pub async fn unsubscribe_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    if let Some(handle) = state.ws_handles.lock().await.remove(&conversation_id) {
        let _ = handle.shutdown.send(true);
        log_catmos!(" unsubscribe_conversation closed");
    }
    Ok(())
}

#[tauri::command]
pub async fn subscribe_all_events(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    const GLOBAL_KEY: &str = "__global__";

    {
        let handles = state.ws_handles.lock().await;
        if handles.contains_key(GLOBAL_KEY) {
            return Ok(());
        }
    }

    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let owner = shutdown_tx.clone();
    state.ws_handles.lock().await.insert(
        GLOBAL_KEY.to_string(),
        WsHandle {
            shutdown: shutdown_tx,
        },
    );
    let mgr = state.mls_manager.clone();
    let ws_handles = state.ws_handles.clone();
    tokio::spawn(async move {
        run_unified_sync_subscription(app, mgr, did, None, shutdown_rx).await;
        cleanup_ws_handle(&ws_handles, GLOBAL_KEY, &owner).await;
    });
    log_catmos!(" subscribe_all_events (unified): global sync loop opened");
    Ok(())
}

#[tauri::command]
pub async fn unsubscribe_all_events(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(handle) = state.ws_handles.lock().await.remove("__global__") {
        let _ = handle.shutdown.send(true);
        log_catmos!(" unsubscribe_all_events: global sync loop torn down");
    }
    Ok(())
}

#[tauri::command]
pub async fn leave_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("leave_conversation invoked");

    with_mls_actionable(&state, move |mgr| {
        mgr.leave_conversation(&did, &conversation_id).map(|_| ())
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::cleanup_ws_handle;

    #[tokio::test]
    async fn websocket_exit_only_removes_its_current_handle() {
        let handles = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let (old_owner, _old_rx) = tokio::sync::watch::channel(false);
        let (new_owner, _new_rx) = tokio::sync::watch::channel(false);
        handles.lock().await.insert(
            "conversation".to_string(),
            crate::WsHandle {
                shutdown: new_owner.clone(),
            },
        );

        cleanup_ws_handle(&handles, "conversation", &old_owner).await;
        assert!(handles.lock().await.contains_key("conversation"));
        cleanup_ws_handle(&handles, "conversation", &new_owner).await;
        assert!(!handles.lock().await.contains_key("conversation"));
    }
}
