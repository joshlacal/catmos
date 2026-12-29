use petrel::xrpc::{CallOptions, XrpcBody};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::blocking::{with_mls, with_mls_actionable};
use crate::commands::conversations::{ui_conversation_from_row, Conversation};
use crate::commands::{
    delivery_service_call, log_catmos, require_authenticated_did, require_session, PUBLIC_APPVIEW,
};
use crate::recovery::actionable_error;
use crate::AppState;

/// `app.bsky.actor.getProfiles` accepts at most this many actors per call.
const PROFILES_PER_REQUEST: usize = 25;
const BLOCK_COLLECTION: &str = "app.bsky.graph.block";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptInStatusResult {
    pub did: String,
    pub opted_in: bool,
}

#[cfg(test)]
fn group_members_from_roles(members: Vec<(String, String)>) -> Vec<GroupMember> {
    members
        .into_iter()
        .map(|(member_did, role)| GroupMember {
            did: member_did,
            handle: String::new(),
            display_name: None,
            role,
            status: None,
        })
        .collect()
}

fn group_members_from_roles_and_status(members: Vec<(String, String, String)>) -> Vec<GroupMember> {
    members
        .into_iter()
        .map(|(member_did, role, status)| GroupMember {
            did: member_did,
            handle: String::new(),
            display_name: None,
            role,
            status: Some(status),
        })
        .collect()
}

fn extract_block_record_key(uri: &str) -> Result<petrel_core::RecordKey, String> {
    let trimmed = uri.trim();
    let (prefix, rkey_raw) = trimmed
        .rsplit_once('/')
        .ok_or_else(|| format!("invalid block record URI: {trimmed}"))?;
    let expected_suffix = format!("/{BLOCK_COLLECTION}");
    if !prefix.starts_with("at://") || !prefix.ends_with(&expected_suffix) || rkey_raw.is_empty() {
        return Err(format!("invalid block record URI: {trimmed}"));
    }
    rkey_raw
        .parse::<petrel_core::RecordKey>()
        .map_err(|e| format!("invalid block record key `{rkey_raw}`: {e}"))
}

#[tauri::command]
pub async fn create_group(
    state: State<'_, AppState>,
    name: String,
    member_dids: Vec<String>,
    description: Option<String>,
) -> Result<Conversation, String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!(" create_group called: member_count={}", member_dids.len());

    let (row, members, meta) = with_mls(&state, move |mgr| {
        mgr.create_group_detailed(&did, name, member_dids, description)
            .map_err(|e| {
                log_catmos!(" create_group error: {}", e);
                actionable_error(e)
            })
    })
    .await?;

    log_catmos!(" create_group success");
    Ok(ui_conversation_from_row(row, members, meta, None))
}

#[tauri::command]
pub async fn get_group_members(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<GroupMember>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let members = with_mls(&state, move |mgr| {
        mgr.list_members_with_roles_and_status(&did, &conversation_id)
    })
    .await?;

    Ok(group_members_from_roles_and_status(members))
}

#[tauri::command]
pub async fn promote_member(
    state: State<'_, AppState>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("promote_member invoked");

    with_mls(&state, move |mgr| {
        mgr.promote_member(&did, &conversation_id, &target_did)
    })
    .await
}

#[tauri::command]
pub async fn demote_member(
    state: State<'_, AppState>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("demote_member invoked");

    with_mls(&state, move |mgr| {
        mgr.demote_member(&did, &conversation_id, &target_did)
    })
    .await
}

#[tauri::command]
pub async fn remove_group_member(
    state: State<'_, AppState>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("remove_group_member invoked");

    with_mls_actionable(&state, move |mgr| {
        mgr.remove_group_member(&did, &conversation_id, &target_did)
    })
    .await
}

#[tauri::command]
pub async fn get_group_metadata(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Option<serde_json::Value>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(None);
    }
    let row = with_mls(&state, move |mgr| {
        mgr.get_group_metadata(&did, &conversation_id)
    })
    .await?;

    Ok(row.map(|m| {
        serde_json::json!({
            "conversationId": m.conversation_id,
            "name": m.title,
            "title": m.title,
            "description": m.description,
            "avatarBlobCid": m.avatar_blob_cid,
            "epoch": m.epoch,
            "updatedAtMs": m.updated_at_ms,
        })
    }))
}

