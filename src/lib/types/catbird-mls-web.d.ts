/* tslint:disable */
/* eslint-disable */
/**
 * The `ReadableStreamType` enum.
 *
 * *This API requires the following crate features to be activated: `ReadableStreamType`*
 */

export type ReadableStreamType = "bytes";

export class IntoUnderlyingByteSource {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    cancel(): void;
    pull(controller: ReadableByteStreamController): Promise<any>;
    start(controller: ReadableByteStreamController): void;
    readonly autoAllocateChunkSize: number;
    readonly type: ReadableStreamType;
}

export class IntoUnderlyingSink {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    abort(reason: any): Promise<any>;
    close(): Promise<any>;
    write(chunk: any): Promise<any>;
}

export class IntoUnderlyingSource {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    cancel(): void;
    pull(controller: ReadableStreamDefaultController): Promise<any>;
}

/**
 * Browser Petrel OAuth client backed by IndexedDB + non-extractable WebCrypto DPoP keys.
 */
export class WasmAuthClient {
    free(): void;
    [Symbol.dispose](): void;
    checkOptInStatus(did: string, home_ds_did: string, home_ds_endpoint: string, dids: Array<any>): Promise<any>;
    completeLogin(callback_url: string): Promise<any>;
    logout(did: string): Promise<void>;
    constructor(client_id: string | null | undefined, redirect_uri: string | null | undefined, cab_url: string | null | undefined, delivery_service_did: string | null | undefined, secret_dispatch: Function, dpop_key_dispatch: Function);
    static oauthScope(delivery_service_did: string): string;
    pdsExchange(did: string, method: string, path: string, headers_js: any, body?: Uint8Array | null, content_type?: string | null): Promise<any>;
    restoreSession(): Promise<any>;
    serviceToken(did: string, audience: string, method: string): Promise<string>;
    startLogin(identifier: string): Promise<string>;
}

/**
 * Unified browser WASM MLS client backed by per-account `catbird-mls/<did_hash>.db` on OPFS (`sqlite3mc` ChaCha20).
 */
