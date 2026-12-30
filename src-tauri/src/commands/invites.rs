use tauri::State;

use crate::commands::blocking::with_mls_actionable;
use crate::commands::require_authenticated_did;
use crate::recovery::actionable_error;
use crate::AppState;

#[tauri::command]
pub async fn get_contact_invite_policy(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<String>, String> {
    require_authenticated_did(&state)?;
    state.mls_manager.contact_invite_policy(&did).await
}

#[tauri::command]
pub async fn parse_invite_link_url(
    raw_url_or_fragment: String,
) -> Result<catbird_mls::client::ParsedInviteLinkDto, String> {
    crate::mls::TauriMlsManager::parse_invite_link_url(&raw_url_or_fragment)
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn create_invite_link(
    state: State<'_, AppState>,
    input: catbird_mls::client::CreateInviteLinkInput,
) -> Result<catbird_mls::client::InviteLinkInfo, String> {
    let did = require_authenticated_did(&state)?;
    with_mls_actionable(&state, move |mgr| mgr.create_invite_link(&did, input)).await
}

#[tauri::command]
pub async fn revoke_invite_link(
    state: State<'_, AppState>,
    conversation_id: String,
    invite_link_id: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    with_mls_actionable(&state, move |mgr| {
        mgr.revoke_invite_link(&did, &conversation_id, &invite_link_id)
    })
    .await
}

#[tauri::command]
pub async fn preview_invite_link(
    state: State<'_, AppState>,
    raw_url_or_fragment: String,
) -> Result<catbird_mls::client::InviteLinkPreviewInfo, String> {
    let did = require_authenticated_did(&state).ok();
    with_mls_actionable(&state, move |mgr| {
        mgr.preview_invite_link(did.as_deref(), &raw_url_or_fragment)
    })
    .await
}

#[tauri::command]
pub async fn list_invite_links(
    state: State<'_, AppState>,
    conversation_id: String,
    include_revoked: Option<bool>,
) -> Result<Vec<catbird_mls::client::InviteLinkInfo>, String> {
    let did = require_authenticated_did(&state)?;
    let include = include_revoked.unwrap_or(false);
    with_mls_actionable(&state, move |mgr| {
        mgr.list_invite_links(&did, &conversation_id, include)
    })
    .await
}

#[tauri::command]
pub async fn redeem_invite_link(
    state: State<'_, AppState>,
    raw_url_or_fragment: String,
) -> Result<catbird_mls::client::RedeemInviteLinkResult, String> {
    let did = require_authenticated_did(&state)?;
    with_mls_actionable(&state, move |mgr| {
        mgr.redeem_invite_link(&did, &raw_url_or_fragment)
    })
    .await
}

#[tauri::command]
pub async fn resolve_join_request(
    state: State<'_, AppState>,
    conversation_id: String,
    join_request_id: String,
    approve: bool,
) -> Result<catbird_mls::client::ResolveJoinRequestResult, String> {
    let did = require_authenticated_did(&state)?;
    with_mls_actionable(&state, move |mgr| {
        mgr.resolve_join_request(&did, &conversation_id, &join_request_id, approve)
    })
    .await
}

#[tauri::command]
pub async fn withdraw_join_request(
    state: State<'_, AppState>,
    conversation_id: String,
    sequencer_did: String,
    join_request_id: String,
) -> Result<catbird_mls::client::OwnJoinRequestInfo, String> {
    let did = require_authenticated_did(&state)?;
    with_mls_actionable(&state, move |mgr| {
        mgr.withdraw_join_request(&did, &conversation_id, &sequencer_did, &join_request_id)
    })
    .await
}

#[tauri::command]
pub async fn list_join_requests(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<catbird_mls::client::JoinRequestInfo>, String> {
    let did = require_authenticated_did(&state)?;
    with_mls_actionable(&state, move |mgr| {
        mgr.list_join_requests(&did, &conversation_id)
    })
    .await
}

#[tauri::command]
pub async fn list_own_join_requests(
    state: State<'_, AppState>,
    include_resolved: Option<bool>,
) -> Result<Vec<catbird_mls::client::OwnJoinRequestInfo>, String> {
    let did = require_authenticated_did(&state)?;
    let include = include_resolved.unwrap_or(false);
    with_mls_actionable(&state, move |mgr| mgr.list_own_join_requests(&did, include)).await
}
