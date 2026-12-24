//! Thin Tauri IPC command wrappers forwarding directly to [`DesktopEngine`].

use std::sync::Arc;

use catbird_mls::client::{
    CircleOwnerStateDto, CreateInviteLinkInput, DeviceRevocationReport, InviteLinkInfo,
    InviteLinkPreviewInfo, JoinRequestInfo, LabyrinthBackupStatus, LabyrinthRevocationOutcome,
    MailboxReadStateRecord, OtcInitiatedPairing, OtcInitiatedSession, OtcPairingCompletion,
    OtcPairingOffer, OtcPairingPollOutcome, OwnJoinRequestInfo, ParsedInviteLinkDto,
    PasskeyBundleView, PeerRepinProposalInfo, PendingOtcSessionInfo, RedeemInviteLinkResult,
    RegisteredDeviceInfo, ResolveJoinRequestResult, WitnessCrossCheckReport,
};
use catbird_mls::storage::RequestRow;
use catmos_desktop_core::{
    AuthResponse, Conversation, DesktopEngine, GroupMember, LabyrinthArchiveRestoreSummary,
    Message, OptInStatusResult, ProfileView, QrRendezvousConfirmView, QrRendezvousPollView,
    QrRendezvousScannedView, QrRendezvousStartView, QuarantineStateView, SearchHit, SearchResult,
};
use tauri::State;

#[tauri::command]
pub async fn start_login(
    state: State<'_, Arc<DesktopEngine>>,
    identifier: String,
) -> Result<(), String> {
    state.inner().start_login(identifier).await
}

#[tauri::command]
pub async fn cancel_login(state: State<'_, Arc<DesktopEngine>>) -> Result<(), String> {
    state.cancel_login().await
}

#[tauri::command]
pub async fn try_restore_session(
    state: State<'_, Arc<DesktopEngine>>,
) -> Result<Option<AuthResponse>, String> {
    state.try_restore_session().await
}

#[tauri::command]
pub async fn logout(state: State<'_, Arc<DesktopEngine>>) -> Result<(), String> {
    state.logout().await
}

#[tauri::command]
pub async fn retire_current_device(
    state: State<'_, Arc<DesktopEngine>>,
    did: Option<String>,
) -> Result<(), String> {
    state.retire_current_device(did).await
}

#[tauri::command]
pub async fn delete_account_data(
    state: State<'_, Arc<DesktopEngine>>,
    did: Option<String>,
) -> Result<(), String> {
    state.delete_account_data(did).await
}

#[tauri::command]
pub async fn get_conversations(
    state: State<'_, Arc<DesktopEngine>>,
) -> Result<Vec<Conversation>, String> {
    state.get_conversations().await
}

#[tauri::command]
pub async fn create_group(
    state: State<'_, Arc<DesktopEngine>>,
    name: String,
    member_dids: Vec<String>,
    description: Option<String>,
) -> Result<Conversation, String> {
    state.create_group(name, member_dids, description).await
}

#[tauri::command]
pub async fn send_message(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    content: String,
) -> Result<Message, String> {
    state.send_message(conversation_id, content).await
}