export class WasmMlsClient {
    free(): void;
    [Symbol.dispose](): void;
    acceptDirectRequest(request_id: string): Promise<void>;
    accountDidHash(): string;
    accountDid(): string;
    acknowledgeEntriesUpTo(conversation_id: string, up_to_seq: bigint): Promise<void>;
    acknowledgeRecoveryAttention(): any;
    acknowledgeRecoveryGeneration(expected_generation: bigint): any;
    addGroupMembers(conversation_id: string, member_dids_js: any): Promise<any>;
    /**
     * Advance the bounded 5-way background `D-1` verification backlog for a channel, prioritizing
     * recently active senders first (`Spec §6.4 #4`).
     */
    advanceChannelD1VerificationBacklog(conversation_id: string, max_dids?: number | null): Promise<any>;
    advanceReadState(conversation_id: string, candidate_seq: bigint): Promise<any>;
    approveDeviceWithKey(target_device_id: string, target_signature_public_key: Uint8Array | number[], target_auth_generation: bigint): Promise<void>;
    approveDevice(target_device_id: string): Promise<void>;
    approvingMemberDid(): string | undefined;
    /**
     * Auto-rotate any active channel invite link whose denial list has reached `>= 100` entries.
     */
    autoRotateChannelInviteLinksIfNeeded(conversation_id: string): Promise<any>;
    /**
     * Attach Petrel's direct DPoP-bound OAuth session by reference (without consuming the JS handle).
     */
    bindPetrelAuth(auth: WasmAuthClient): void;
    cacheWorkspaceHostHint(group_did: string, host_origin: string, host_did: string): void;
    cancelOtcPairing(): void;
    changeParticipantRole(conversation_id: string, target_did: string, role: string): Promise<void>;
    /**
     * Remove up to `max_removals` (1..=64) 60-day dormant leaves in one batched Commit.
     */
    cleanupDormantChannelLeaves(conversation_id: string, max_removals: number): Promise<number>;
    clearPetrelAuth(): void;
    close(): void;
    /**
     * Return the deterministic-jitter committer fulfillment delay (ms) for this device in `cid`.
     */
    committerFulfillmentDelayMs(conversation_id: string): bigint;
    completeLiveOtcPairing(six_digit_code: string): Promise<any>;
    createCategory(group_did: string, host_origin: string, host_did: string, name: string, order: bigint, collapsed_by_default: boolean): Promise<any>;
    createChannelConversation(conversation_id: string, sequencer_did: string, member_dids_js: any, title: string | null | undefined, description: string | null | undefined, workspace_binding_js: any): Promise<any>;
    createChannel(input_js: any): Promise<any>;
    createGroup(conversation_id: string, sequencer_did: string, member_dids_js: any, title?: string | null, description?: string | null): Promise<any>;
    /**
     * Create a zero-trust cryptographic group invite link (`Spec §5.2`, `§5.4`).
     */
    createInviteLink(input_js: any): Promise<any>;
    createRecoveryCodeLive(): Promise<string>;
    createWorkspace(input_js: any): Promise<any>;
    /**
     * Cross-check verified PDS `authorized_device_keys:{did}` from OPFS SQLite against the
     * configured firehose witness snapshot (`P0 S4` / `Y-6`).
     *
     * Fails safely with `witness_available: false` whenever the witness endpoint is unset,
     * invalid, unreachable, returns a non-OK HTTP status, or returns malformed JSON.
     */
    crossCheckWitness(target_did?: string | null, endpoint_override?: string | null): Promise<any>;
    declineDirectRequest(request_id: string): Promise<void>;
    /**
     * Fail-closed `D-3` account deletion: purges `OwnerMailbox`, `mailboxKeys` PDS records,
     * `mls-ds` `deleteAccountData`, and owned conversation Space records BEFORE wiping local OPFS.
     */
    deleteAccountData(): Promise<void>;
    demoteMember(conversation_id: string, target_did: string): Promise<void>;
    deviceId(): string;
    discoverJoinedGroupsPartitioned(): Promise<any>;
    downloadConversationAttachment(locator: string, symmetric_key: Uint8Array | number[], iv: Uint8Array | number[], expected_sha256?: Uint8Array | number[] | null): Promise<Uint8Array>;
    enableChannelsForGroup(input_js: any): Promise<any>;
    enableLabyrinthLive(): Promise<any>;
    /**
     * Enroll this Web Worker device after enforcing `I15` Spaces gate, minting `0x0010`
     * (`MLKEM768-X25519` / `AES-128-GCM`) KeyPackages (`C33` >= 35d direct-request + <= 30d recovery),
     * publishing `ADR-009` `blue.catbird.chat.device` + `blue.catbird.chat.declaration` + `mls-ds`
     * `enrollDevice` outside `WasmAccountDb::write_tx` (`I6`), and initializing Labyrinth (`D4`).
     */
    enrollDevice(pds_supports_spaces: boolean, granted_scopes_js: any): Promise<any>;
    /**
     * Evaluate `I15` Spaces capability and Labyrinth OAuth scopes.
     */
    evaluateSpacesEligibility(pds_supports_spaces: boolean, granted_scopes_js: any): any;
    /**
     * Fetch this device's push notification mode from
     * `GET /xrpc/blue.catbird.chat.getConversationPushLevel` and cache locally.
     */
    fetchChannelNotificationMode(conversation_id: string): Promise<string>;
    fetchChannelScrollbackPage(conversation_id: string, before_seq?: number | null, after_seq?: number | null, era_id?: number | null, limit?: number | null): Promise<any>;
    /**
     * Paginate `blue.catbird.chat.getConversationRoster` to completion with automatic
     * `409 SnapshotChanged` restart and constant-time 32-byte `rosterHash` verification (`O8`).
     */
    fetchCompleteConversationRoster(conversation_id: string): Promise<any>;
    fetchWorkspaceSnapshot(host_origin: string, host_did: string, group_did: string, extra_channel_space_uris_js: any): Promise<any>;
    flushChannelArchiveV2(conversation_id: string): Promise<any>;
    flushChannelKeyringToMailbox(conversation_id: string, force: boolean): Promise<number>;
    flushLabyrinthQueue(): Promise<number>;
    fulfillPendingGroupLeaves(): Promise<number>;
    getChannelArchiveIndexerConfig(conversation_id: string): any;
    getChannelArchiveToken(conversation_id: string, generation: number, archive_indexer_did?: string | null): Promise<any>;
    getChannelAuthOutageState(conversation_id: string): any;
    getChannelDelegationLease(channel_space_uri: string): any;
    getChannelEraState(conversation_id: string): any;
    getChannelHistoryVisibility(conversation_id: string): any;
    /**
     * Return effective per-channel notification mode (`"all" | "mentions" | "muted"`),
     * defaulting to `"mentions"` when the channel has `> 50` members (`Spec §6.5`).
     */
    getChannelNotificationMode(conversation_id: string): string;
    /**
     * Return current `D-1` background device-key verification progress for a channel (`Spec §6.4 #4`).
     */
    getChannelVerificationProgress(conversation_id: string): any;
    /**
     * Fetch one snapshot-committed page from `blue.catbird.chat.getConversationRoster`
     * (`Spec §6.4 #1`). Throws an error containing `"SnapshotChanged"` on HTTP 409.
     */
    getConversationRosterPage(conversation_id: string, cursor?: string | null, limit?: number | null, roster_version?: number | null): Promise<any>;
    getGroupMetadata(conversation_id: string): any;
    getReadState(conversation_id: string): Promise<any>;
    getSpaceAuthOutageState(channel_space_uri: string): any;
    homeDsDid(): string;
    homeDsEndpoint(): string;
    /**
     * Consume a live `subscribeEvents` frame (`WP-1`): when `messageAvailableEvent` carries an
     * inline `#applicationEntry` (`<= 32 KiB`) at `local_synced_seq + 1`, verifies the outer
     * `CATBIRD-CHAT-MESSAGE\0` Ed25519 signature + `I13` sequencer receipt and decrypts/persists
     * in **0 HTTP RTTs** (falling back to `getEntries` on sequence gap or omitted entry).
     */
    ingestLiveEvent(event_json: string): Promise<any>;
    initializeWorkspaceSpaces(input_js: any): Promise<any>;
    initiateOtcPairing(): Promise<any>;
    inspectWorkspaceChannelDrift(group_did: string, host_origin: string, host_did: string, channel_space_uri: string, channel_rkey: string, conversation_id: string): Promise<any>;
    isChannelOd1cEnabled(conversation_id: string): boolean;
    isDevicePendingApproval(): boolean;
    /**
     * `true` while `mls-ds` holds this device but its PDS records are not written yet: call
     * `enrollDevice` again (now or after a reload) until it clears.
     */
    isDeviceRecordPending(): boolean;
    isGroupSession(): boolean;
    isOd1cEnforcementEnabled(): boolean;
    isSenderLocallyBlockedInChannel(conversation_id: string, sender_did: string): boolean;
    issuedSiblingLeafApproval(target_device_id: string): string | undefined;
    joinChannelWithDelegation(input_js: any): Promise<any>;
    joinChannel(input_js: any): Promise<any>;
    /**
     * Query remote archive presence (mailbox Space epochs, PDS head, and DS head) and
     * discover registered recovery methods (`code`, `passkey`, etc.).
     */
    labyrinthRecoveryPresence(): Promise<any>;
    labyrinthStatus(): any;
    leaveConversation(conversation_id: string): Promise<any>;
    listActiveChannelAuthOutages(): any;
    /**
     * Return all `O12` quarantined inbound channel message records ordered by sequence number.
     */
    listChannelD1QuarantinedEntries(conversation_id: string): any;
    listChannelKnownWriters(conversation_id: string, generation: number, era_id: number): any;
    listChannelMessagesWithBlockFlags(conversation_id: string, before_seq: bigint | null | undefined, limit: number): any;
    /**
     * Batched sidebar projection returning plain structured-clone-ready objects (`f64` timestamps,
     * hex `group_id`, cached epoch member DIDs, group metadata, and latest message) in a single
     * WASM call instead of `1 + 3*N` boundary crossings and OpenMLS group deserializations.
     */
    listConversationsDetailed(before_updated_ms: bigint | null | undefined, limit: number): any;
    listConversations(before_updated_ms: bigint | null | undefined, limit: number): any;
    listDevices(): Promise<any>;
    /**
     * List all server-marked 60-day dormant leaves (`deviceStatus == "dormant"`) in a channel.
     */
    listDormantChannelLeaves(conversation_id: string): Promise<any>;
    /**
     * List group invite links as an active admin, hydrating shareable `inviteUrl`s from
     * local storage and `OwnerMailbox` (`Spec §5.3`).
     */
    listInviteLinks(conversation_id: string, include_revoked: boolean): Promise<any>;
    /**
     * List pending `approvalRequired` join requests for a group as an active admin (`D1`).
     */
    listJoinRequests(conversation_id: string): Promise<any>;
    listJoinedGroupsWithoutChannels(): Promise<any>;
    listLocalBlockedDids(): any;
    listMembers(conversation_id: string): any;
    listMessages(conversation_id: string, before_seq: bigint | null | undefined, limit: number): any;
    /**
     * List this account's own `approvalRequired` join requests from its home DS (`D1`).
     */
    listOwnJoinRequests(include_resolved: boolean): Promise<any>;
    listPasskeyBundlesForRpId(rp_id: string): Promise<any>;
    listPendingOtcSessions(): Promise<any>;
    listPostPolicyRejections(conversation_id: string): any;
    listReadStates(): Promise<any>;
    listRequests(consent_filter?: string | null): any;
    listWorkspaces(): Promise<any>;
    /**
     * Returns `true` when opening this client detected and automatically wiped an unsupported
     * pre-cutover OPFS database (e.g. a pre-`2026-12-pq0010` / `0x004D` database), signaling
     * the host app to rotate browser device state and re-enroll cleanly.
     */
    localStateWasReset(): boolean;
    mintChannelDelegationToken(channel_space_uri: string, group_did: string): Promise<string>;
    /**
     * Initialize persistent OPFS storage (`multipleciphers-opfs-sahpool`) in this Dedicated Worker
     * before opening `catbird-mls/<did_hash>.db` (`I8`).
     */
    static openAsync(account_did: string, device_id: string, home_ds_did: string, home_ds_endpoint: string, pds_endpoint: string, db_key_hex: string): Promise<WasmMlsClient>;
    /**
     * Open `WasmMlsClient` with explicit OAuth `Session.member` context (`Spec §9.2`).
     */
    static openForSessionAsync(account_did: string, device_id: string, home_ds_did: string, home_ds_endpoint: string, pds_endpoint: string, db_key_hex: string, approving_member_did?: string | null): Promise<WasmMlsClient>;
    /**
     * Open or create `catbird-mls/<did_hash>.db` inside the Dedicated Worker's OPFS SAH pool (`I8`).
     */
    constructor(account_did: string, device_id: string, home_ds_did: string, home_ds_endpoint: string, pds_endpoint: string, db_key_hex: string);
    pdsEndpoint(): string;
    pollOtcPairing(six_digit_code: string): Promise<any>;
    /**
     * Mint an account-scoped `blue.catbird.chat.getSubscriptionTicket` ticket for `subscribeEvents`.
     */
    prepareSubscriptionTicket(): Promise<any>;
    /**
     * Fetch and locally decrypt an invite link's public preview (`Spec §5.2`, `I14`).
     */
    previewInviteLink(raw_url_or_fragment: string): Promise<any>;
    promoteMember(conversation_id: string, target_did: string): Promise<void>;
    proposePeerRepin(peer_did: string): Promise<any>;
    /**
     * Best-effort deletion of legacy pre-SQLite `*-credentials` IndexedDB stores (`acf_0664d674`).
     */
    static purgeLegacyCredentialDatabases(prefix?: string | null): Promise<void>;
    reconcileWorkspaceChannel(group_did: string, host_origin: string, host_did: string, channel_space_uri: string, channel_rkey: string, conversation_id: string): Promise<any>;
    reconcileWorkspaceEjection(group_did: string, host_origin: string, host_did: string, ejected_did: string, ejected_prior_roles_js: any): Promise<any>;
    recordChannelKnownWriter(conversation_id: string, generation: number, era_id: number, writer_did: string): void;
    recordDelegationLease(channel_space_uri: string, group_did: string, lease_ttl_ms?: number | null): any;
    /**
     * Redeem a group invite link on the caller's home delivery service (`D1`, `O13`, `Spec §5.4`).
     */
    redeemInviteLink(raw_url_or_fragment: string): Promise<any>;
    registerPasskeyPrfLive(credential_id: Uint8Array | number[], prf_output_32: Uint8Array | number[], rp_id?: string | null): Promise<any>;
    releaseDelegationRefreshSlot(channel_space_uri: string, holder_id: string): void;
    /**
     * Pause the OPFS SAH pool and release the origin-wide Web Lock after all
     * `WasmMlsClient` handles in this Worker have been closed.
     */
    static releaseOpfsLock(): void;
    /**
     * Enforce `D3` (`M-F01`) admin-only member removal derived strictly from the stored verified
     * roster (`acf_5ce94929`; `_is_admin` is retained at the WASM boundary for ABI compatibility
     * and ignored so JS callers cannot spoof admin privileges).
     */
    removeGroupMember(_is_admin: boolean, conversation_id: string, target_did: string): Promise<void>;
    repinPeer(peer_did: string, confirmed_head: Uint8Array | number[]): Promise<void>;
    replenishKeyPackages(count: number): Promise<number>;
    requestChannelEraRoll(conversation_id: string): Promise<any>;
    /**
     * Delete the closed per-account OPFS database (`catbird-mls/<did_hash>.db`) so the host app
     * can perform a clean-slate reset after detecting an unsupported pre-cutover generation
     * (for example, a pre-`2026-12-pq0010` / `0x004D` database).
     */
    static resetLocalDatabase(account_did: string): Promise<void>;
    /**
     * Approve or reject a pending `approvalRequired` join request (`Spec §5.4`, `§5.5`).
     */
    resolveJoinRequest(conversation_id: string, join_request_id: string, approve: boolean): Promise<any>;
    respondOtcPairing(session_id_hex: string, six_digit_code?: string | null): Promise<void>;
    restoreArchivedConversations(): Promise<any>;
    restoreChannelKeyringFromMailbox(conversation_id: string): Promise<number>;
    restoreConversationFromOwnerMailbox(conversation_id: string): Promise<number>;
    restoreWithPasskeyPrf(credential_id: Uint8Array | number[], prf_output_32: Uint8Array | number[]): Promise<any>;
    restoreWithRecoveryCodeLive(code: string): Promise<any>;
    retireCurrentDevice(): Promise<void>;
    revokeDevice(target_device_id: string): Promise<any>;
    /**
     * Revoke an active group invite link (`Spec §5.4`, `I14`).
     */
    revokeInviteLink(conversation_id: string, invite_link_id: string): Promise<void>;
    revokeLabyrinthDevice(target_device_id: string): Promise<any>;
    /**
     * Run due channel tree healing (24h join self-update / >128-ct blank-subtree lottery) or
     * relaxed active-sender PCS self-update for `conversation_id`.
     */
    runChannelMaintenanceIfDue(conversation_id: string): Promise<boolean>;
    /**
     * Search decrypted message history stored in local OPFS SQLite across up to 200
     * conversations and 500 messages per room, filtering out non-displayable control payloads,
     * matching case-insensitively, and retaining at most the 100 newest hits while scanning.
     */
    searchMessages(query: string): any;
    sendMediaAttachmentMessage(conversation_id: string, message_id: string, text: string, uploaded_js: any, width: number | null | undefined, height: number | null | undefined, alt_text: string | null | undefined, duration_ms: bigint | null | undefined, waveform_js: any, transcript?: string | null, reply_js?: any | null): Promise<any>;
    sendMessage(conversation_id: string, message_id: string, text: string): Promise<any>;
    sendReaction(conversation_id: string, message_id: string, target_message_id: string, emoji: string, action: string): Promise<any>;
    sendTyping(conversation_id: string, is_typing: boolean): Promise<void>;
    sessionMlsRouting(): any;
    /**
     * Inject or refresh the legacy bearer session token for live XRPC dispatches.
     */
    setAuthToken(token?: string | null): void;
    setChannelArchiveIndexerConfig(conversation_id: string, archive_indexer_did?: string | null, archive_indexer_endpoint?: string | null): void;
    setChannelHistoryVisibility(conversation_id: string, visibility_js: any): void;
    /**
     * Set this device's push notification mode (`"all" | "mentions" | "muted"`) for a channel
     * via `POST /xrpc/blue.catbird.chat.setConversationPushLevel` and persist locally.
     */
    setChannelNotificationMode(conversation_id: string, mode: string): Promise<string>;
    setChannelOd1cEnabled(conversation_id: string, enabled: boolean): void;
    setChannelWriterSpaceEndpoint(writer_did: string, endpoint: string, host_did: string): void;
    /**
     * Publish an MLS-authenticated policy change. The control message itself never enters
     * history backup, while its sequenced setting applies to later messages. Any active
     * member (including either peer in a direct conversation) may tighten backup to off;
     * loosening backup to on requires a verified active admin in the stored roster.
     */
    setHistoryBackupEnabled(conversation_id: string, enabled: boolean): Promise<any>;
    setLocalBlockedDids(blocked_dids_js: any): void;
    setOd1cEnforcementEnabled(enabled: boolean): void;
    /**
     * Attach Petrel's direct DPoP-bound OAuth session for PDS XRPC and service auth.
     */
    setPetrelAuth(auth?: WasmAuthClient | null): void;
    /**
     * Register or clear the JS observer callback receiving desktop-compatible
     * `PlatformChangeEvent` JSON payloads (`P0 S4`).
     */
    setPlatformChangeObserver(callback?: Function | null): void;
    setSessionMemberDid(approving_member_did?: string | null): void;
    /**
     * Persist or clear the read-only firehose witness base URL in OPFS `account_meta` (`P0 S4`).
     */
    setWitnessEndpoint(endpoint?: string | null): void;
    setWorkspaceBinding(conversation_id: string, binding_js: any): Promise<any>;
    signSiblingLeafApproval(target_device_id: string, target_signature_public_key: Uint8Array | number[], target_auth_generation: bigint): string;
    startOtcPairingWithGeneratedCode(): Promise<any>;
    startOtcPairing(six_digit_code: string): Promise<any>;
    storeOwnAdmissionProof(proof_json: string): void;
    stripChannelInviteSecret(group_did: string, host_origin: string, host_did: string, channel_space_uri: string, channel_rkey: string): Promise<any>;
    /**
     * Fast active-conversation delta sync (`getEntries` + ack for `conversation_id` only),
     * falling back to full `sync()` only when `conversation_id` is not yet locally imported.
     */
    syncConversation(conversation_id: string): Promise<number>;
    /**
     * Preserve a failed sync's inventory outcome for the foreground scheduler. A successful
     * account read can be followed by a Welcome, control, archive, or individual room error.
     */
    syncForPoll(): Promise<number>;
    /**
     * Poll signed entries for this device’s joined rooms without starting an account inventory.
     */
    syncJoinedConversations(): Promise<number>;
    sync(): Promise<number>;
    tryAcquireDelegationRefreshSlot(channel_space_uri: string, group_did: string, holder_id: string, slot_ttl_ms?: number | null): any;
    updateChannelCategory(input_js: any): Promise<any>;
    updateChannelWorkspaceBinding(conversation_id: string, binding_js: any): Promise<any>;
    updateGroupMetadata(conversation_id: string, title: string, description: string): Promise<any>;
    uploadConversationAttachment(conversation_id: string, plaintext: Uint8Array | number[], mime_type: string): Promise<any>;
    verifyAndReindexHistory(conversation_id: string): Promise<number>;
    verifyChannelEraCrossCheckMekId(conversation_id: string, epoch: number, observed_mek_id: Uint8Array | number[]): boolean;
    /**
     * Pre-warm a bounded 1-slot, single-use (`<40s` max age, never reused — `ENFORCE_JTI=true`
     * compliant) `getServiceAuth(lxm="blue.catbird.chat.sendMessage")` token so the next live
     * `sendMessage` executes in 1 WAN RTT instead of 2 WAN RTTs (`WP-4`).
     */
    warmSendServiceAuth(): Promise<boolean>;
    /**
     * Withdraw one of this account's own pending `approvalRequired` join requests (`D1`, `O13`).
     */
    withdrawJoinRequest(conversation_id: string, sequencer_did: string, join_request_id: string): Promise<any>;
}

