use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::blocking::{with_mls, with_mls_actionable};
use crate::commands::messaging::extract_message_text_and_type;
use crate::commands::{
    ensure_sync_loop_running, log_catmos, require_authenticated_did, rfc3339_from_ms,
    stop_sync_loop_handle, trigger_background_sync,
};
use crate::recovery::actionable_error;
use crate::AppState;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_seq: Option<u64>,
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
    let (last_message, last_message_at, last_message_seq) = match last_msg {
        Some(m) => {
            let (_mt, txt) = extract_message_text_and_type(&m.plaintext_json);
            (
                Some(txt),
                Some(rfc3339_from_ms(m.created_at_ms)),
                Some(m.seq.max(0) as u64),
            )
        }
        None => (None, None, None),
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
        last_message_seq,
        unread_count: row.unread_count.max(0) as u32,
        is_group,
        avatar_data_url: None,
    }
}

fn ui_conversation_from_summary(summary: crate::mls::ConversationSummary) -> Conversation {
    let meta_title = summary.meta_title.filter(|s| !s.trim().is_empty());
    let row_title = summary.title.filter(|s| !s.trim().is_empty());
    let display_name = meta_title.or(row_title).unwrap_or_else(|| {
        if summary.members.is_empty() {
            summary.conversation_id.clone()
        } else {
            summary.members.join(", ")
        }
    });
    let description = summary.meta_description.filter(|s| !s.trim().is_empty());
    let (last_message, last_message_at) = match (
        summary.last_message_plaintext_json,
        summary.last_message_created_at_ms,
    ) {
        (Some(plaintext_json), Some(created_at_ms)) => {
            let (_mt, txt) = extract_message_text_and_type(&plaintext_json);
            (Some(txt), Some(rfc3339_from_ms(created_at_ms)))
        }
        _ => (None, None),
    };
    let is_group = summary.members.len() > 2 || summary.members.len() <= 1 || summary.has_meta;
    Conversation {
        id: summary.conversation_id,
        group_id: hex::encode(&summary.group_id),
        display_name,
        description,
        members: summary.members,
        last_message,
        last_message_at,
        last_message_seq: summary.last_message_seq,
        unread_count: summary.unread_count,
        is_group,
        avatar_data_url: None,
    }
}

#[tauri::command]
pub async fn get_conversations(
    state: State<'_, AppState>,
    sync: Option<bool>,
) -> Result<Vec<Conversation>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }

    let did_for_read = did.clone();
    let summaries = with_mls(&state, move |mgr| {
        mgr.list_conversation_summaries(&did_for_read, 100)
    })
    .await?;

    if sync.unwrap_or(false) {
        trigger_background_sync(state.mls_manager.clone(), did);
    }

    Ok(summaries
        .into_iter()
        .map(ui_conversation_from_summary)
        .collect())
}

#[tauri::command]
pub async fn list_direct_requests(
    state: State<'_, AppState>,
    consent_filter: Option<String>,
    sync: Option<bool>,
) -> Result<Vec<catbird_mls::storage::RequestRow>, String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let did_for_read = did.clone();
    let rows = with_mls_actionable(&state, move |manager| {
        manager.list_requests(&did_for_read, consent_filter.as_deref())
    })
    .await?;

    if sync.unwrap_or(false) {
        trigger_background_sync(state.mls_manager.clone(), did);
    }

    Ok(rows)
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

#[tauri::command]
pub async fn subscribe_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    let _ = conversation_id;
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }
    ensure_sync_loop_running(&state, did).await;
    Ok(())
}

#[tauri::command]
pub async fn unsubscribe_conversation(
    _state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    let _ = conversation_id;
    Ok(())
}

#[tauri::command]
pub async fn subscribe_all_events(state: State<'_, AppState>) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }
    ensure_sync_loop_running(&state, did).await;
    Ok(())
}

#[tauri::command]
pub async fn unsubscribe_all_events(state: State<'_, AppState>) -> Result<(), String> {
    if stop_sync_loop_handle(&mut *state.sync_loop.lock().await) {
        log_catmos!(" unsubscribe_all_events: background sync loop stopped");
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