#[tauri::command]
pub async fn warm_send_service_auth(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: Option<String>,
) -> Result<bool, String> {
    state.warm_send_service_auth(conversation_id).await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn send_image(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    content: String,
    data: Vec<u8>,
    content_type: String,
    width: u32,
    height: u32,
    alt_text: Option<String>,
) -> Result<Message, String> {
    state
        .send_image(
            conversation_id,
            content,
            data,
            content_type,
            width,
            height,
            alt_text,
        )
        .await
}

#[tauri::command]
pub async fn send_voice(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    audio_data: Vec<u8>,
    duration_ms: u64,
    waveform: Vec<f32>,
    content_type: Option<String>,
    transcript: Option<String>,
) -> Result<Message, String> {
    state
        .send_voice(
            conversation_id,
            audio_data,
            duration_ms,
            waveform,
            content_type,
            transcript,
        )
        .await
}

#[tauri::command]
pub async fn get_messages(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    before: Option<String>,
    mark_read: Option<bool>,
) -> Result<Vec<Message>, String> {
    state.get_messages(conversation_id, before, mark_read).await
}

#[tauri::command]
pub async fn get_image_attachment(
    state: State<'_, Arc<DesktopEngine>>,
    blob_id: String,
    key_b64: String,
    iv_b64: String,
    sha256: String,
    content_type: String,
    declared_size: Option<u64>,
) -> Result<String, String> {
    state
        .get_image_attachment(
            blob_id,
            key_b64,
            iv_b64,
            sha256,
            content_type,
            declared_size,
        )
        .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn fetch_and_decrypt_blob(
    state: State<'_, Arc<DesktopEngine>>,
    blob_id: String,
    key: Option<Vec<u8>>,
    iv: Option<Vec<u8>>,
    key_b64: Option<String>,
    iv_b64: Option<String>,
    sha256: String,
    declared_size: Option<u64>,
) -> Result<Vec<u8>, String> {
    state
        .fetch_and_decrypt_blob(blob_id, key, iv, key_b64, iv_b64, sha256, declared_size)
        .await
}

#[tauri::command]
pub async fn get_group_members(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<Vec<GroupMember>, String> {
    state.get_group_members(conversation_id).await
}

#[tauri::command]
pub async fn subscribe_conversation(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<(), String> {
    state.subscribe_conversation(conversation_id).await
}

#[tauri::command]
pub async fn unsubscribe_conversation(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<(), String> {
    state.unsubscribe_conversation(conversation_id).await
}

#[tauri::command]
pub async fn subscribe_all_events(state: State<'_, Arc<DesktopEngine>>) -> Result<(), String> {
    state.subscribe_all_events().await
}

#[tauri::command]
pub async fn unsubscribe_all_events(state: State<'_, Arc<DesktopEngine>>) -> Result<(), String> {
    state.unsubscribe_all_events().await
}

#[tauri::command]
pub async fn fetch_new_messages(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<Vec<Message>, String> {
    state.fetch_new_messages(conversation_id).await
}

#[tauri::command]
pub async fn get_profiles(
    state: State<'_, Arc<DesktopEngine>>,
    dids: Vec<String>,
) -> Result<Vec<ProfileView>, String> {
    state.get_profiles(dids).await
}

#[tauri::command]
pub async fn send_reaction(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    message_id: String,
    emoji: String,
    action: String,
) -> Result<(), String> {
    state
        .send_reaction(conversation_id, message_id, emoji, action)
        .await
}

#[tauri::command]
pub async fn send_typing(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    is_typing: bool,
) -> Result<(), String> {
    state.send_typing(conversation_id, is_typing).await
}

#[tauri::command]
pub async fn update_cursor(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    cursor: String,
) -> Result<(), String> {
    state.update_cursor(conversation_id, cursor).await
}

#[tauri::command]
pub async fn search_users(
    state: State<'_, Arc<DesktopEngine>>,
    query: String,
) -> Result<Vec<SearchResult>, String> {
    state.search_users(query).await
}

#[tauri::command]
pub async fn check_opt_in_status(
    state: State<'_, Arc<DesktopEngine>>,
    dids: Vec<String>,
) -> Result<Vec<OptInStatusResult>, String> {
    state.check_opt_in_status(dids).await
}

#[tauri::command]
pub async fn promote_member(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    state.promote_member(conversation_id, target_did).await
}

#[tauri::command]
pub async fn demote_member(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    state.demote_member(conversation_id, target_did).await
}

#[tauri::command]
pub async fn remove_group_member(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    state.remove_group_member(conversation_id, target_did).await
}

#[tauri::command]
pub async fn get_group_metadata(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<Option<serde_json::Value>, String> {
    state.get_group_metadata(conversation_id).await
}

#[tauri::command]
pub async fn update_group_metadata(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    name: Option<String>,
    description: Option<String>,
    avatar_blob_locator: Option<String>,
    avatar_content_type: Option<String>,
) -> Result<(), String> {
    state
        .update_group_metadata(
            conversation_id,
            name,
            description,
            avatar_blob_locator,
            avatar_content_type,
        )
        .await
}

#[tauri::command]
pub async fn add_group_members(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    member_dids: Vec<String>,
) -> Result<(), String> {
    state.add_group_members(conversation_id, member_dids).await
}

#[tauri::command]
pub async fn leave_conversation(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<(), String> {
    state.leave_conversation(conversation_id).await
}

#[tauri::command]
pub async fn search_messages(
    state: State<'_, Arc<DesktopEngine>>,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    state.search_messages(query).await
}

#[tauri::command]
pub async fn report_spam(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    reported_did: String,
    reason: Option<String>,
) -> Result<(), String> {
    state
        .report_spam(conversation_id, reported_did, reason)
        .await
}

#[tauri::command]
pub async fn reset_group(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    reason: Option<String>,
) -> Result<serde_json::Value, String> {
    state.reset_group(conversation_id, reason).await
}

#[tauri::command]
pub async fn republish_group_metadata(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    new_group_id: String,
    new_reset_generation: i64,
) -> Result<(), String> {
    state
        .republish_group_metadata(conversation_id, new_group_id, new_reset_generation)
        .await
}

#[tauri::command]
pub async fn create_block(
    state: State<'_, Arc<DesktopEngine>>,
    subject_did: String,
) -> Result<String, String> {
    state.create_block(subject_did).await
}

#[tauri::command]
pub async fn list_own_blocks(state: State<'_, Arc<DesktopEngine>>) -> Result<Vec<String>, String> {
    state.list_own_blocks().await
}

#[tauri::command]
pub async fn get_quarantine_state(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<Option<QuarantineStateView>, String> {
    state.get_quarantine_state(conversation_id).await
}

#[tauri::command]
pub async fn confirm_manual_reset(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<(), String> {
    state.confirm_manual_reset(conversation_id).await
}

#[tauri::command]
pub async fn labyrinth_probe_pds_spaces(
    state: State<'_, Arc<DesktopEngine>>,
) -> Result<bool, String> {
    state.labyrinth_probe_pds_spaces().await
}

#[tauri::command]
pub async fn labyrinth_enable_and_enroll(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    granted_scopes: Option<Vec<String>>,
) -> Result<LabyrinthBackupStatus, String> {
    state.labyrinth_enable_and_enroll(did, granted_scopes).await
}

#[tauri::command]
pub async fn labyrinth_status(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Option<LabyrinthBackupStatus>, String> {
    state.labyrinth_status(did).await
}

#[tauri::command]
pub async fn labyrinth_sync_backfill(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Option<LabyrinthBackupStatus>, String> {
    state.labyrinth_sync_backfill(did).await
}

#[tauri::command]
pub async fn labyrinth_restore_archived_conversations(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<LabyrinthArchiveRestoreSummary, String> {
    state.labyrinth_restore_archived_conversations(did).await
}

#[tauri::command]
pub async fn labyrinth_restore_conversation_history(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    conversation_id: String,
) -> Result<u32, String> {
    state
        .labyrinth_restore_conversation_history(did, conversation_id)
        .await
}

#[tauri::command]
pub async fn labyrinth_current_device_id(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Option<String>, String> {
    state.labyrinth_current_device_id(did).await
}

#[tauri::command]
pub async fn labyrinth_setup_recovery_code(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<String, String> {
    state.labyrinth_setup_recovery_code(did).await
}

#[tauri::command]
pub async fn labyrinth_restore_recovery_code(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    recovery_code_input: String,
) -> Result<LabyrinthBackupStatus, String> {
    state
        .labyrinth_restore_recovery_code(did, recovery_code_input)
        .await
}

#[tauri::command]
pub async fn labyrinth_register_passkey_prf(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    credential_id: Vec<u8>,
    prf_output32: Vec<u8>,
    rp_id: Option<String>,
) -> Result<LabyrinthBackupStatus, String> {
    state
        .labyrinth_register_passkey_prf(did, credential_id, prf_output32, rp_id)
        .await
}

#[tauri::command]
pub async fn labyrinth_restore_passkey_prf(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    credential_id: Vec<u8>,
    prf_output32: Vec<u8>,
) -> Result<LabyrinthBackupStatus, String> {
    state
        .labyrinth_restore_passkey_prf(did, credential_id, prf_output32)
        .await
}

#[tauri::command]
pub async fn labyrinth_is_device_pending_approval(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<bool, String> {
    state.labyrinth_is_device_pending_approval(did).await
}

#[tauri::command]
pub async fn labyrinth_approve_device(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    target_device_id: String,
) -> Result<LabyrinthBackupStatus, String> {
    state.labyrinth_approve_device(did, target_device_id).await
}

#[tauri::command]
pub async fn labyrinth_list_devices(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Vec<RegisteredDeviceInfo>, String> {
    state.labyrinth_list_devices(did).await
}

#[tauri::command]
pub async fn labyrinth_revoke_device(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    target_device_id: String,
) -> Result<LabyrinthRevocationOutcome, String> {
    state.labyrinth_revoke_device(did, target_device_id).await
}

#[tauri::command]
pub async fn labyrinth_revoke_device_live(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    target_device_id: String,
) -> Result<DeviceRevocationReport, String> {
    state
        .labyrinth_revoke_device_live(did, target_device_id)
        .await
}

#[tauri::command]
pub async fn labyrinth_initiate_otc(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<OtcPairingOffer, String> {
    state.labyrinth_initiate_otc(did).await
}

#[tauri::command]
pub async fn labyrinth_start_otc(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    six_digit_code: String,
) -> Result<OtcInitiatedSession, String> {
    state.labyrinth_start_otc(did, six_digit_code).await
}

#[tauri::command]
pub async fn labyrinth_respond_otc(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    session_id_hex: String,
    six_digit_code: Option<String>,
) -> Result<(), String> {
    state
        .labyrinth_respond_otc(did, session_id_hex, six_digit_code)
        .await
}

#[tauri::command]
pub async fn labyrinth_complete_otc(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    six_digit_code: String,
) -> Result<OtcPairingCompletion, String> {
    state.labyrinth_complete_otc(did, six_digit_code).await
}

#[tauri::command]
pub async fn labyrinth_verify_and_reindex_history(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    conversation_id: String,
) -> Result<u32, String> {
    state
        .labyrinth_verify_and_reindex_history(did, conversation_id)
        .await
}

#[tauri::command]
pub async fn labyrinth_get_read_state(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    conversation_id: String,
) -> Result<Option<MailboxReadStateRecord>, String> {
    state.labyrinth_get_read_state(did, conversation_id).await
}

#[tauri::command]
pub async fn labyrinth_advance_read_state(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    conversation_id: String,
    candidate_seq: u64,
) -> Result<MailboxReadStateRecord, String> {
    state
        .labyrinth_advance_read_state(did, conversation_id, candidate_seq)
        .await
}

#[tauri::command]
pub async fn labyrinth_list_read_states(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Vec<MailboxReadStateRecord>, String> {
    state.labyrinth_list_read_states(did).await
}

#[tauri::command]
pub async fn labyrinth_get_circle_owner_state(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    circle_id: String,
) -> Result<Option<CircleOwnerStateDto>, String> {
    state.labyrinth_get_circle_owner_state(did, circle_id).await
}

#[tauri::command]
pub async fn labyrinth_put_circle_owner_state(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    state_dto: CircleOwnerStateDto,
    swap_record_cid: Option<String>,
) -> Result<String, String> {
    state
        .labyrinth_put_circle_owner_state(did, state_dto, swap_record_cid)
        .await
}

#[tauri::command]
pub async fn labyrinth_merge_circle_owner_state(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    update: CircleOwnerStateDto,
) -> Result<CircleOwnerStateDto, String> {
    state.labyrinth_merge_circle_owner_state(did, update).await
}

#[tauri::command]
pub async fn labyrinth_clear_circle_acl_tombstone(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    circle_id: String,
    member_did: String,
) -> Result<Option<CircleOwnerStateDto>, String> {
    state
        .labyrinth_clear_circle_acl_tombstone(did, circle_id, member_did)
        .await
}

#[tauri::command]
pub async fn labyrinth_list_circle_owner_states(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Vec<CircleOwnerStateDto>, String> {
    state.labyrinth_list_circle_owner_states(did).await
}

#[tauri::command]
pub async fn list_direct_requests(
    state: State<'_, Arc<DesktopEngine>>,
    consent_filter: Option<String>,
) -> Result<Vec<RequestRow>, String> {
    state.list_direct_requests(consent_filter).await
}

#[tauri::command]
pub async fn accept_direct_request(
    state: State<'_, Arc<DesktopEngine>>,
    request_id: String,
) -> Result<(), String> {
    state.accept_direct_request(request_id).await
}

#[tauri::command]
pub async fn decline_direct_request(
    state: State<'_, Arc<DesktopEngine>>,
    request_id: String,
) -> Result<(), String> {
    state.decline_direct_request(request_id).await
}

#[tauri::command]
pub async fn delete_block(
    state: State<'_, Arc<DesktopEngine>>,
    subject_did: String,
) -> Result<usize, String> {
    state.delete_block(subject_did).await
}

#[tauri::command]
pub async fn list_passkey_bundles_for_rp_id(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    rp_id: String,
) -> Result<Vec<PasskeyBundleView>, String> {
    state.list_passkey_bundles_for_rp_id(did, rp_id).await
}

#[tauri::command]
pub async fn get_contact_invite_policy(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Option<String>, String> {
    state.get_contact_invite_policy(did).await
}

#[tauri::command]
pub async fn parse_invite_link_url(
    raw_url_or_fragment: String,
) -> Result<ParsedInviteLinkDto, String> {
    DesktopEngine::parse_invite_link_url(raw_url_or_fragment).await
}

#[tauri::command]
pub async fn create_invite_link(
    state: State<'_, Arc<DesktopEngine>>,
    input: CreateInviteLinkInput,
) -> Result<InviteLinkInfo, String> {
    state.create_invite_link(input).await
}

#[tauri::command]
pub async fn revoke_invite_link(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    invite_link_id: String,
) -> Result<(), String> {
    state
        .revoke_invite_link(conversation_id, invite_link_id)
        .await
}

#[tauri::command]
pub async fn preview_invite_link(
    state: State<'_, Arc<DesktopEngine>>,
    raw_url_or_fragment: String,
) -> Result<InviteLinkPreviewInfo, String> {
    state.preview_invite_link(raw_url_or_fragment).await
}

#[tauri::command]
pub async fn list_invite_links(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    include_revoked: Option<bool>,
) -> Result<Vec<InviteLinkInfo>, String> {
    state
        .list_invite_links(conversation_id, include_revoked)
        .await
}

#[tauri::command]
pub async fn redeem_invite_link(
    state: State<'_, Arc<DesktopEngine>>,
    raw_url_or_fragment: String,
) -> Result<RedeemInviteLinkResult, String> {
    state.redeem_invite_link(raw_url_or_fragment).await
}

#[tauri::command]
pub async fn resolve_join_request(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    join_request_id: String,
    approve: bool,
) -> Result<ResolveJoinRequestResult, String> {
    state
        .resolve_join_request(conversation_id, join_request_id, approve)
        .await
}

#[tauri::command]
pub async fn withdraw_join_request(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
    sequencer_did: String,
    join_request_id: String,
) -> Result<OwnJoinRequestInfo, String> {
    state
        .withdraw_join_request(conversation_id, sequencer_did, join_request_id)
        .await
}

#[tauri::command]
pub async fn list_join_requests(
    state: State<'_, Arc<DesktopEngine>>,
    conversation_id: String,
) -> Result<Vec<JoinRequestInfo>, String> {
    state.list_join_requests(conversation_id).await
}

#[tauri::command]
pub async fn list_own_join_requests(
    state: State<'_, Arc<DesktopEngine>>,
    include_resolved: Option<bool>,
) -> Result<Vec<OwnJoinRequestInfo>, String> {
    state.list_own_join_requests(include_resolved).await
}

#[tauri::command]
pub async fn start_otc_with_generated_code(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<OtcInitiatedPairing, String> {
    state.start_otc_with_generated_code(did).await
}

#[tauri::command]
pub async fn poll_otc(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    six_digit_code: String,
) -> Result<OtcPairingPollOutcome, String> {
    state.poll_otc(did, six_digit_code).await
}

#[tauri::command]
pub async fn list_pending_otc(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
) -> Result<Vec<PendingOtcSessionInfo>, String> {
    state.list_pending_otc(did).await
}

#[tauri::command]
pub async fn cancel_otc(state: State<'_, Arc<DesktopEngine>>, did: String) -> Result<(), String> {
    state.cancel_otc(did).await
}

#[tauri::command]
pub async fn propose_peer_repin(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    peer_did: String,
) -> Result<PeerRepinProposalInfo, String> {
    state.propose_peer_repin(did, peer_did).await
}

#[tauri::command]
pub async fn repin_peer(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    peer_did: String,
    confirmed_head: Vec<u8>,
) -> Result<(), String> {
    state.repin_peer(did, peer_did, confirmed_head).await
}

#[tauri::command]
pub async fn set_witness_endpoint(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    endpoint: Option<String>,
) -> Result<(), String> {
    state.set_witness_endpoint(did, endpoint).await
}

#[tauri::command]
pub async fn cross_check_witness(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    target_did: Option<String>,
) -> Result<WitnessCrossCheckReport, String> {
    state.cross_check_witness(did, target_did).await
}

#[tauri::command]
pub async fn store_own_admission_proof(
    state: State<'_, Arc<DesktopEngine>>,
    did: String,
    proof_json: String,
) -> Result<(), String> {
    state.store_own_admission_proof(did, proof_json).await
}

#[tauri::command]
pub async fn qr_rendezvous_start_login(
    state: State<'_, Arc<DesktopEngine>>,
    relay_url: Option<String>,
    device_label: Option<String>,
) -> Result<QrRendezvousStartView, String> {
    state
        .qr_rendezvous_start_login(relay_url, device_label)
        .await
}

#[tauri::command]
pub async fn qr_rendezvous_poll_login(
    state: State<'_, Arc<DesktopEngine>>,
) -> Result<QrRendezvousPollView, String> {
    state.qr_rendezvous_poll_login().await
}

#[tauri::command]
pub async fn qr_rendezvous_cancel_login(
    state: State<'_, Arc<DesktopEngine>>,
) -> Result<(), String> {
    state.qr_rendezvous_cancel_login().await
}

#[tauri::command]
pub async fn qr_rendezvous_scan_offer(
    state: State<'_, Arc<DesktopEngine>>,
    qr_json: String,
) -> Result<QrRendezvousScannedView, String> {
    state.qr_rendezvous_scan_offer(qr_json).await
}

#[tauri::command]
pub async fn qr_rendezvous_confirm_handoff(
    state: State<'_, Arc<DesktopEngine>>,
    entered_check_code: String,
    partridge_epoch_root: Option<String>,
    sibling_approve_sig: Option<String>,
    sibling_leaf_cert_json: Option<String>,
) -> Result<QrRendezvousConfirmView, String> {
    state
        .qr_rendezvous_confirm_handoff(
            entered_check_code,
            partridge_epoch_root,
            sibling_approve_sig,
            sibling_leaf_cert_json,
        )
        .await
}

#[tauri::command]
pub async fn qr_rendezvous_abort_responder(
    state: State<'_, Arc<DesktopEngine>>,
) -> Result<(), String> {
    state.qr_rendezvous_abort_responder().await
}