export class WasmQrRendezvousInitiator {
    free(): void;
    [Symbol.dispose](): void;
    acceptKemReply(kem_accept_bytes: Uint8Array | number[]): string;
    finishHandoff(handoff_frame_bytes: Uint8Array | number[]): any;
    offerBytes(): Uint8Array;
    qrPayloadJson(channel_url: string): string;
    constructor(jkt_new: string, client_id?: string | null, device_label?: string | null);
}

export class WasmQrRendezvousResponder {
    free(): void;
    [Symbol.dispose](): void;
    constructor(qr_json: string, offer_bytes: Uint8Array | number[]);
    checkCode(): string;
    deviceLabel(): string | undefined;
    kemAcceptBytes(): Uint8Array;
    requestedJkt(): string;
    sealConfirmedHandoff(entered_check_code: string, bundle_js: any): Uint8Array;
}

/**
 * Active Catbird Chat local storage data generation stamp (`2026-12-pq0010`).
 */
export function catbird_mls_chat_data_generation(): string;

export function catbird_mls_check_opt_in_status(dids: Array<any>): Promise<any>;

/**
 * Active Catbird Chat MLS cipher suite name (`MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`).
 */
export function catbird_mls_ciphersuite_name(): string;

export function catbird_mls_clear_auth(): void;