#[tauri::command]
pub async fn update_group_metadata(
    state: State<'_, AppState>,
    conversation_id: String,
    name: Option<String>,
    description: Option<String>,
    avatar_blob_locator: Option<String>,
    avatar_content_type: Option<String>,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    let _ = (&avatar_blob_locator, &avatar_content_type);
    log_catmos!(
        "update_group_metadata: has_name={}, has_description={}",
        name.is_some(),
        description.is_some()
    );

    with_mls_actionable(&state, move |mgr| {
        let existing = mgr.get_group_metadata(&did, &conversation_id)?;
        let next_title = name
            .or_else(|| existing.as_ref().and_then(|e| e.title.clone()))
            .unwrap_or_default();
        let next_desc = description
            .or_else(|| existing.as_ref().and_then(|e| e.description.clone()))
            .unwrap_or_default();
        mgr.update_group_metadata(&did, &conversation_id, next_title, next_desc)
            .map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn add_group_members(
    state: State<'_, AppState>,
    conversation_id: String,
    member_dids: Vec<String>,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("add_group_members: count={}", member_dids.len());

    with_mls_actionable(&state, move |mgr| {
        mgr.add_group_members(&did, &conversation_id, member_dids)
            .map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn get_profiles(
    state: State<'_, AppState>,
    dids: Vec<String>,
) -> Result<Vec<ProfileView>, String> {
    use petrel_api::generated::app::bsky::actor::get_profiles::{GetProfiles, Parameters};

    if dids.is_empty() {
        return Ok(vec![]);
    }
    let (auth, _) = require_session(&state)?;
    // Public profile data: sent without the account's credentials.
    let client = auth.public_client(PUBLIC_APPVIEW)?;
    let actor_chunks: Vec<Vec<petrel_core::AtIdentifier>> = dids
        .chunks(PROFILES_PER_REQUEST)
        .map(|chunk| {
            chunk
                .iter()
                .map(|did| {
                    petrel_core::AtIdentifier::parse(did.as_str())
                        .map_err(|e| format!("invalid actor `{did}`: {e}"))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;

    const PROFILE_CHUNK_CONCURRENCY: usize = 3;
    let mut profiles = Vec::with_capacity(dids.len());
    let mut chunk_stream = futures_util::stream::iter(actor_chunks.into_iter().map(|actors| {
        let client = &client;
        async move {
            client
                .send::<GetProfiles>(Parameters::new(actors), (), &CallOptions::default())
                .await
                .map_err(|e| format!("Profile fetch failed: {e}"))
        }
    }))
    .buffered(PROFILE_CHUNK_CONCURRENCY);

    use futures_util::StreamExt;
    while let Some(chunk_res) = chunk_stream.next().await {
        let output = chunk_res?;
        profiles.extend(output.profiles.into_iter().map(|p| ProfileView {
            did: p.did.to_string(),
            handle: p.handle.to_string(),
            display_name: p.display_name,
            avatar: p.avatar.map(|uri| uri.to_string()),
        }));
    }
    Ok(profiles)
}

#[tauri::command]
pub async fn search_users(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<SearchResult>, String> {
    use petrel_api::generated::app::bsky::actor::search_actors_typeahead::{
        Parameters, SearchActorsTypeahead,
    };

    if query.trim().is_empty() {
        return Ok(vec![]);
    }
    let (auth, _) = require_session(&state)?;
    let client = auth.public_client(PUBLIC_APPVIEW)?;
    let mut parameters = Parameters::new();
    parameters.q = Some(query);
    parameters.limit = 10;
    let output = client
        .send::<SearchActorsTypeahead>(parameters, (), &CallOptions::default())
        .await
        .map_err(|e| format!("Search failed: {e}"))?;
    Ok(output
        .actors
        .into_iter()
        .map(|a| SearchResult {
            did: a.did.to_string(),
            handle: a.handle.to_string(),
            display_name: a.display_name,
            avatar: a.avatar.map(|uri| uri.to_string()),
        })
        .collect())
}

#[tauri::command]
pub async fn check_opt_in_status(
    state: State<'_, AppState>,
    dids: Vec<String>,
) -> Result<Vec<OptInStatusResult>, String> {
    use petrel_catbird::generated::blue::catbird::chat::get_devices;

    // The delivery service wants 1 to 5 bare DIDs, strictly ascending by
    // bytes, plus the caller's own device id.
    let mut targets: Vec<String> = dids
        .iter()
        .map(|d| d.split('#').next().unwrap_or("").trim().to_string())
        .filter(|d| !d.is_empty())
        .collect();
    targets.sort();
    targets.dedup();
    if targets.is_empty() {
        return Ok(vec![]);
    }
    let (auth, own_did) = require_session(&state)?;
    let device_did = own_did.clone();
    let device_id = with_mls(&state, move |mgr| mgr.current_device_id(&device_did)).await?;
    // This device is not enrolled yet, so nobody is reachable from here.
    let Some(device_id) = device_id else {
        return Ok(vec![]);
    };

    let mut active_dids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for chunk in targets.chunks(5) {
        let parsed = chunk
            .iter()
            .map(|did| crate::auth::parse_did(did))
            .collect::<Result<Vec<_>, _>>()?;
        let (ds, options) = delivery_service_call(&auth, &own_did, get_devices::NSID).await?;
        let query = std::iter::once(("actorDeviceId", device_id.as_str()))
            .chain(parsed.iter().map(|did| ("userDids", did.as_str())));
        let response = ds
            .query(get_devices::NSID, query, &options)
            .await
            .map_err(|e| format!("Chat availability check failed: {e}"))?;
        let output: get_devices::Output =
            petrel_core::from_json(&response.body).map_err(|e| e.to_string())?;
        for device in &output.devices {
            active_dids.insert(device.user_did.as_str().to_string());
        }
    }

    Ok(targets
        .into_iter()
        .map(|did| {
            let opted_in = active_dids.contains(did.as_str());
            OptInStatusResult { did, opted_in }
        })
        .collect())
}

#[tauri::command]
pub async fn report_spam(
    state: State<'_, AppState>,
    conversation_id: String,
    reported_did: String,
    reason: Option<String>,
) -> Result<(), String> {
    const METHOD: &str = "blue.catbird.chat.reportSpam";
    let (auth, did) = require_session(&state)?;

    let mut body = serde_json::json!({
        "convoId": conversation_id,
        "reportedDid": reported_did,
    });
    if let Some(r) = reason {
        body["reason"] = serde_json::Value::String(r);
    }
    let body = serde_json::to_vec(&body).map_err(|e| e.to_string())?;

    let (ds, options) = delivery_service_call(&auth, &did, METHOD).await?;
    ds.procedure(
        METHOD,
        std::iter::empty::<(&str, &str)>(),
        Some(XrpcBody::json(body)),
        &options,
    )
    .await
    .map_err(|e| format!("reportSpam failed: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn create_block(
    state: State<'_, AppState>,
    subject_did: String,
) -> Result<String, String> {
    use petrel_api::generated::app::bsky::graph::block::Block;
    use petrel_api::generated::com::atproto::repo::create_record::{CreateRecord, Input};
    use petrel_core::ToValue;

    let (auth, did) = require_session(&state)?;
    let record = Block::new(
        crate::auth::parse_did(&subject_did)?,
        petrel_core::Datetime::now().map_err(|e| e.to_string())?,
    )
    .to_value()
    .map_err(|e| e.to_string())?;
    let input = Input::new(
        petrel_core::AtIdentifier::Did(crate::auth::parse_did(&did)?),
        BLOCK_COLLECTION
            .parse()
            .map_err(|_| "invalid collection".to_string())?,
        record,
    );
    let output = auth
        .pds_client(&did)?
        .send::<CreateRecord>((), input, &CallOptions::default())
        .await
        .map_err(|e| format!("createBlock failed: {e}"))?;
    Ok(output.uri.to_string())
}

#[tauri::command]
pub async fn list_own_blocks(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    use petrel_api::generated::com::atproto::repo::list_records::{ListRecords, Parameters};

    let (auth, did) = require_session(&state)?;
    let client = auth.pds_client(&did)?;
    let repo = petrel_core::AtIdentifier::Did(crate::auth::parse_did(&did)?);
    let collection: petrel_core::Nsid = BLOCK_COLLECTION
        .parse()
        .map_err(|_| "invalid collection".to_string())?;

    let mut blocked: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _page in 0..1000 {
        let mut parameters = Parameters::new(repo.clone(), collection.clone());
        parameters.limit = 100;
        parameters.cursor = cursor.clone();
        let page = client
            .send::<ListRecords>(parameters, (), &CallOptions::default())
            .await
            .map_err(|e| format!("listOwnBlocks failed: {e}"))?;

        let record_count = page.records.len();
        for record in page.records {
            if let petrel_core::Value::Object(mut fields) = record.value {
                if let Some(petrel_core::Value::String(subject)) = fields.remove("subject") {
                    blocked.push(subject);
                }
            }
        }
        if page.cursor.is_none() || record_count == 0 || page.cursor == cursor {
            break;
        }
        cursor = page.cursor;
    }

    Ok(blocked)
}

#[tauri::command]
pub async fn delete_block(
    state: State<'_, AppState>,
    subject_did: String,
) -> Result<usize, String> {
    use petrel_api::generated::com::atproto::repo::delete_record::{
        DeleteRecord, Input as DeleteInput,
    };
    use petrel_api::generated::com::atproto::repo::list_records::{ListRecords, Parameters};

    let target_bare = subject_did
        .trim()
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let _ = crate::auth::parse_did(&target_bare)?;

    let (auth, did) = require_session(&state)?;
    let client = auth.pds_client(&did)?;
    let repo = petrel_core::AtIdentifier::Did(crate::auth::parse_did(&did)?);
    let collection: petrel_core::Nsid = BLOCK_COLLECTION
        .parse()
        .map_err(|_| "invalid collection".to_string())?;

    let mut matched_rkeys: Vec<petrel_core::RecordKey> = Vec::new();
    let mut cursor: Option<String> = None;
    for _page in 0..1000 {
        let mut parameters = Parameters::new(repo.clone(), collection.clone());
        parameters.limit = 100;
        parameters.cursor = cursor.clone();
        let page = client
            .send::<ListRecords>(parameters, (), &CallOptions::default())
            .await
            .map_err(|e| format!("deleteBlock listRecords failed: {e}"))?;

        let record_count = page.records.len();
        for record in page.records {
            if let petrel_core::Value::Object(mut fields) = record.value {
                if let Some(petrel_core::Value::String(subject)) = fields.remove("subject") {
                    let subj_bare = subject.trim().split('#').next().unwrap_or("").trim();
                    if subj_bare == target_bare {
                        matched_rkeys.push(extract_block_record_key(record.uri.as_ref())?);
                    }
                }
            }
        }
        if page.cursor.is_none() || record_count == 0 || page.cursor == cursor {
            break;
        }
        cursor = page.cursor;
    }

    if matched_rkeys.is_empty() {
        return Ok(0);
    }

    let total = matched_rkeys.len();
    let mut deleted = 0usize;
    let mut last_error: Option<String> = None;
    for rkey in matched_rkeys {
        let input = DeleteInput::new(repo.clone(), collection.clone(), rkey);
        match client
            .send::<DeleteRecord>((), input, &CallOptions::default())
            .await
        {
            Ok(_) => deleted += 1,
            Err(e) => {
                last_error = Some(e.to_string());
            }
        }
    }

    if let Some(err) = last_error {
        return Err(format!(
            "deleteBlock removed {deleted} of {total} block records: {err}. If your session was authorized before unblock permissions were added, sign out and sign back in."
        ));
    }

    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::group_members_from_roles;

    #[test]
    fn group_members_from_roles_preserves_verified_admin_and_member_roles() {
        let rows = group_members_from_roles(vec![
            ("did:plc:alice".to_string(), "admin".to_string()),
            ("did:plc:bob".to_string(), "member".to_string()),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].did, "did:plc:alice");
        assert_eq!(rows[0].role, "admin");
        assert_eq!(rows[1].did, "did:plc:bob");
        assert_eq!(rows[1].role, "member");
    }
}