/**
 * Configure the MLS delivery service base URL and optional `atproto-proxy` DID
 * used by standalone public helpers such as `catbird_mls_check_opt_in_status`.
 */
export function catbird_mls_configure_public_api(base_url: string, proxy_did?: string | null): void;

export function catbird_mls_get_profiles(dids: Array<any>): Promise<any>;

export function catbird_mls_ping(): string;

/**
 * Pause the OPFS SAH pool and release the origin-wide Web Lock after closing
 * all databases in this Worker (for clean multi-tab hand-off before termination).
 */
export function catbird_mls_release_opfs_lock(): void;

export function catbird_mls_search_users(query: string): Promise<any>;

export function catbird_mls_set_auth(_did: string, token: string): void;

/**
 * Extract canonical `<groupDid>` authority from `at:space/<groupDid>/blue.catbird.chat.channels/<skey>`.
 */
export function channelSpaceGroupDid(channel_space_uri: string): string;

/**
 * Canonical Space URI for a group's `blue.catbird.chat.channels/<skey>` Space.
 */
export function channelsSpaceUri(group_did: string, skey: string): string;

/**
 * Compute the canonical 32-byte `rosterHash` (`CATBIRD-CHAT-ROSTER-HASH-V1\0`) over an array of
 * `ChannelRosterParticipant` objects (`Spec §6.2 #1`, `§6.4 #1`).
 */
export function computeCanonicalRosterHash(participants_js: any): Uint8Array;

/**
 * Pure UI projection from a [`ChannelDelegationLeaseRecord`] to a non-blocking
 * [`ChannelAuthOutageState`] banner state.
 */
export function computeChannelAuthOutageState(lease_js: any, now_ms_val?: number | null): any;

/**
 * Deterministic-jitter committer delay (ms) for a channel at `(conversationId, epoch, deviceId)`
 * (`0 ms` for `<= 10` leaves, `0..=3,000 ms` for `> 10` leaves, zero desktop/daemon priority).
 */
export function computeCommitterJitterDelayMs(conversation_id: string, epoch: bigint, device_id: string, active_leaf_count: number): bigint;

/**
 * Default per-channel notification mode for `member_count` logical members (`Spec §6.5`):
 * `"mentions"` when `member_count > 50`, else `"all"`.
 */
export function defaultChannelNotificationMode(member_count: number): string;

/**
 * Canonical delegation token audience `"{groupDid}#atproto_pds"`.
 */
export function delegationTokenAudience(group_did: string): string;

/**
 * Pure multi-process cold-cache refresh-slot evaluation helper.
 */
export function evaluateDelegationRefreshSlot(existing_js: any, holder_id: string, now_ms_val: number, slot_ttl_ms?: number | null): any;

export function init(): void;

/**
 * Strictly detect a legacy PDS lacking ATProto Spaces delegation support (ONLY HTTP `404` or
 * XRPC `MethodNotFound` / `XRPCNotSupported`; NEVER `400 InvalidRequest`).
 */
export function isLegacyPdsSpacesUnsupported(status: number, body: Uint8Array | number[]): boolean;

/**
 * Parse and strictly validate a `#fragment` invite link URL or raw canonical fragment (`Spec §5.1`).
 *
 * Accepts `https://catbird.blue/join#...`, `https://catmos.catbird.blue/join#...`,
 * `blue.catbird://join#...`, or a bare canonical base64url fragment without exposing `inviteSecret`.
 */
export function parseInviteLinkUrl(raw_url_or_fragment: string): any;

export function parseQrRendezvousPayload(qr_json: string): any;

/**
 * Hard guard refusing MLS enrollment / leaf operations whenever `Session.member != nil`.
 */
export function requirePersonalMlsIdentity(session_js: any): string;

/**
 * Resolve how Chat should route MLS operations for an active OAuth session (`Spec §9.2`).
 */
export function resolveMlsActorIdentity(session_js: any): any;

/**
 * Voluntary leave MUST NOT call `clearRecords` on `channel` per-era owner shards (`Spec §7.2`,
 * `false` for `"channel"`, `true` for `"direct"` / `"group"`).
 */
export function shouldClearShardRecordsOnVoluntaryLeave(conversation_kind: string): boolean;

/**
 * Evaluate relaxed active-sender PCS self-update cadence on `channel` (`Spec §6.3 #5`):
 * returns `true` iff `own_sent_since_update > 0` and either `own_sent_since_update >= 500` or
 * `now_ms - last_path_update_ms >= 14 days`. Passive lurkers (`0` sent) always return `false`.
 */
export function shouldRunChannelPcsSelfUpdate(own_sent_since_update: bigint, last_path_update_ms: number, now_ms_val: number): boolean;

/**
 * Pure helper enforcing global static `inviteSecret` stripping on a serialized
 * `blue.catbird.chat.channel` Space record JSON when `od1c_enabled == true`.
 */
export function stripStaticInviteSecretFromChannelRecordJson(record_json: string, od1c_enabled: boolean): any;

/**
 * Validate that a `signedBatchMembershipFulfillment` recovery batch obeys `D-2`/`O13`:
 * never mixes `joinAdd` with same-DID sibling `add`/`replace`.
 */
export function validateBatchComposition(kinds_js: any): void;

/**
 * Validate a [`WorkspaceBinding`]'s DID, Space URI authority/type, record key, and channel mode.
 */
export function validateWorkspaceBinding(binding_js: any): void;

/**
 * Verify `labyrinth/vectors/partridge_v2_channel_eras.json` end-to-end inside browser WASM
 * (era progression, Mode A/B derivation, `eraLink` seal/open/walk, `0xFF01`/`0xFF03`,
 * `k=2` witness selection, and v6 channel archive `AEAD` + `I13` + `OSA` verification).
 */
export function verifyPartridgeV2GoldenVectors(vectors_json: string): any;

/**
 * Pure two-way binding verification between a group's `blue.catbird.chat.channel` Space record
 * and an MLS conversation's admin-signed `GroupMetadataV1.workspaceBinding`.
 */
export function verifyTwoWayWorkspaceBinding(input_js: any): any;

/**
 * Canonical Space URI for a group's `blue.catbird.chat.workspace/self` Space.
 */
export function workspaceSpaceUri(group_did: string): string;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_intounderlyingbytesource_free: (a: number, b: number) => void;
    readonly __wbg_intounderlyingsink_free: (a: number, b: number) => void;
    readonly __wbg_intounderlyingsource_free: (a: number, b: number) => void;
    readonly __wbg_wasmauthclient_free: (a: number, b: number) => void;
    readonly __wbg_wasmmlsclient_free: (a: number, b: number) => void;
    readonly __wbg_wasmqrrendezvousinitiator_free: (a: number, b: number) => void;
    readonly __wbg_wasmqrrendezvousresponder_free: (a: number, b: number) => void;
    readonly catbird_mls_chat_data_generation: () => [number, number];
    readonly catbird_mls_check_opt_in_status: (a: any) => any;
    readonly catbird_mls_ciphersuite_name: () => [number, number];
    readonly catbird_mls_clear_auth: () => [number, number];
    readonly catbird_mls_configure_public_api: (a: number, b: number, c: number, d: number) => [number, number];
    readonly catbird_mls_get_profiles: (a: any) => any;
    readonly catbird_mls_ping: () => [number, number];
    readonly catbird_mls_release_opfs_lock: () => [number, number];
    readonly catbird_mls_search_users: (a: number, b: number) => any;
    readonly catbird_mls_set_auth: (a: number, b: number, c: number, d: number) => [number, number];
    readonly channelSpaceGroupDid: (a: number, b: number) => [number, number, number, number];
    readonly channelsSpaceUri: (a: number, b: number, c: number, d: number) => [number, number];
    readonly computeCanonicalRosterHash: (a: any) => [number, number, number, number];
    readonly computeChannelAuthOutageState: (a: any, b: number, c: number) => [number, number, number];
    readonly computeCommitterJitterDelayMs: (a: number, b: number, c: bigint, d: number, e: number, f: number) => bigint;
    readonly defaultChannelNotificationMode: (a: number) => [number, number];
    readonly delegationTokenAudience: (a: number, b: number) => [number, number, number, number];
    readonly evaluateDelegationRefreshSlot: (a: any, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly init: () => void;
    readonly intounderlyingbytesource_autoAllocateChunkSize: (a: number) => number;
    readonly intounderlyingbytesource_cancel: (a: number) => void;
    readonly intounderlyingbytesource_pull: (a: number, b: any) => any;
    readonly intounderlyingbytesource_start: (a: number, b: any) => void;
    readonly intounderlyingbytesource_type: (a: number) => number;
    readonly intounderlyingsink_abort: (a: number, b: any) => any;
    readonly intounderlyingsink_close: (a: number) => any;
    readonly intounderlyingsink_write: (a: number, b: any) => any;
    readonly intounderlyingsource_cancel: (a: number) => void;
    readonly intounderlyingsource_pull: (a: number, b: any) => any;
    readonly isLegacyPdsSpacesUnsupported: (a: number, b: number, c: number) => number;
    readonly parseInviteLinkUrl: (a: number, b: number) => [number, number, number];
    readonly parseQrRendezvousPayload: (a: number, b: number) => [number, number, number];
    readonly requirePersonalMlsIdentity: (a: any) => [number, number, number, number];
    readonly resolveMlsActorIdentity: (a: any) => [number, number, number];
    readonly shouldClearShardRecordsOnVoluntaryLeave: (a: number, b: number) => number;
    readonly shouldRunChannelPcsSelfUpdate: (a: bigint, b: number, c: number) => number;
    readonly stripStaticInviteSecretFromChannelRecordJson: (a: number, b: number, c: number) => [number, number, number];
    readonly validateBatchComposition: (a: any) => [number, number];
    readonly validateWorkspaceBinding: (a: any) => [number, number];
    readonly verifyPartridgeV2GoldenVectors: (a: number, b: number) => [number, number, number];
    readonly verifyTwoWayWorkspaceBinding: (a: any) => [number, number, number];
    readonly wasmauthclient_checkOptInStatus: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: any) => any;
    readonly wasmauthclient_completeLogin: (a: number, b: number, c: number) => any;
    readonly wasmauthclient_logout: (a: number, b: number, c: number) => any;
    readonly wasmauthclient_new: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: any, j: any) => [number, number, number];
    readonly wasmauthclient_oauthScope: (a: number, b: number) => [number, number];
    readonly wasmauthclient_pdsExchange: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: any, i: number, j: number, k: number) => any;
    readonly wasmauthclient_restoreSession: (a: number) => any;
    readonly wasmauthclient_serviceToken: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmauthclient_startLogin: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_acceptDirectRequest: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_accountDid: (a: number) => [number, number];
    readonly wasmmlsclient_accountDidHash: (a: number) => [number, number];
    readonly wasmmlsclient_acknowledgeEntriesUpTo: (a: number, b: number, c: number, d: bigint) => any;
    readonly wasmmlsclient_acknowledgeRecoveryAttention: (a: number) => [number, number, number];
    readonly wasmmlsclient_acknowledgeRecoveryGeneration: (a: number, b: bigint) => [number, number, number];
    readonly wasmmlsclient_addGroupMembers: (a: number, b: number, c: number, d: any) => any;
    readonly wasmmlsclient_advanceChannelD1VerificationBacklog: (a: number, b: number, c: number, d: number) => any;
    readonly wasmmlsclient_advanceReadState: (a: number, b: number, c: number, d: bigint) => any;
    readonly wasmmlsclient_approveDevice: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_approveDeviceWithKey: (a: number, b: number, c: number, d: number, e: number, f: bigint) => any;
    readonly wasmmlsclient_approvingMemberDid: (a: number) => [number, number];
    readonly wasmmlsclient_autoRotateChannelInviteLinksIfNeeded: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_bindPetrelAuth: (a: number, b: number) => void;
    readonly wasmmlsclient_cacheWorkspaceHostHint: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number];
    readonly wasmmlsclient_cancelOtcPairing: (a: number) => [number, number];
    readonly wasmmlsclient_changeParticipantRole: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmmlsclient_cleanupDormantChannelLeaves: (a: number, b: number, c: number, d: number) => any;
    readonly wasmmlsclient_clearPetrelAuth: (a: number) => void;
    readonly wasmmlsclient_close: (a: number) => void;
    readonly wasmmlsclient_committerFulfillmentDelayMs: (a: number, b: number, c: number) => [bigint, number, number];
    readonly wasmmlsclient_completeLiveOtcPairing: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_createCategory: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: bigint, k: number) => any;
    readonly wasmmlsclient_createChannel: (a: number, b: any) => any;
    readonly wasmmlsclient_createChannelConversation: (a: number, b: number, c: number, d: number, e: number, f: any, g: number, h: number, i: number, j: number, k: any) => any;
    readonly wasmmlsclient_createGroup: (a: number, b: number, c: number, d: number, e: number, f: any, g: number, h: number, i: number, j: number) => any;
    readonly wasmmlsclient_createInviteLink: (a: number, b: any) => any;
    readonly wasmmlsclient_createRecoveryCodeLive: (a: number) => any;
    readonly wasmmlsclient_createWorkspace: (a: number, b: any) => any;
    readonly wasmmlsclient_crossCheckWitness: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_declineDirectRequest: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_deleteAccountData: (a: number) => any;
    readonly wasmmlsclient_demoteMember: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_deviceId: (a: number) => [number, number];
    readonly wasmmlsclient_discoverJoinedGroupsPartitioned: (a: number) => any;
    readonly wasmmlsclient_downloadConversationAttachment: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number) => any;
    readonly wasmmlsclient_enableChannelsForGroup: (a: number, b: any) => any;
    readonly wasmmlsclient_enableLabyrinthLive: (a: number) => any;
    readonly wasmmlsclient_enrollDevice: (a: number, b: number, c: any) => any;
    readonly wasmmlsclient_evaluateSpacesEligibility: (a: number, b: number, c: any) => [number, number, number];
    readonly wasmmlsclient_fetchChannelNotificationMode: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_fetchChannelScrollbackPage: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number) => any;
    readonly wasmmlsclient_fetchCompleteConversationRoster: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_fetchWorkspaceSnapshot: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: any) => any;
    readonly wasmmlsclient_flushChannelArchiveV2: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_flushChannelKeyringToMailbox: (a: number, b: number, c: number, d: number) => any;
    readonly wasmmlsclient_flushLabyrinthQueue: (a: number) => any;
    readonly wasmmlsclient_fulfillPendingGroupLeaves: (a: number) => any;
    readonly wasmmlsclient_getChannelArchiveIndexerConfig: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getChannelArchiveToken: (a: number, b: number, c: number, d: number, e: number, f: number) => any;
    readonly wasmmlsclient_getChannelAuthOutageState: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getChannelDelegationLease: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getChannelEraState: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getChannelHistoryVisibility: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getChannelNotificationMode: (a: number, b: number, c: number) => [number, number, number, number];
    readonly wasmmlsclient_getChannelVerificationProgress: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getConversationRosterPage: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => any;
    readonly wasmmlsclient_getGroupMetadata: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_getReadState: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_getSpaceAuthOutageState: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_homeDsDid: (a: number) => [number, number];
    readonly wasmmlsclient_homeDsEndpoint: (a: number) => [number, number];
    readonly wasmmlsclient_ingestLiveEvent: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_initializeWorkspaceSpaces: (a: number, b: any) => any;
    readonly wasmmlsclient_initiateOtcPairing: (a: number) => any;
    readonly wasmmlsclient_inspectWorkspaceChannelDrift: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number, m: number) => any;
    readonly wasmmlsclient_isChannelOd1cEnabled: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_isDevicePendingApproval: (a: number) => [number, number, number];
    readonly wasmmlsclient_isDeviceRecordPending: (a: number) => [number, number, number];
    readonly wasmmlsclient_isGroupSession: (a: number) => number;
    readonly wasmmlsclient_isOd1cEnforcementEnabled: (a: number) => [number, number, number];
    readonly wasmmlsclient_isSenderLocallyBlockedInChannel: (a: number, b: number, c: number, d: number, e: number) => [number, number, number];
    readonly wasmmlsclient_issuedSiblingLeafApproval: (a: number, b: number, c: number) => [number, number, number, number];
    readonly wasmmlsclient_joinChannel: (a: number, b: any) => any;
    readonly wasmmlsclient_joinChannelWithDelegation: (a: number, b: any) => any;
    readonly wasmmlsclient_labyrinthRecoveryPresence: (a: number) => any;
    readonly wasmmlsclient_labyrinthStatus: (a: number) => [number, number, number];
    readonly wasmmlsclient_leaveConversation: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_listActiveChannelAuthOutages: (a: number) => [number, number, number];
    readonly wasmmlsclient_listChannelD1QuarantinedEntries: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_listChannelKnownWriters: (a: number, b: number, c: number, d: number, e: number) => [number, number, number];
    readonly wasmmlsclient_listChannelMessagesWithBlockFlags: (a: number, b: number, c: number, d: number, e: bigint, f: number) => [number, number, number];
    readonly wasmmlsclient_listConversations: (a: number, b: number, c: bigint, d: number) => [number, number, number];
    readonly wasmmlsclient_listConversationsDetailed: (a: number, b: number, c: bigint, d: number) => [number, number, number];
    readonly wasmmlsclient_listDevices: (a: number) => any;
    readonly wasmmlsclient_listDormantChannelLeaves: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_listInviteLinks: (a: number, b: number, c: number, d: number) => any;
    readonly wasmmlsclient_listJoinRequests: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_listJoinedGroupsWithoutChannels: (a: number) => any;
    readonly wasmmlsclient_listLocalBlockedDids: (a: number) => [number, number, number];
    readonly wasmmlsclient_listMembers: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_listMessages: (a: number, b: number, c: number, d: number, e: bigint, f: number) => [number, number, number];
    readonly wasmmlsclient_listOwnJoinRequests: (a: number, b: number) => any;
    readonly wasmmlsclient_listPasskeyBundlesForRpId: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_listPendingOtcSessions: (a: number) => any;
    readonly wasmmlsclient_listPostPolicyRejections: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_listReadStates: (a: number) => any;
    readonly wasmmlsclient_listRequests: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_listWorkspaces: (a: number) => any;
    readonly wasmmlsclient_localStateWasReset: (a: number) => number;
    readonly wasmmlsclient_mintChannelDelegationToken: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_open: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number) => [number, number, number];
    readonly wasmmlsclient_openAsync: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number) => any;
    readonly wasmmlsclient_openForSessionAsync: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number, m: number, n: number) => any;
    readonly wasmmlsclient_pdsEndpoint: (a: number) => [number, number];
    readonly wasmmlsclient_pollOtcPairing: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_prepareSubscriptionTicket: (a: number) => any;
    readonly wasmmlsclient_previewInviteLink: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_promoteMember: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_proposePeerRepin: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_purgeLegacyCredentialDatabases: (a: number, b: number) => any;
    readonly wasmmlsclient_reconcileWorkspaceChannel: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number, m: number) => any;
    readonly wasmmlsclient_reconcileWorkspaceEjection: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: any) => any;
    readonly wasmmlsclient_recordChannelKnownWriter: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number];
    readonly wasmmlsclient_recordDelegationLease: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number];
    readonly wasmmlsclient_redeemInviteLink: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_registerPasskeyPrfLive: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmmlsclient_releaseDelegationRefreshSlot: (a: number, b: number, c: number, d: number, e: number) => [number, number];
    readonly wasmmlsclient_releaseOpfsLock: () => [number, number];
    readonly wasmmlsclient_removeGroupMember: (a: number, b: number, c: number, d: number, e: number, f: number) => any;
    readonly wasmmlsclient_repinPeer: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_replenishKeyPackages: (a: number, b: number) => any;
    readonly wasmmlsclient_requestChannelEraRoll: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_resetLocalDatabase: (a: number, b: number) => any;
    readonly wasmmlsclient_resolveJoinRequest: (a: number, b: number, c: number, d: number, e: number, f: number) => any;
    readonly wasmmlsclient_respondOtcPairing: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_restoreArchivedConversations: (a: number) => any;
    readonly wasmmlsclient_restoreChannelKeyringFromMailbox: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_restoreConversationFromOwnerMailbox: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_restoreWithPasskeyPrf: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_restoreWithRecoveryCodeLive: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_retireCurrentDevice: (a: number) => any;
    readonly wasmmlsclient_revokeDevice: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_revokeInviteLink: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_revokeLabyrinthDevice: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_runChannelMaintenanceIfDue: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_searchMessages: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmmlsclient_sendMediaAttachmentMessage: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: any, i: number, j: number, k: number, l: number, m: number, n: bigint, o: any, p: number, q: number, r: number) => any;
    readonly wasmmlsclient_sendMessage: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmmlsclient_sendReaction: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => any;
    readonly wasmmlsclient_sendTyping: (a: number, b: number, c: number, d: number) => any;
    readonly wasmmlsclient_sessionMlsRouting: (a: number) => [number, number, number];
    readonly wasmmlsclient_setAuthToken: (a: number, b: number, c: number) => void;
    readonly wasmmlsclient_setChannelArchiveIndexerConfig: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number];
    readonly wasmmlsclient_setChannelHistoryVisibility: (a: number, b: number, c: number, d: any) => [number, number];
    readonly wasmmlsclient_setChannelNotificationMode: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasmmlsclient_setChannelOd1cEnabled: (a: number, b: number, c: number, d: number) => [number, number];
    readonly wasmmlsclient_setChannelWriterSpaceEndpoint: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number];
    readonly wasmmlsclient_setHistoryBackupEnabled: (a: number, b: number, c: number, d: number) => any;
    readonly wasmmlsclient_setLocalBlockedDids: (a: number, b: any) => [number, number];
    readonly wasmmlsclient_setOd1cEnforcementEnabled: (a: number, b: number) => [number, number];
    readonly wasmmlsclient_setPetrelAuth: (a: number, b: number) => void;
    readonly wasmmlsclient_setPlatformChangeObserver: (a: number, b: number) => void;
    readonly wasmmlsclient_setSessionMemberDid: (a: number, b: number, c: number) => [number, number];
    readonly wasmmlsclient_setWitnessEndpoint: (a: number, b: number, c: number) => [number, number];
    readonly wasmmlsclient_setWorkspaceBinding: (a: number, b: number, c: number, d: any) => any;
    readonly wasmmlsclient_signSiblingLeafApproval: (a: number, b: number, c: number, d: number, e: number, f: bigint) => [number, number, number, number];
    readonly wasmmlsclient_startOtcPairing: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_startOtcPairingWithGeneratedCode: (a: number) => any;
    readonly wasmmlsclient_storeOwnAdmissionProof: (a: number, b: number, c: number) => [number, number];
    readonly wasmmlsclient_stripChannelInviteSecret: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => any;
    readonly wasmmlsclient_sync: (a: number) => any;
    readonly wasmmlsclient_syncConversation: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_syncForPoll: (a: number) => any;
    readonly wasmmlsclient_syncJoinedConversations: (a: number) => any;
    readonly wasmmlsclient_tryAcquireDelegationRefreshSlot: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number) => [number, number, number];
    readonly wasmmlsclient_updateChannelCategory: (a: number, b: any) => any;
    readonly wasmmlsclient_updateChannelWorkspaceBinding: (a: number, b: number, c: number, d: any) => any;
    readonly wasmmlsclient_updateGroupMetadata: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmmlsclient_uploadConversationAttachment: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmmlsclient_verifyAndReindexHistory: (a: number, b: number, c: number) => any;
    readonly wasmmlsclient_verifyChannelEraCrossCheckMekId: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly wasmmlsclient_warmSendServiceAuth: (a: number) => any;
    readonly wasmmlsclient_withdrawJoinRequest: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => any;
    readonly wasmqrrendezvousinitiator_acceptKemReply: (a: number, b: number, c: number) => [number, number, number, number];
    readonly wasmqrrendezvousinitiator_finishHandoff: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmqrrendezvousinitiator_offerBytes: (a: number) => [number, number, number, number];
    readonly wasmqrrendezvousinitiator_qrPayloadJson: (a: number, b: number, c: number) => [number, number, number, number];
    readonly wasmqrrendezvousinitiator_start: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly wasmqrrendezvousresponder_accept_offer: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly wasmqrrendezvousresponder_checkCode: (a: number) => [number, number, number, number];
    readonly wasmqrrendezvousresponder_deviceLabel: (a: number) => [number, number, number, number];
    readonly wasmqrrendezvousresponder_kemAcceptBytes: (a: number) => [number, number, number, number];
    readonly wasmqrrendezvousresponder_requestedJkt: (a: number) => [number, number, number, number];
    readonly wasmqrrendezvousresponder_sealConfirmedHandoff: (a: number, b: number, c: number, d: any) => [number, number, number, number];
    readonly workspaceSpaceUri: (a: number, b: number) => [number, number];
    readonly rust_sqlite_wasm_host_epoch_timestamp_in_ms: (a: number) => number;
    readonly rust_sqlite_wasm_host_sleep: (a: bigint, b: number) => void;
    readonly rust_sqlite_wasm_host_random: (a: number, b: number) => number;
    readonly rust_sqlite_wasm_abort: () => void;
    readonly rust_sqlite_wasm_assert_fail: (a: number, b: number, c: number, d: number) => void;
    readonly rust_sqlite_wasm_calloc: (a: number, b: number) => number;
    readonly rust_sqlite_wasm_malloc: (a: number) => number;
    readonly rust_sqlite_wasm_free: (a: number) => void;
    readonly rust_sqlite_wasm_getentropy: (a: number, b: number) => number;
    readonly rust_sqlite_wasm_host_fill_entropy: (a: number, b: number) => number;
    readonly rust_sqlite_wasm_host_localtime: (a: bigint, b: number) => number;
    readonly rust_sqlite_wasm_localtime: (a: number) => number;
    readonly rust_sqlite_wasm_realloc: (a: number, b: number) => number;
    readonly sqlite3_os_end: () => number;
    readonly sqlite3_os_init: () => number;
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke___js_sys_7c170043dd4c7dbe___Function_fn_wasm_bindgen_691fb8ee86bbf9b7___JsValue_____wasm_bindgen_691fb8ee86bbf9b7___sys__Undefined___js_sys_7c170043dd4c7dbe___Function_fn_wasm_bindgen_691fb8ee86bbf9b7___JsValue_____wasm_bindgen_691fb8ee86bbf9b7___sys__Undefined_______true_: (a: number, b: number, c: any, d: any) => void;
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke___wasm_bindgen_691fb8ee86bbf9b7___JsValue__core_37ee0ce0c4cd57d5___result__Result_____wasm_bindgen_691fb8ee86bbf9b7___JsError___true_: (a: number, b: number, c: any) => [number, number];
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke___wasm_bindgen_691fb8ee86bbf9b7___JsValue__wasm_bindgen_691fb8ee86bbf9b7___JsValue__true_: (a: number, b: number, c: any) => any;
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke___wasm_bindgen_691fb8ee86bbf9b7___JsValue______true_: (a: number, b: number, c: any) => void;
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke___web_sys_fc7d357c884dd7fe___features__gen_Event__Event______true_: (a: number, b: number, c: any) => void;
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke_______true_: (a: number, b: number) => void;
    readonly wasm_bindgen_691fb8ee86bbf9b7___convert__closures_____invoke_______true__1_: (a: number, b: number) => void;
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_destroy_closure: (a: number, b: number) => void;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
