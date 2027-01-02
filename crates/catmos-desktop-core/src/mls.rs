//! Unified desktop MLS + Labyrinth 1.1 manager (`Spec §6.3`, `D4`, `I8`, `I15`, `I16`, `ctl #2`).
//!
//! Wraps `catbird_mls::CatbirdMlsClient` directly on desktop with:
//! - OS Keyring key custody (`DesktopKeyStore`, falling back cleanly in headless unit tests)
//! - `reqwest` HTTP transport (`DesktopTransport`) preserving `Atproto-Space-Mac` and `Atproto-Space-Credential`
//! - Broadcast event invalidation (`DesktopChangeObserver` emitting [`crate::DesktopEvent::PlatformChange`])
//! - Strict `ctl #2` default-off gate (`<data_dir>/mls-opt-in/<sha256(normalized_did)>.enabled`):
//!   fresh sign-ins never open SQLite databases, upload KeyPackages, or probe PDS/DS endpoints
//!   until explicit user opt-in.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use catbird_mls::MLSError;
use catbird_mls::blob_crypto::decrypt_blob;
use catbird_mls::client::{
    CachedChannelArchiveToken, CatbirdMlsClient, CatbirdMlsClientConfig, ChannelArchiveFlushReport,
    ChannelArchiveIndexerConfig, ChannelD1QuarantineRecord, ChannelEraStateDto,
    ChannelHistoryVisibilityDto, ChannelNotificationMode, ChannelRosterLeaf, ChannelScrollbackPage,
    ChannelVerificationProgress, CreateInviteLinkInput, DeviceRevocationReport, InviteLinkInfo,
    InviteLinkModeDto, InviteLinkPreviewInfo, JoinRequestInfo, LabyrinthBackupStatus,
    LabyrinthRevocationOutcome, LeaveConversationOutcome, MailboxReadStateRecord,
    OtcInitiatedPairing, OtcInitiatedSession, OtcPairingCompletion, OtcPairingOffer,
    OtcPairingPollOutcome, OwnJoinRequestInfo, PaginatedRosterPage, ParsedInviteLinkDto,
    PartridgeV2GoldenVectorReport, PasskeyBundleView, PeerRepinProposalInfo, PendingOtcSessionInfo,
    PlatformChangeEvent, PlatformChangeObserver, PlatformHttpHeader, PlatformHttpRequest,
    PlatformHttpResponse, PlatformKeyStore, PlatformTransport, REQUIRED_LABYRINTH_OAUTH_SCOPES,
    RedeemInviteLinkResult, RegisteredDeviceInfo, ResolveJoinRequestResult,
    UploadedConversationAttachment, WitnessCrossCheckReport, account_did_hash_hex, invite_link,
    normalize_account_did, parse_invite_link_url, verify_partridge_v2_golden_vectors_json,
};
use catbird_mls::groups::lifecycle::MemberRole;
use catbird_mls::metadata::{
    ChannelPostPolicy, GroupMetadataV1, WorkspaceBinding, WorkspaceBindingStatus,
};
use catbird_mls::payload_types::{MLSAudioEmbed, MLSEmbedData, MLSImageEmbed, MLSMessagePayload};
use catbird_mls::workspaces::{
    CategoryRecordDto, ChannelAuthOutageState, ChannelReconciliationOutcome, ChannelRecordDto,
    CreateChannelInput, CreateWorkspaceInput, EnableChannelsInput, JoinChannelInput,
    JoinChannelOd1cInput, JoinedGroupWithoutChannels, MlsSessionRouting, PostPolicyRejectionRecord,
    SPACES_UNSUPPORTED_BY_PDS_MESSAGE, SessionIdentityContext, SetWorkspaceBindingResult,
    UpdateChannelCategoryInput, WorkspaceClient, WorkspaceDriftReport, WorkspaceHostTransport,
    WorkspaceSummary, guard_against_group_did_mls_enrollment, require_personal_mls_identity,
    resolve_mls_actor_identity,
};
use petrel::identity::{DidDocument, ServiceKind};
use petrel_core::{AtUri, Did, SpaceRef};
use petrel_spaces::{SigningKeyPair, did_document_url, sign_credential_request_minimal};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::broadcast;

use crate::channel_send_hold::LastCleanCheck;
use crate::events::DesktopEvent;
use crate::history_catch_up::{HISTORY_LOCKED_MESSAGE, HistoryCatchUp, HistoryPass};
use crate::native_keyring::KeyringAccess;
use crate::sync_gate::SyncGate;
use crate::types::{
    JoinWorkspaceInput, JoinWorkspaceResult, WorkspaceDiscoverySnapshot, WorkspaceHostIssue,
};

const KEYRING_SERVICE: &str = "blue.catbird.catmos.clean-slate";

enum KeyStoreBackend {
    OsKeyring(KeyringAccess),
    #[cfg(test)]
    InMemory(Mutex<HashMap<String, Vec<u8>>>),
    /// Reads and writes work, but the OS refuses deletes, as macOS can for an entry that a
    /// differently signed build created.
    #[cfg(test)]
    SimulatedDeleteRefused(Mutex<HashMap<String, Vec<u8>>>),
    #[cfg(test)]
    SimulatedUnavailable(&'static str),
    #[cfg(test)]
    SimulatedWriteUnavailable {
        map: Mutex<HashMap<String, Vec<u8>>>,
        reason: &'static str,
    },
}

pub struct DesktopKeyStore {
    backend: KeyStoreBackend,
    dpop_tokens: Mutex<HashMap<String, (String, i64)>>,
}

impl DesktopKeyStore {
    pub fn new_os_keyring() -> Self {
        Self::with_keyring(KeyringAccess::System)
    }

    fn with_keyring(access: KeyringAccess) -> Self {
        Self {
            backend: KeyStoreBackend::OsKeyring(access),
            dpop_tokens: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub fn new_in_memory() -> Self {
        Self {
            backend: KeyStoreBackend::InMemory(Mutex::new(HashMap::new())),
            dpop_tokens: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub fn new_simulated_unavailable(reason: &'static str) -> Self {
        Self {
            backend: KeyStoreBackend::SimulatedUnavailable(reason),
            dpop_tokens: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub fn new_simulated_write_unavailable(
        initial: HashMap<String, Vec<u8>>,
        reason: &'static str,
    ) -> Self {
        Self {
            backend: KeyStoreBackend::SimulatedWriteUnavailable {
                map: Mutex::new(initial),
                reason,
            },
            dpop_tokens: Mutex::new(HashMap::new()),
        }
    }

    fn read_secret(&self, label: &str) -> Result<Option<Vec<u8>>, MLSError> {
        match &self.backend {
            KeyStoreBackend::OsKeyring(access) => {
                let entry = access.entry(KEYRING_SERVICE, label).map_err(|e| {
                    MLSError::Internal(format!(
                        "OS keyring unavailable while opening `{label}`: {e}"
                    ))
                })?;
                match entry.get_password() {
                    Ok(b64) => {
                        let decoded = BASE64_STANDARD.decode(b64.trim()).map_err(|e| {
                            MLSError::Internal(format!("decode keyring secret `{label}`: {e}"))
                        })?;
                        Ok(Some(decoded))
                    }
                    Err(keyring::Error::NoEntry) => Ok(None),
                    Err(e) => Err(MLSError::Internal(format!(
                        "OS keyring read failed for `{label}` (refusing ephemeral fallback): {e}"
                    ))),
                }
            }
            #[cfg(test)]
            KeyStoreBackend::InMemory(map) | KeyStoreBackend::SimulatedDeleteRefused(map) => {
                let guard = map
                    .lock()
                    .map_err(|_| MLSError::Internal("keystore mutex poisoned".to_string()))?;
                Ok(guard.get(label).cloned())
            }
            #[cfg(test)]
            KeyStoreBackend::SimulatedUnavailable(reason) => Err(MLSError::Internal(format!(
                "OS keyring read failed for `{label}` (refusing ephemeral fallback): {reason}"
            ))),
            #[cfg(test)]
            KeyStoreBackend::SimulatedWriteUnavailable { map, .. } => {
                let guard = map
                    .lock()
                    .map_err(|_| MLSError::Internal("keystore mutex poisoned".to_string()))?;
                Ok(guard.get(label).cloned())
            }
        }
    }

    fn write_secret(&self, label: &str, bytes: &[u8]) -> Result<(), MLSError> {
        match &self.backend {
            KeyStoreBackend::OsKeyring(access) => {
                let entry = access.entry(KEYRING_SERVICE, label).map_err(|e| {
                    MLSError::Internal(format!(
                        "OS keyring unavailable while opening `{label}`: {e}"
                    ))
                })?;
                let encoded = BASE64_STANDARD.encode(bytes);
                entry.set_password(&encoded).map_err(|e| {
                    MLSError::Internal(format!(
                        "OS keyring write failed for `{label}` (refusing ephemeral fallback): {e}"
                    ))
                })
            }
            #[cfg(test)]
            KeyStoreBackend::InMemory(map) | KeyStoreBackend::SimulatedDeleteRefused(map) => {
                let mut guard = map
                    .lock()
                    .map_err(|_| MLSError::Internal("keystore mutex poisoned".to_string()))?;
                guard.insert(label.to_string(), bytes.to_vec());
                Ok(())
            }
            #[cfg(test)]
            KeyStoreBackend::SimulatedUnavailable(reason)
            | KeyStoreBackend::SimulatedWriteUnavailable { reason, .. } => {
                Err(MLSError::Internal(format!(
                    "OS keyring write failed for `{label}` (refusing ephemeral fallback): {reason}"
                )))
            }
        }
    }

    fn delete_secret(&self, label: &str) -> Result<(), MLSError> {
        match &self.backend {
            KeyStoreBackend::OsKeyring(access) => {
                let entry = access.entry(KEYRING_SERVICE, label).map_err(|e| {
                    MLSError::Internal(format!(
                        "OS keyring unavailable while deleting `{label}`: {e}"
                    ))
                })?;
                match entry.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                    Err(e) => Err(MLSError::Internal(format!(
                        "OS keyring delete failed for `{label}`: {e}"
                    ))),
                }
            }
            #[cfg(test)]
            KeyStoreBackend::InMemory(map) => {
                let mut guard = map
                    .lock()
                    .map_err(|_| MLSError::Internal("keystore mutex poisoned".to_string()))?;
                guard.remove(label);
                Ok(())
            }
            #[cfg(test)]
            KeyStoreBackend::SimulatedDeleteRefused(_) => Err(MLSError::Internal(format!(
                "OS keyring delete failed for `{label}`: refused"
            ))),
            #[cfg(test)]
            KeyStoreBackend::SimulatedUnavailable(reason)
            | KeyStoreBackend::SimulatedWriteUnavailable { reason, .. } => Err(MLSError::Internal(
                format!("OS keyring delete failed for `{label}`: {reason}"),
            )),
        }
    }

    /// Replaces `db-key:<did_hash>` and tries to delete `sig:mls-signer:<did_hash>`
    /// for a one-time v1→v3 clean-slate reset. Fails closed before any files are
    /// deleted if the OS keyring is locked or unwritable, and never touches OAuth
    /// keyring entries under service `"catmos"`.
    pub(crate) fn replace_keys_for_clean_slate_reset(
        &self,
        account_did_hash: &str,
    ) -> Result<(), MLSError> {
        let mut fresh = vec![0u8; 32];
        getrandom::fill(&mut fresh)
            .map_err(|e| MLSError::Internal(format!("generate 32-byte DB key: {e}")))?;
        self.write_secret(&format!("db-key:{account_did_hash}"), &fresh)?;
        // The DB key has changed, so the caller must go on to remove the old database even if the
        // OS refuses this delete. Enrolling again overwrites the leftover signer entry.
        if let Err(err) = self.delete_secret(&format!("sig:mls-signer:{account_did_hash}")) {
            tracing::warn!("Could not delete the old chat signer entry: {err}");
        }
        if let Ok(mut dpop) = self.dpop_tokens.lock() {
            dpop.remove(account_did_hash);
        }
        Ok(())
    }
}

impl PlatformKeyStore for DesktopKeyStore {
    fn load_or_create_db_key(&self, account_did_hash: String) -> Result<Vec<u8>, MLSError> {
        let label = format!("db-key:{account_did_hash}");
        if let Some(existing) = self.read_secret(&label)?
            && existing.len() == 32
        {
            return Ok(existing);
        }
        let mut fresh = vec![0u8; 32];
        getrandom::fill(&mut fresh)
            .map_err(|e| MLSError::Internal(format!("generate 32-byte DB key: {e}")))?;
        self.write_secret(&label, &fresh)?;
        Ok(fresh)
    }

    fn load_signature_keypair(&self, key_id: String) -> Result<Option<Vec<u8>>, MLSError> {
        self.read_secret(&format!("sig:{key_id}"))
    }

    fn store_signature_keypair(
        &self,
        key_id: String,
        keypair_bytes: Vec<u8>,
    ) -> Result<(), MLSError> {
        self.write_secret(&format!("sig:{key_id}"), &keypair_bytes)
    }

    fn delete_account_keys(&self, account_did_hash: String) -> Result<(), MLSError> {
        self.delete_secret(&format!("db-key:{account_did_hash}"))?;
        self.delete_secret(&format!("sig:mls-signer:{account_did_hash}"))?;
        if let Ok(mut dpop) = self.dpop_tokens.lock() {
            dpop.remove(&account_did_hash);
        }
        Ok(())
    }

    fn load_cached_chat_dpop_token(
        &self,
        account_did_hash: String,
    ) -> Result<Option<String>, MLSError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let guard = self
            .dpop_tokens
            .lock()
            .map_err(|_| MLSError::Internal("dpop mutex poisoned".to_string()))?;
        Ok(guard.get(&account_did_hash).and_then(|(tok, exp)| {
            if *exp > now_ms {
                Some(tok.clone())
            } else {
                None
            }
        }))
    }

    fn store_cached_chat_dpop_token(
        &self,
        account_did_hash: String,
        token: String,
        expires_at_ms: i64,
    ) -> Result<(), MLSError> {
        let mut guard = self
            .dpop_tokens
            .lock()
            .map_err(|_| MLSError::Internal("dpop mutex poisoned".to_string()))?;
        guard.insert(account_did_hash, (token, expires_at_ms));
        Ok(())
    }
}

#[cfg(test)]
type SpaceRecordKey = (String, String, String);

#[cfg(test)]
fn percent_decode_query_param(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn origin_key(url_str: &str) -> Option<(String, String, Option<u16>)> {
    let parsed = reqwest::Url::parse(url_str).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    Some((
        parsed.scheme().to_ascii_lowercase(),
        host,
        parsed.port_or_known_default(),
    ))
}

fn extract_xrpc_nsid(url_str: &str) -> Option<String> {
    let path_part = url_str.split('?').next().unwrap_or(url_str);
    let (_, nsid) = path_part.rsplit_once("/xrpc/")?;
    let trimmed = nsid.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
fn store_seq_hash(space: &str, col: &str, rkey: &str, val: Option<&serde_json::Value>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    space.hash(&mut h);
    col.hash(&mut h);
    rkey.hash(&mut h);
    if let Some(v) = val {
        v.to_string().hash(&mut h);
    }
    h.finish()
}

const PERSONAL_SPACE_READ_METHODS: &[&str] = &[
    "com.atproto.space.getRecord",
    "com.atproto.space.listRecords",
    "com.atproto.space.listRepoOps",
    "com.atproto.space.getRepo",
    "com.atproto.space.getLatestCommit",
    "com.atproto.space.getBlob",
    "com.atproto.space.getSpace",
    "com.atproto.space.listWriters",
];

fn validate_direct_pds_endpoint(pds_url: &str) -> Result<reqwest::Url, MLSError> {
    let parsed = reqwest::Url::parse(pds_url)
        .map_err(|e| MLSError::invalid_input(format!("invalid personal Space PDS URL: {e}")))?;
    let scheme = parsed.scheme();
    let host = parsed
        .host_str()
        .ok_or_else(|| MLSError::invalid_input("personal Space PDS URL missing host"))?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1");
    let scheme_ok = scheme == "https" || (cfg!(test) && scheme == "http" && is_loopback);
    if !scheme_ok
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(MLSError::invalid_input(
            "Invalid personal Space PDS endpoint",
        ));
    }
    Ok(parsed)
}

pub(crate) fn personal_space_read_url(
    request: &PlatformHttpRequest,
    account_did: &str,
    session_origin: &str,
    pds_url: &str,
) -> Result<String, MLSError> {
    if !request.method.eq_ignore_ascii_case("GET") {
        return Err(MLSError::invalid_input(
            "Personal Space read does not match the signed-in account",
        ));
    }
    let source = reqwest::Url::parse(&request.url).map_err(|_| {
        MLSError::invalid_input("Personal Space read does not match the signed-in account")
    })?;
    let nsid = extract_xrpc_nsid(&request.url).ok_or_else(|| {
        MLSError::invalid_input("Personal Space read does not match the signed-in account")
    })?;
    let audience = request
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("atproto-space-audience"))
        .map(|h| h.value.as_str());
    let query = source.query();
    if origin_key(&request.url) != origin_key(session_origin)
        || !PERSONAL_SPACE_READ_METHODS.contains(&nsid.as_str())
        || audience != Some(account_did)
        || query.is_none()
    {
        return Err(MLSError::invalid_input(
            "Personal Space read does not match the signed-in account",
        ));
    }
    let pds = validate_direct_pds_endpoint(pds_url)?;
    let mut target = format!("{}/xrpc/{nsid}", pds.as_str().trim_end_matches('/'));
    if let Some(q) = query {
        target.push('?');
        target.push_str(q);
    }
    Ok(target)
}

/// D1-safe fallback URL for `com.atproto.identity.resolveDid` when the account's
/// PDS (e.g. Swan) does not expose `resolveDid` (returns 404/501).
///
/// Strictly restricted to `home_ds_did` (which the client already contacts
/// directly for MLS delivery RPCs); foreign `did:web:*` sequencers ALWAYS return
/// `None` so Space interest is never leaked to a foreign host.
pub(crate) fn home_ds_resolve_did_fallback_url(
    request: &PlatformHttpRequest,
    pds_endpoint: &str,
    home_ds_endpoint: &str,
    home_ds_did: &str,
) -> Option<String> {
    if !request.method.eq_ignore_ascii_case("GET") {
        return None;
    }
    if origin_key(&request.url) != origin_key(pds_endpoint) {
        return None;
    }
    if extract_xrpc_nsid(&request.url).as_deref() != Some("com.atproto.identity.resolveDid") {
        return None;
    }
    if !home_ds_did.starts_with("did:web:") {
        return None;
    }
    let parsed = reqwest::Url::parse(&request.url).ok()?;
    let requested_did = parsed
        .query_pairs()
        .find(|(k, _)| k == "did")
        .map(|(_, v)| v.into_owned())?;
    if requested_did.trim() != home_ds_did {
        return None;
    }
    let endpoint = validate_direct_pds_endpoint(home_ds_endpoint).ok()?;
    Some(format!(
        "{}/.well-known/did.json",
        endpoint.as_str().trim_end_matches('/')
    ))
}

async fn resolve_did_pds_endpoint(client: &reqwest::Client, did: &str) -> Result<String, MLSError> {
    let did = Did::parse(did)
        .map_err(|e| MLSError::invalid_input(format!("invalid DID for PDS lookup: {e}")))?;
    let directory = url::Url::parse("https://plc.directory").expect("valid PLC directory URL");
    let url = did_document_url(&did, &directory, false)
        .map_err(|e| MLSError::invalid_input(format!("unsupported DID for PDS lookup: {e}")))?;
    let mut resp = client.get(url).send().await.map_err(|e| {
        MLSError::Internal(format!(
            "resolve DID document for {did}: {}",
            format_reqwest_error(&e)
        ))
    })?;
    if !resp.status().is_success() {
        return Err(MLSError::Internal(format!(
            "resolve DID document for {did} returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        MLSError::Internal(format!(
            "read DID document for {did}: {}",
            format_reqwest_error(&e)
        ))
    })? {
        if body.len() + chunk.len() > 256 * 1024 {
            return Err(MLSError::Internal("DID document exceeds 256 KiB".into()));
        }
        body.extend_from_slice(&chunk);
    }
    let doc: DidDocument = serde_json::from_slice(&body)
        .map_err(|e| MLSError::Internal(format!("parse DID document for {did}: {e}")))?;
    if doc.id != did {
        return Err(MLSError::invalid_input("DID document subject mismatch"));
    }
    doc.validated_service_endpoint_with_development(ServiceKind::Pds, cfg!(test))
        .map_err(|e| MLSError::invalid_input(format!("invalid PDS for {did}: {e}")))?
        .map(|url| url.to_string())
        .ok_or_else(|| MLSError::invalid_input(format!("DID document for {did} missing PDS")))
}

/// Persistent multi-threaded Tokio runtime dedicated to `DesktopTransport`'s
/// `reqwest::Client` pools.
///
/// Driving a shared `reqwest::Client` on ephemeral per-request runtimes kills
/// Hyper's background HTTP/2 / keep-alive connection drivers as soon as the
/// first request finishes, causing subsequent pooled requests to the same host
/// to fail immediately with `error sending request for url (...)`. Keeping one
/// process-global runtime avoids both dead pooled connections and Tokio's
/// drop-in-async-context panic.
fn desktop_http_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("catmos-http")
            .enable_all()
            .build()
            .expect("build persistent DesktopTransport HTTP runtime")
    })
}

fn format_reqwest_error(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        let msg = cause.to_string();
        if parts.last().map(|prev| prev != &msg).unwrap_or(true) {
            parts.push(msg);
        }
        source = cause.source();
    }
    parts.join(": ")
}

pub(crate) type AuthFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send + 'a>>;

/// Signs requests for the signed-in account. The app supplies its OAuth
/// session; tests supply a fixture.
pub(crate) trait AccountAuth: Send + Sync {
    /// A token the account's server mints for one method of one service.
    fn service_token<'a>(&'a self, audience: &'a str, method: &'a str) -> AuthFuture<'a, String>;

    /// Sends an XRPC call to the account's own server with its credentials and
    /// returns the response as received, error statuses included.
    fn pds_exchange<'a>(
        &'a self,
        request: &'a PlatformHttpRequest,
    ) -> AuthFuture<'a, PlatformHttpResponse>;
}

async fn platform_response(resp: reqwest::Response) -> Result<PlatformHttpResponse, MLSError> {
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str().ok().map(|val| PlatformHttpHeader {
                name: k.as_str().to_string(),
                value: val.to_string(),
            })
        })
        .collect();
    let body = resp
        .bytes()
        .await
        .map_err(|e| MLSError::Internal(format!("read HTTP body: {}", format_reqwest_error(&e))))?
        .to_vec();
    Ok(PlatformHttpResponse {
        status,
        headers,
        body,
    })
}

struct WarmSendServiceAuth {
    account_did: Option<String>,
    audience: String,
    auth_ptr: usize,
    token: String,
    minted_at: std::time::Instant,
}

pub struct DesktopTransport {
    client: reqwest::Client,
    direct_client: reqwest::Client,
    account_auth: RwLock<Option<Arc<dyn AccountAuth>>>,
    account_did: RwLock<Option<String>>,
    resolved_pds_cache: RwLock<HashMap<String, String>>,
    pds_endpoint: RwLock<String>,
    home_ds_endpoint: RwLock<String>,
    home_ds_did: RwLock<String>,
    #[cfg(test)]
    offline_pds_spaces_override: RwLock<Option<bool>>,
    #[cfg(test)]
    offline_space_records: Mutex<std::collections::BTreeMap<SpaceRecordKey, serde_json::Value>>,
    warm_send_auth: Arc<Mutex<Option<WarmSendServiceAuth>>>,
    warming_send_auth: Arc<std::sync::atomic::AtomicBool>,
    realtime_shutdown: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
}

impl DesktopTransport {
    #[allow(clippy::new_without_default)]
    pub fn new(#[cfg(test)] offline_pds_spaces_override: Option<bool>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .pool_idle_timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let direct_client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .pool_idle_timeout(std::time::Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            direct_client,
            account_auth: RwLock::new(None),
            account_did: RwLock::new(None),
            resolved_pds_cache: RwLock::new(HashMap::new()),
            pds_endpoint: RwLock::new(String::new()),
            home_ds_endpoint: RwLock::new("https://chat.catbird.blue".to_string()),
            home_ds_did: RwLock::new("did:web:chat.catbird.blue".to_string()),
            #[cfg(test)]
            offline_pds_spaces_override: RwLock::new(offline_pds_spaces_override),
            #[cfg(test)]
            offline_space_records: Mutex::new(std::collections::BTreeMap::new()),
            warm_send_auth: Arc::new(Mutex::new(None)),
            warming_send_auth: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            realtime_shutdown: Mutex::new(None),
        }
    }

    pub fn register_realtime_shutdown(&self, tx: tokio::sync::watch::Sender<bool>) {
        if let Ok(mut guard) = self.realtime_shutdown.lock()
            && let Some(prev) = guard.replace(tx)
        {
            let _ = prev.send(true);
        }
    }

    pub fn clear_realtime_shutdown(&self, owner: &tokio::sync::watch::Sender<bool>) {
        if let Ok(mut guard) = self.realtime_shutdown.lock()
            && guard.as_ref().is_some_and(|cur| cur.same_channel(owner))
        {
            *guard = None;
        }
    }

    pub fn clear_warm_send_auth(&self) {
        if let Ok(mut guard) = self.warm_send_auth.lock() {
            *guard = None;
        }
    }

    /// Pre-warm a bounded 1-slot, single-use (`<40s` max age, never reused — `ENFORCE_JTI=true`
    /// compliant) `getServiceAuth(lxm="blue.catbird.chat.sendMessage")` token (`WP-4`).
    pub async fn warm_send_service_auth_async(&self) -> Result<bool, String> {
        use std::sync::atomic::Ordering;
        #[cfg(test)]
        if self
            .offline_pds_spaces_override
            .read()
            .ok()
            .and_then(|g| *g)
            .is_some()
        {
            return Ok(false);
        }
        let Some(auth) = self.account_auth.read().ok().and_then(|g| g.clone()) else {
            return Ok(false);
        };
        let account_did = self.account_did.read().ok().and_then(|g| g.clone());
        let home_ds_did = self
            .home_ds_did
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "did:web:chat.catbird.blue".to_string());
        let audience = format!("{home_ds_did}#{}", crate::auth::DELIVERY_SERVICE_ID);
        let auth_ptr = Arc::as_ptr(&auth) as *const () as usize;

        if let Ok(guard) = self.warm_send_auth.lock()
            && let Some(existing) = guard.as_ref()
            && existing.account_did == account_did
            && existing.audience == audience
            && existing.auth_ptr == auth_ptr
            && existing.minted_at.elapsed() < std::time::Duration::from_secs(30)
        {
            return Ok(true);
        }
        if self.warming_send_auth.swap(true, Ordering::AcqRel) {
            return Ok(false);
        }
        struct ResetWarming<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for ResetWarming<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _guard = ResetWarming(&self.warming_send_auth);

        let minted_at = std::time::Instant::now();
        let token = auth
            .service_token(&audience, "blue.catbird.chat.sendMessage")
            .await?;
        let cur_auth_ptr = self
            .account_auth
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|a| Arc::as_ptr(a) as *const () as usize));
        let cur_did = self.account_did.read().ok().and_then(|g| g.clone());
        let cur_ds_did = self
            .home_ds_did
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "did:web:chat.catbird.blue".to_string());
        let cur_audience = format!("{cur_ds_did}#{}", crate::auth::DELIVERY_SERVICE_ID);
        if cur_auth_ptr != Some(auth_ptr) || cur_did != account_did || cur_audience != audience {
            return Ok(false);
        }
        if let Ok(mut guard) = self.warm_send_auth.lock() {
            *guard = Some(WarmSendServiceAuth {
                account_did,
                audience,
                auth_ptr,
                token,
                minted_at,
            });
        }
        Ok(true)
    }

    pub fn configure_endpoints(
        &self,
        pds_endpoint: &str,
        home_ds_endpoint: &str,
        home_ds_did: &str,
    ) {
        self.clear_warm_send_auth();
        if let Ok(mut g) = self.pds_endpoint.write() {
            *g = pds_endpoint.trim_end_matches('/').to_string();
        }
        if let Ok(mut g) = self.home_ds_endpoint.write() {
            *g = home_ds_endpoint.trim_end_matches('/').to_string();
        }
        if let Ok(mut g) = self.home_ds_did.write() {
            *g = home_ds_did
                .split('#')
                .next()
                .unwrap_or(home_ds_did)
                .to_string();
        }
    }

    pub(crate) fn set_pds_endpoint(&self, pds_endpoint: &str) {
        self.clear_warm_send_auth();
        if let Ok(mut g) = self.pds_endpoint.write() {
            *g = pds_endpoint.trim_end_matches('/').to_string();
        }
    }

    pub(crate) fn pds_endpoint(&self) -> String {
        self.pds_endpoint
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Installs or removes the signed-in account's request signer.
    pub(crate) fn set_account_auth(&self, auth: Option<Arc<dyn AccountAuth>>) {
        self.clear_warm_send_auth();
        if let Ok(mut guard) = self.account_auth.write() {
            *guard = auth;
        }
    }

    pub fn set_account_did(&self, did: Option<String>) {
        self.clear_warm_send_auth();
        if let Ok(mut guard) = self.account_did.write() {
            *guard = did.map(|d| d.split('#').next().unwrap_or(&d).to_string());
        }
    }

    #[cfg(test)]
    pub(crate) fn set_resolved_pds_for_testing(&self, did: &str, pds_url: &str) {
        if let Ok(mut cache) = self.resolved_pds_cache.write() {
            cache.insert(did.to_string(), pds_url.to_string());
        }
    }

    #[cfg(test)]
    pub fn set_offline_pds_spaces_override(&self, value: Option<bool>) {
        if let Ok(mut guard) = self.offline_pds_spaces_override.write() {
            *guard = value;
        }
    }

    #[cfg(test)]
    fn handle_offline_xrpc(
        &self,
        supports: bool,
        request: &PlatformHttpRequest,
    ) -> Result<PlatformHttpResponse, MLSError> {
        // A server without Spaces still answers ordinary record requests.
        if !supports && request.url.contains("/xrpc/com.atproto.space.") {
            return Ok(PlatformHttpResponse {
                status: 501,
                headers: Vec::new(),
                body: b"{\"error\":\"XRPCNotSupported\"}".to_vec(),
            });
        }

        let (path_part, query_opt) = match request.url.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (request.url.as_str(), None),
        };
        let nsid = path_part
            .rsplit_once("/xrpc/")
            .map(|(_, n)| n)
            .unwrap_or("");

        match nsid {
            "com.atproto.space.getSpace" if query_opt.is_none() => Ok(PlatformHttpResponse {
                status: 401,
                headers: Vec::new(),
                body: b"{\"error\":\"AuthMissing\"}".to_vec(),
            }),
            "com.atproto.space.getSpace" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"uri\":\"at://did:plc:mock/blue.catbird.partridge.mailbox/self\"}".to_vec(),
            }),
            "com.atproto.space.createSpace" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"uri\":\"at://did:plc:mock/blue.catbird.partridge.mailbox/self\"}".to_vec(),
            }),
            "com.atproto.space.putRecord" => {
                let parsed: serde_json::Value = serde_json::from_slice(
                    request.body.as_deref().unwrap_or(b"{}"),
                )
                .map_err(|e| MLSError::Internal(format!("offline putRecord JSON: {e}")))?;
                let space = parsed
                    .get("space")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let col = parsed
                    .get("collection")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let rkey = parsed
                    .get("rkey")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let cid = format!(
                    "bafyreiofflineput{:016x}",
                    store_seq_hash(&space, &col, &rkey, parsed.get("record"))
                );
                if let Some(rec) = parsed.get("record") {
                    let mut store = self.offline_space_records.lock().map_err(|_| {
                        MLSError::Internal("offline space store poisoned".to_string())
                    })?;
                    store.insert((space.clone(), col.clone(), rkey.clone()), rec.clone());
                }
                let body = serde_json::to_vec(&serde_json::json!({
                    "uri": format!("{space}/{col}/{rkey}"),
                    "cid": cid,
                }))
                .map_err(|e| MLSError::Internal(format!("offline putRecord resp: {e}")))?;
                Ok(PlatformHttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body,
                })
            }
            "com.atproto.space.getRecord" => {
                let mut space = String::new();
                let mut col = String::new();
                let mut rkey = String::new();
                if let Some(q) = query_opt {
                    for pair in q.split('&').filter(|s| !s.is_empty()) {
                        if let Some((k, v)) = pair.split_once('=') {
                            let dk = percent_decode_query_param(k);
                            let dv = percent_decode_query_param(v);
                            match dk.as_str() {
                                "space" => space = dv,
                                "collection" => col = dv,
                                "rkey" => rkey = dv,
                                _ => {}
                            }
                        }
                    }
                }
                let store = self
                    .offline_space_records
                    .lock()
                    .map_err(|_| MLSError::Internal("offline space store poisoned".to_string()))?;
                if let Some(val) = store.get(&(space.clone(), col.clone(), rkey.clone())) {
                    let cid = format!(
                        "bafyreiofflineput{:016x}",
                        store_seq_hash(&space, &col, &rkey, Some(val))
                    );
                    let body = serde_json::to_vec(&serde_json::json!({
                        "uri": format!("{space}/{col}/{rkey}"),
                        "cid": cid,
                        "value": val,
                    }))
                    .map_err(|e| MLSError::Internal(format!("offline getRecord JSON: {e}")))?;
                    Ok(PlatformHttpResponse {
                        status: 200,
                        headers: Vec::new(),
                        body,
                    })
                } else {
                    Ok(PlatformHttpResponse {
                        status: 404,
                        headers: Vec::new(),
                        body: b"{\"error\":\"RecordNotFound\"}".to_vec(),
                    })
                }
            }
            "com.atproto.space.applyWrites" => {
                let parsed: serde_json::Value = serde_json::from_slice(
                    request.body.as_deref().unwrap_or(b"{}"),
                )
                .map_err(|e| MLSError::Internal(format!("offline applyWrites JSON: {e}")))?;
                let space = parsed
                    .get("space")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                if let Some(writes) = parsed.get("writes").and_then(|v| v.as_array()) {
                    let mut store = self.offline_space_records.lock().map_err(|_| {
                        MLSError::Internal("offline space store poisoned".to_string())
                    })?;
                    for w in writes {
                        let op = w.get("$type").and_then(|v| v.as_str()).unwrap_or_default();
                        let col = w
                            .get("collection")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        let rkey = w
                            .get("rkey")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        if op.ends_with("#delete") {
                            store.remove(&(space.clone(), col, rkey));
                        } else if let Some(val) = w.get("value") {
                            store.insert((space.clone(), col, rkey), val.clone());
                        }
                    }
                }
                Ok(PlatformHttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: b"{\"results\":[]}".to_vec(),
                })
            }
            "com.atproto.space.listRecords" => {
                let mut space = String::new();
                let mut collection = String::new();
                if let Some(q) = query_opt {
                    for pair in q.split('&').filter(|s| !s.is_empty()) {
                        if let Some((k, v)) = pair.split_once('=') {
                            let dk = percent_decode_query_param(k);
                            let dv = percent_decode_query_param(v);
                            if dk == "space" {
                                space = dv;
                            } else if dk == "collection" {
                                collection = dv;
                            }
                        }
                    }
                }
                let store = self
                    .offline_space_records
                    .lock()
                    .map_err(|_| MLSError::Internal("offline space store poisoned".to_string()))?;
                let records: Vec<serde_json::Value> = store
                    .iter()
                    .filter(|((s, c, _), _)| s == &space && c == &collection)
                    .map(|((_, c, rkey), val)| {
                        serde_json::json!({
                            "uri": format!("{space}/{c}/{rkey}"),
                            "cid": "bafyreiofflinetest00000000000000000000000000000000000000000",
                            "value": val,
                        })
                    })
                    .collect();
                let body = serde_json::to_vec(&serde_json::json!({ "records": records }))
                    .map_err(|e| MLSError::Internal(format!("offline listRecords JSON: {e}")))?;
                Ok(PlatformHttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body,
                })
            }
            "com.atproto.repo.createRecord" | "com.atproto.repo.putRecord" => {
                Ok(PlatformHttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: b"{\"uri\":\"at://did:plc:mock/blue.catbird.chat.device/self\",\"cid\":\"bafyreimock\"}".to_vec(),
                })
            }
            "com.atproto.space.deleteSpace"
            | "com.atproto.space.deleteRecord"
            | "blue.catbird.partridge.deleteAccountData"
            | "blue.catbird.chat.deleteChatDevice"
            | "com.atproto.repo.deleteRecord" => {
                if nsid == "com.atproto.space.deleteSpace" {
                    if let Ok(mut store) = self.offline_space_records.lock() {
                        store.clear();
                    }
                } else if nsid == "com.atproto.space.deleteRecord"
                    && let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(
                        request.body.as_deref().unwrap_or(b"{}"),
                    )
                {
                    let space = parsed["space"].as_str().unwrap_or_default().to_string();
                    let col = parsed["collection"].as_str().unwrap_or_default().to_string();
                    let rkey = parsed["rkey"].as_str().unwrap_or_default().to_string();
                    if let Ok(mut store) = self.offline_space_records.lock() {
                        store.remove(&(space, col, rkey));
                    }
                }
                Ok(PlatformHttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: b"{}".to_vec(),
                })
            }
            "com.atproto.space.listSpaces" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"spaces\":[]}".to_vec(),
            }),
            "com.atproto.repo.listRecords" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"records\":[]}".to_vec(),
            }),
            "blue.catbird.chat.enrollDevice" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"authGeneration\":1,\"device\":{\"authGeneration\":1}}".to_vec(),
            }),
            "blue.catbird.chat.publishDirectRequestKeys"
            | "blue.catbird.chat.replenishKeyPackages" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"accepted\":true}".to_vec(),
            }),
            _ => Ok(PlatformHttpResponse {
                status: 404,
                headers: Vec::new(),
                body: b"{\"error\":\"NotFound\"}".to_vec(),
            }),
        }
    }
}

impl PlatformTransport for DesktopTransport {
    fn execute_http(&self, request: PlatformHttpRequest) -> Result<PlatformHttpResponse, MLSError> {
        #[cfg(test)]
        if let Ok(guard) = self.offline_pds_spaces_override.read()
            && let Some(supports) = *guard
        {
            return self.handle_offline_xrpc(supports, &request);
        }

        let client = self.client.clone();
        let direct_client = self.direct_client.clone();
        let account_auth = self.account_auth.read().ok().and_then(|g| g.clone());
        let account_did = self.account_did.read().ok().and_then(|g| g.clone());
        let account_did_for_auth = account_did.clone();
        let warm_send_auth = self.warm_send_auth.clone();
        let cached_pds = account_did.as_ref().and_then(|did| {
            self.resolved_pds_cache
                .read()
                .ok()
                .and_then(|cache| cache.get(did).cloned())
        });
        let pds_endpoint = self
            .pds_endpoint
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let home_ds_endpoint = self
            .home_ds_endpoint
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "https://chat.catbird.blue".to_string());
        let home_ds_did = self
            .home_ds_did
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "did:web:chat.catbird.blue".to_string());

        let is_space_credential_read = request.headers.iter().any(|h| {
            h.name.eq_ignore_ascii_case("authorization")
                && h.value.starts_with("Atproto-Space-Credential ")
        });
        let home_ds_did_fallback_url = home_ds_resolve_did_fallback_url(
            &request,
            &pds_endpoint,
            &home_ds_endpoint,
            &home_ds_did,
        );

        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        desktop_http_runtime().spawn(async move {
            let outcome: Result<(PlatformHttpResponse, Option<(String, String)>), MLSError> =
                async move {
                    let method =
                        reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|e| {
                            MLSError::invalid_input(format!("invalid HTTP method: {e}"))
                        })?;

                    // Personal Space reads carry `Atproto-Space-Credential` + RFC 9421 proof of
                    // possession headers that the BFF gateway strips, so route them directly to
                    // the signed-in account's resolved PDS (matching iOS PetrelPlatformTransport).
                    let mut resolved_pds_update: Option<(String, String)> = None;
                    let (effective_client, target_url) = if is_space_credential_read {
                        let did = account_did.ok_or_else(|| {
                            MLSError::invalid_input(
                                "Personal Space read requires an authenticated account DID",
                            )
                        })?;
                        let resolved_pds = match cached_pds {
                            Some(pds) => pds,
                            None => {
                                let pds = resolve_did_pds_endpoint(&direct_client, &did).await?;
                                resolved_pds_update = Some((did.clone(), pds.clone()));
                                pds
                            }
                        };
                        let direct_url =
                            personal_space_read_url(&request, &did, &pds_endpoint, &resolved_pds)?;
                        (&direct_client, direct_url)
                    } else {
                        (&client, request.url.clone())
                    };

                    let has_auth = request
                        .headers
                        .iter()
                        .any(|h| h.name.eq_ignore_ascii_case("authorization"));
                    let req_origin = origin_key(&request.url);
                    let xrpc_nsid = extract_xrpc_nsid(&request.url);
                    let delivery_method = xrpc_nsid.clone().filter(|nsid| {
                        req_origin.is_some()
                            && req_origin == origin_key(&home_ds_endpoint)
                            && (nsid.starts_with("blue.catbird.chat.")
                                || nsid.starts_with("blue.catbird.partridge."))
                    });
                    let account_auth = account_auth.filter(|_| !has_auth);

                    // Calls to the account's own server go through its OAuth session, which
                    // signs each one with the session's DPoP key and keeps the token fresh.
                    let own_server_call = delivery_method.is_none()
                        && xrpc_nsid.is_some()
                        && req_origin.is_some()
                        && req_origin == origin_key(&pds_endpoint);
                    let response = match account_auth {
                        Some(auth) if own_server_call => {
                            auth.pds_exchange(&request).await.map_err(|e| {
                                MLSError::Internal(format!("HTTP transport failed: {e}"))
                            })?
                        }
                        account_auth => {
                            let mut builder = effective_client.request(method, &target_url);
                            for h in &request.headers {
                                builder = builder.header(&h.name, &h.value);
                            }
                            if let (Some(auth), Some(nsid)) = (account_auth, delivery_method) {
                                // The delivery service accepts only a token the account's
                                // server minted for this one method. There is no fallback.
                                let audience =
                                    format!("{home_ds_did}#{}", crate::auth::DELIVERY_SERVICE_ID);
                                let warm_jwt = if nsid == "blue.catbird.chat.sendMessage" {
                                    warm_send_auth
                                        .lock()
                                        .ok()
                                        .and_then(|mut g| g.take())
                                        .filter(|w| {
                                            w.account_did == account_did_for_auth
                                                && w.audience == audience
                                                && w.auth_ptr
                                                    == Arc::as_ptr(&auth) as *const () as usize
                                                && w.minted_at.elapsed()
                                                    < std::time::Duration::from_secs(40)
                                        })
                                        .map(|w| w.token)
                                } else {
                                    None
                                };
                                let service_jwt = match warm_jwt {
                                    Some(jwt) => jwt,
                                    None => {
                                        auth.service_token(&audience, &nsid).await.map_err(|e| {
                                            MLSError::Internal(format!(
                                                "mint getServiceAuth `{nsid}` failed: {e}"
                                            ))
                                        })?
                                    }
                                };
                                builder = builder.bearer_auth(service_jwt);
                            }
                            if let Some(body) = request.body {
                                builder = builder.body(body);
                            }
                            let resp = builder.send().await.map_err(|e| {
                                MLSError::Internal(format!(
                                    "HTTP transport failed: {}",
                                    format_reqwest_error(&e)
                                ))
                            })?;
                            platform_response(resp).await?
                        }
                    };

                    if matches!(response.status, 404 | 501)
                        && let Some(fallback_url) = home_ds_did_fallback_url
                        && let Ok(fb_resp) = direct_client.get(&fallback_url).send().await
                        && fb_resp.status().is_success()
                        && let Ok(fallback) = platform_response(fb_resp).await
                    {
                        let id_matches =
                            serde_json::from_slice::<serde_json::Value>(&fallback.body)
                                .ok()
                                .and_then(|v| {
                                    v.get("id")
                                        .and_then(|id| id.as_str())
                                        .map(|id| id == home_ds_did)
                                })
                                .unwrap_or(false);
                        if id_matches {
                            return Ok((fallback, resolved_pds_update));
                        }
                    }
                    Ok((response, resolved_pds_update))
                }
                .await;
            let _ = tx.send(outcome);
        });
        let (response, resolved_pds_update) = rx
            .recv()
            .map_err(|_| MLSError::Internal("HTTP transport worker panicked".to_string()))??;
        if let Some((did, pds)) = resolved_pds_update
            && let Ok(mut cache) = self.resolved_pds_cache.write()
        {
            cache.insert(did, pds);
        }
        Ok(response)
    }

    fn connect_realtime_stream(
        &self,
        _home_ds_endpoint: String,
        _cursor_seq: Option<i64>,
    ) -> Result<(), MLSError> {
        Ok(())
    }

    fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
        if let Ok(mut guard) = self.realtime_shutdown.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(true);
        }
        Ok(())
    }
}

pub struct DesktopChangeObserver {
    event_tx: RwLock<Option<broadcast::Sender<DesktopEvent>>>,
}

impl Default for DesktopChangeObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopChangeObserver {
    pub fn new() -> Self {
        Self {
            event_tx: RwLock::new(None),
        }
    }

    pub fn with_sender(event_tx: broadcast::Sender<DesktopEvent>) -> Self {
        Self {
            event_tx: RwLock::new(Some(event_tx)),
        }
    }

    pub fn set_event_sender(&self, sender: broadcast::Sender<DesktopEvent>) {
        if let Ok(mut guard) = self.event_tx.write() {
            *guard = Some(sender);
        }
    }
}

impl PlatformChangeObserver for DesktopChangeObserver {
    fn on_change(&self, event: PlatformChangeEvent) {
        if let Ok(guard) = self.event_tx.read()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(DesktopEvent::PlatformChange(event));
        }
    }
}

#[cfg(test)]
type LiveTestTransportOverride = (Arc<dyn PlatformTransport>, String, String, String, bool);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LabyrinthArchiveRestoreSummary {
    pub conversations_discovered: u32,
    pub conversations_restored: u32,
    pub messages_restored: u32,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMetadataSnapshot {
    pub title: String,
    pub description: String,
    pub space_avatar: Option<catbird_mls::groups::metadata_v1::SpaceAvatarPointer>,
}

fn collect_archive_candidate_conversation_ids(
    local_ids: impl IntoIterator<Item = String>,
    account_meta_kind_keys: impl IntoIterator<Item = String>,
    read_state_ids: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for id in local_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            ids.insert(trimmed.to_owned());
        }
    }
    for key in account_meta_kind_keys {
        if let Some(cid) = key.strip_prefix("conversation_kind:") {
            let trimmed = cid.trim();
            if !trimmed.is_empty() {
                ids.insert(trimmed.to_owned());
            }
        }
    }
    for id in read_state_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            ids.insert(trimmed.to_owned());
        }
    }
    ids.into_iter().collect()
}

/// Conversations whose earlier messages were loaded from the backup on this device.
const HISTORY_LOADED_META_KEY: &str = "catmos_history_loaded";

/// Shown when a recovery code is requested before this device has a chat identity.
const UNREADABLE_DB_DIR: &str = "unreadable-chat-databases";
const UNREADABLE_DB_MESSAGE: &str = "This computer cannot open its saved chat database. Sign out and sign in again to set up chat here. The old database will be kept on this computer.";
pub const DEVICE_NOT_ENROLLED_MESSAGE: &str =
    "This computer is not set up for encrypted chat yet. Try setting up chat again.";
/// Shown when a recovery code is requested while another device still has to approve this one.
pub const DEVICE_PENDING_APPROVAL_MESSAGE: &str =
    "Approve this computer from one of your other devices first, then save a recovery code.";

pub struct DesktopMlsManager {
    data_dir: PathBuf,
    keystore: Arc<DesktopKeyStore>,
    transport: Arc<DesktopTransport>,
    observer: Arc<DesktopChangeObserver>,
    clients: Mutex<HashMap<String, Arc<CatbirdMlsClient>>>,
    /// Optional approving personal member DID (`Session.member`) keyed by normalized `session_did`.
    /// Non-empty entries identify `"Acting as @group via @member"` sessions that MUST NEVER enroll.
    session_member_dids: RwLock<HashMap<String, String>>,
    read_state_watermarks: Mutex<HashMap<(String, String), MailboxReadStateRecord>>,
    pre_reset_metadata: Mutex<HashMap<(String, String), GroupMetadataSnapshot>>,
    open_attempts: AtomicUsize,
    sync_gates: Mutex<HashMap<String, Arc<SyncGate>>>,
    /// Keyed by `(did, conversation_id)`.
    clean_member_checks: Mutex<HashMap<(String, String), LastCleanCheck>>,
    #[cfg(test)]
    live_test_transport: Option<LiveTestTransportOverride>,
}

fn derive_caller_member_role_from_metadata_json(
    metadata_json: &str,
    normalized_self_did: &str,
) -> catbird_mls::groups::lifecycle::MemberRole {
    use catbird_mls::groups::lifecycle::MemberRole;
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(metadata_json) else {
        return MemberRole::Member;
    };
    if let Some(roster) = parsed.get("roster").and_then(|v| v.as_object()) {
        for (member_did, entry) in roster {
            if member_did.trim().eq_ignore_ascii_case(normalized_self_did) {
                let status = entry
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("active");
                let role = entry.get("role").and_then(|v| v.as_str()).unwrap_or("");
                if status.eq_ignore_ascii_case("active") {
                    if role.eq_ignore_ascii_case("admin") || role.eq_ignore_ascii_case("owner") {
                        return MemberRole::Admin;
                    }
                    if role.eq_ignore_ascii_case("moderator") || role.eq_ignore_ascii_case("mod") {
                        return MemberRole::Moderator;
                    }
                }
                return MemberRole::Member;
            }
        }
    }
    for key in ["admin_dids", "admins"] {
        if let Some(arr) = parsed.get(key).and_then(|v| v.as_array())
            && arr.iter().any(|v| {
                v.as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case(normalized_self_did))
            })
        {
            return MemberRole::Admin;
        }
    }
    if parsed
        .get("creator_did")
        .or_else(|| parsed.get("creatorDid"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case(normalized_self_did))
    {
        return MemberRole::Admin;
    }
    MemberRole::Member
}

pub(crate) fn derive_member_roles_from_verified_roster_json(
    roster_json: &str,
) -> HashMap<String, String> {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(roster_json) else {
        return HashMap::new();
    };
    let Some(obj) = parsed.as_object() else {
        return HashMap::new();
    };
    let mut out = HashMap::with_capacity(obj.len());
    for (did, entry) in obj {
        let status = entry
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("active");
        let role = entry
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("member");
        let normalized_role = if status.eq_ignore_ascii_case("active") {
            if role.eq_ignore_ascii_case("admin") || role.eq_ignore_ascii_case("owner") {
                "admin"
            } else if role.eq_ignore_ascii_case("moderator") || role.eq_ignore_ascii_case("mod") {
                "moderator"
            } else {
                "member"
            }
        } else {
            "member"
        };
        out.insert(did.trim().to_ascii_lowercase(), normalized_role.to_string());
    }
    out
}

pub(crate) fn extract_workspace_binding_from_metadata_row(
    meta: &catbird_mls::storage::GroupMetadataRow,
) -> Option<WorkspaceBinding> {
    if let Ok(parsed) = serde_json::from_str::<GroupMetadataV1>(&meta.metadata_json)
        && parsed.workspace_binding.is_some()
    {
        return parsed.workspace_binding;
    }
    let val = serde_json::from_str::<serde_json::Value>(&meta.metadata_json).ok()?;
    let raw = val
        .get("workspaceBinding")
        .or_else(|| val.get("workspace_binding"))?;
    serde_json::from_value::<WorkspaceBinding>(raw.clone()).ok()
}

impl DesktopMlsManager {
    pub fn new(data_dir: PathBuf, event_tx: broadcast::Sender<DesktopEvent>) -> Self {
        Self::with_keyring(data_dir, event_tx, KeyringAccess::System)
    }

    pub(crate) fn with_keyring(
        data_dir: PathBuf,
        event_tx: broadcast::Sender<DesktopEvent>,
        access: KeyringAccess,
    ) -> Self {
        #[cfg(test)]
        let transport = Arc::new(DesktopTransport::new(None));
        #[cfg(not(test))]
        let transport = Arc::new(DesktopTransport::new());
        Self {
            data_dir,
            keystore: Arc::new(DesktopKeyStore::with_keyring(access)),
            transport,
            observer: Arc::new(DesktopChangeObserver::with_sender(event_tx)),
            clients: Mutex::new(HashMap::new()),
            session_member_dids: RwLock::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            pre_reset_metadata: Mutex::new(HashMap::new()),
            open_attempts: AtomicUsize::new(0),
            sync_gates: Mutex::new(HashMap::new()),
            clean_member_checks: Mutex::new(HashMap::new()),
            #[cfg(test)]
            live_test_transport: None,
        }
    }

    #[cfg(test)]
    pub fn new_for_testing(data_dir: PathBuf, pds_supports_spaces: bool) -> Self {
        Self {
            data_dir,
            keystore: Arc::new(DesktopKeyStore::new_in_memory()),
            transport: Arc::new(DesktopTransport::new(Some(pds_supports_spaces))),
            observer: Arc::new(DesktopChangeObserver::new()),
            clients: Mutex::new(HashMap::new()),
            session_member_dids: RwLock::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            pre_reset_metadata: Mutex::new(HashMap::new()),
            open_attempts: AtomicUsize::new(0),
            sync_gates: Mutex::new(HashMap::new()),
            clean_member_checks: Mutex::new(HashMap::new()),
            #[cfg(test)]
            live_test_transport: None,
        }
    }

    #[cfg(test)]
    pub fn new_with_keystore_for_testing(
        data_dir: PathBuf,
        keystore: Arc<DesktopKeyStore>,
        pds_supports_spaces: bool,
    ) -> Self {
        Self {
            data_dir,
            keystore,
            transport: Arc::new(DesktopTransport::new(Some(pds_supports_spaces))),
            observer: Arc::new(DesktopChangeObserver::new()),
            clients: Mutex::new(HashMap::new()),
            session_member_dids: RwLock::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            pre_reset_metadata: Mutex::new(HashMap::new()),
            open_attempts: AtomicUsize::new(0),
            sync_gates: Mutex::new(HashMap::new()),
            clean_member_checks: Mutex::new(HashMap::new()),
            #[cfg(test)]
            live_test_transport: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_with_live_transport_for_testing(
        data_dir: PathBuf,
        transport: Arc<dyn PlatformTransport>,
        pds_endpoint: impl Into<String>,
        home_ds_endpoint: impl Into<String>,
        home_ds_did: impl Into<String>,
    ) -> Self {
        Self {
            data_dir,
            keystore: Arc::new(DesktopKeyStore::new_in_memory()),
            transport: Arc::new(DesktopTransport::new(None)),
            observer: Arc::new(DesktopChangeObserver::new()),
            clients: Mutex::new(HashMap::new()),
            session_member_dids: RwLock::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            pre_reset_metadata: Mutex::new(HashMap::new()),
            open_attempts: AtomicUsize::new(0),
            sync_gates: Mutex::new(HashMap::new()),
            clean_member_checks: Mutex::new(HashMap::new()),
            live_test_transport: Some((
                catbird_mls::client::traits::in_memory_public_reads(transport),
                pds_endpoint.into(),
                home_ds_endpoint.into(),
                home_ds_did.into(),
                false,
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_offline_with_transport_for_testing(
        data_dir: PathBuf,
        transport: Arc<dyn PlatformTransport>,
        pds_endpoint: impl Into<String>,
        home_ds_endpoint: impl Into<String>,
        home_ds_did: impl Into<String>,
    ) -> Self {
        Self {
            data_dir,
            keystore: Arc::new(DesktopKeyStore::new_in_memory()),
            transport: Arc::new(DesktopTransport::new(Some(true))),
            observer: Arc::new(DesktopChangeObserver::new()),
            clients: Mutex::new(HashMap::new()),
            session_member_dids: RwLock::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            pre_reset_metadata: Mutex::new(HashMap::new()),
            open_attempts: AtomicUsize::new(0),
            sync_gates: Mutex::new(HashMap::new()),
            clean_member_checks: Mutex::new(HashMap::new()),
            live_test_transport: Some((
                catbird_mls::client::traits::in_memory_public_reads(transport),
                pds_endpoint.into(),
                home_ds_endpoint.into(),
                home_ds_did.into(),
                true,
            )),
        }
    }

    pub fn register_realtime_shutdown(&self, tx: tokio::sync::watch::Sender<bool>) {
        self.transport.register_realtime_shutdown(tx);
    }

    pub fn clear_realtime_shutdown(&self, owner: &tokio::sync::watch::Sender<bool>) {
        self.transport.clear_realtime_shutdown(owner);
    }

    #[cfg(test)]
    pub(crate) fn open_attempts(&self) -> usize {
        self.open_attempts.load(Ordering::SeqCst)
    }

    pub fn attach_event_sender(&self, sender: broadcast::Sender<DesktopEvent>) {
        self.observer.set_event_sender(sender);
    }

    /// Binds the transport to the signed-in account: its own server and the
    /// signer for requests sent there. `None` signs the transport out.
    pub(crate) fn set_account_auth(&self, account: Option<(String, Arc<dyn AccountAuth>)>) {
        match account {
            Some((pds_endpoint, auth)) => {
                self.transport.set_pds_endpoint(&pds_endpoint);
                self.transport.set_account_auth(Some(auth));
            }
            None => {
                self.transport.set_account_auth(None);
                self.transport.set_pds_endpoint("");
                if let Ok(mut wm) = self.read_state_watermarks.lock() {
                    wm.clear();
                }
            }
        }
    }

    /// The signed-in account's own server. `CATMOS_PDS_URL` overrides it for
    /// local development.
    fn account_pds_endpoint(&self) -> Result<String, String> {
        if let Ok(url) = std::env::var("CATMOS_PDS_URL") {
            return Ok(url);
        }
        let current = self.transport.pds_endpoint();
        if !current.is_empty() {
            return Ok(current);
        }
        #[cfg(test)]
        {
            Ok("https://pds.catmos.test".to_string())
        }
        #[cfg(not(test))]
        {
            Err("Not authenticated".to_string())
        }
    }

    pub fn set_account_did(&self, did: Option<String>) {
        self.transport.set_account_did(did);
    }

    /// Record or clear the active session's `Session.member` approving personal DID
    /// (`"Acting as @group via @member"`, `Spec §9.2`, Addendum §4.2).
    pub fn set_session_member_did(
        &self,
        session_did: &str,
        approving_member_did: Option<String>,
    ) -> Result<MlsSessionRouting, String> {
        let normalized_session = normalize_account_did(session_did).map_err(|e| e.to_string())?;
        let routing = resolve_mls_actor_identity(&SessionIdentityContext {
            session_did: normalized_session.clone(),
            approving_member_did: approving_member_did.clone(),
        })
        .map_err(|e| e.to_string())?;

        let stored_member = match &routing {
            MlsSessionRouting::PersonalAccount { .. } => None,
            MlsSessionRouting::RouteToApprovingMember { member_did, .. } => {
                Some(member_did.clone())
            }
        };

        if let Ok(mut guard) = self.session_member_dids.write() {
            match &stored_member {
                Some(member) => {
                    guard.insert(normalized_session.clone(), member.clone());
                }
                None => {
                    guard.remove(&normalized_session);
                }
            }
        }

        if let Ok(did_hash) = account_did_hash_hex(&normalized_session)
            && let Ok(guard) = self.clients.lock()
            && let Some(client) = guard.get(&did_hash)
        {
            client
                .set_session_member_did(stored_member)
                .map_err(|e| e.to_string())?;
        }

        Ok(routing)
    }

    /// Resolve whether MLS operations for `session_did` execute directly on a personal account or
    /// MUST route to an approving personal member DID (`Session.member != nil`).
    pub fn session_mls_routing(&self, session_did: &str) -> Result<MlsSessionRouting, String> {
        let normalized_session = normalize_account_did(session_did).map_err(|e| e.to_string())?;
        let approving_member_did = self
            .session_member_dids
            .read()
            .ok()
            .and_then(|guard| guard.get(&normalized_session).cloned());
        resolve_mls_actor_identity(&SessionIdentityContext {
            session_did: normalized_session,
            approving_member_did,
        })
        .map_err(|e| e.to_string())
    }

    fn effective_mls_actor_did(&self, session_did: &str) -> Result<String, String> {
        match self.session_mls_routing(session_did)? {
            MlsSessionRouting::PersonalAccount { actor_did } => Ok(actor_did),
            MlsSessionRouting::RouteToApprovingMember { member_did, .. } => Ok(member_did),
        }
    }

    fn active_transport_handle(&self) -> (Arc<dyn PlatformTransport>, String) {
        #[cfg(test)]
        if let Some((live_tx, pds_url, _, _, _)) = &self.live_test_transport {
            return (Arc::clone(live_tx), pds_url.clone());
        }
        let pds = self.account_pds_endpoint().unwrap_or_default();
        (
            Arc::clone(&self.transport) as Arc<dyn PlatformTransport>,
            pds,
        )
    }

    fn opt_in_marker_path(&self, did: &str) -> Result<PathBuf, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        Ok(self
            .data_dir
            .join("mls-opt-in")
            .join(format!("{did_hash}.enabled")))
    }

    /// Strict `ctl #2` check: returns `false` on fresh sign-ins without opening any DB or network socket.
    pub fn is_opted_in(&self, did: &str) -> bool {
        self.opt_in_marker_path(did)
            .map(|p| p.exists())
            .unwrap_or(false)
    }

    pub fn set_opted_in(&self, did: &str, enabled: bool) -> Result<(), String> {
        let marker = self.opt_in_marker_path(did)?;
        if enabled {
            if let Some(parent) = marker.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&marker, b"1").map_err(|e| e.to_string())?;
        } else if marker.exists() {
            let _ = std::fs::remove_file(&marker);
        }
        Ok(())
    }

    fn load_or_create_device_id(&self, did_hash: &str) -> Result<String, String> {
        let dir = self.data_dir.join("mls-opt-in");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{did_hash}.device"));
        if let Ok(existing) = std::fs::read_to_string(&path)
            && let Some(valid) = uuid::Uuid::parse_str(existing.trim())
                .ok()
                .filter(|u| u.get_version_num() == 4)
        {
            return Ok(valid.hyphenated().to_string());
        }
        let dev_id = uuid::Uuid::new_v4().hyphenated().to_string();
        std::fs::write(&path, dev_id.as_bytes()).map_err(|e| e.to_string())?;
        Ok(dev_id)
    }

    fn open_client_once(
        &self,
        normalized: &str,
        device_id: &str,
        home_ds_did: &str,
        home_ds_endpoint: &str,
        pds_endpoint: &str,
    ) -> Result<Arc<CatbirdMlsClient>, MLSError> {
        self.open_attempts.fetch_add(1, Ordering::SeqCst);
        let observer: Arc<dyn PlatformChangeObserver> =
            Arc::clone(&self.observer) as Arc<dyn PlatformChangeObserver>;

        #[cfg(test)]
        if let Some((live_tx, pds_url, ds_url, ds_did, offline_archive)) = &self.live_test_transport
        {
            let live_cfg = CatbirdMlsClientConfig {
                storage_root: self.data_dir.to_string_lossy().to_string(),
                account_did: normalized.to_string(),
                device_id: device_id.to_string(),
                home_ds_did: ds_did.clone(),
                home_ds_endpoint: ds_url.clone(),
                pds_endpoint: pds_url.clone(),
            };
            let open_fn = if *offline_archive {
                CatbirdMlsClient::open_offline_archive_for_test
            } else {
                CatbirdMlsClient::open
            };
            return open_fn(
                live_cfg,
                Arc::clone(&self.keystore) as Arc<dyn PlatformKeyStore>,
                Arc::clone(live_tx),
                Some(observer),
            );
        }

        let cfg = CatbirdMlsClientConfig {
            storage_root: self.data_dir.to_string_lossy().to_string(),
            account_did: normalized.to_string(),
            device_id: device_id.to_string(),
            home_ds_did: home_ds_did.to_string(),
            home_ds_endpoint: home_ds_endpoint.to_string(),
            pds_endpoint: pds_endpoint.to_string(),
        };
        // Unit tests drive Space-only flows over the offline test transport, so they open
        // catbird-mls's explicit offline archive harness; every other build opens the live client.
        #[cfg(test)]
        let open = CatbirdMlsClient::open_offline_archive_for_test;
        #[cfg(not(test))]
        let open = CatbirdMlsClient::open;
        let transport = Arc::clone(&self.transport) as Arc<dyn PlatformTransport>;
        // Public reads bypass the platform transport, so send them to the offline one too.
        #[cfg(test)]
        let transport = catbird_mls::client::traits::in_memory_public_reads(transport);
        open(
            cfg,
            Arc::clone(&self.keystore) as Arc<dyn PlatformKeyStore>,
            transport,
            Some(observer),
        )
    }

    /// One-time clean-slate local DB reset for pre-`0x0010` (DB v1 → v3) upgrades.
    ///
    /// Fails closed before deleting any files if `DesktopKeyStore` cannot write.
    /// Removes only `<did_hash>.db{,-wal,-shm}`, `<did_hash>.device`,
    /// `db-key:<did_hash>`, and `sig:mls-signer:<did_hash>`, preserving OAuth
    /// keyring entries (`"catmos"`/`"oauth_store_key"`), Petrel `"catmos-desktop"`,
    /// and `<did_hash>.enabled`.
    fn perform_clean_slate_local_reset(&self, did_hash: &str) -> Result<(), String> {
        self.keystore
            .replace_keys_for_clean_slate_reset(did_hash)
            .map_err(|e| e.to_string())?;

        let db_dir = self.data_dir.join("catbird-mls");
        let files_to_remove = [
            db_dir.join(format!("{did_hash}.db")),
            db_dir.join(format!("{did_hash}.db-wal")),
            db_dir.join(format!("{did_hash}.db-shm")),
            self.data_dir
                .join("mls-opt-in")
                .join(format!("{did_hash}.device")),
        ];
        for path in files_to_remove {
            if let Err(err) = std::fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!(
                    "Failed to remove outdated local MLS artifact {}: {err}",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    /// Rename a database the stored key cannot open, and forget the device ID bound to it.
    fn set_aside_unreadable_db(&self, did_hash: &str) -> Result<(), String> {
        let db_dir = self.data_dir.join("catbird-mls");
        // catbird-mls deletes unfamiliar files from its own folder whenever it opens.
        let kept_dir = self
            .data_dir
            .join(UNREADABLE_DB_DIR)
            .join(chrono::Utc::now().timestamp_millis().to_string());
        std::fs::create_dir_all(&kept_dir).map_err(|e| e.to_string())?;
        let moves = ["-wal", "-shm", ""].map(|suffix| {
            (
                db_dir.join(format!("{did_hash}.db{suffix}")),
                kept_dir.join(format!("{did_hash}.db{suffix}")),
            )
        });
        for (from, to) in moves {
            if let Err(err) = std::fs::rename(&from, &to)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("Could not set aside {}: {err}", from.display()));
            }
        }
        let device = self
            .data_dir
            .join("mls-opt-in")
            .join(format!("{did_hash}.device"));
        if let Err(err) = std::fs::remove_file(&device)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("Could not remove {}: {err}", device.display()));
        }
        Ok(())
    }

    pub fn open_or_get_client(&self, did: &str) -> Result<Arc<CatbirdMlsClient>, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;

        let mut guard = self
            .clients
            .lock()
            .map_err(|_| "MLS client map mutex poisoned".to_string())?;
        if let Some(existing) = guard.get(&did_hash) {
            return Ok(Arc::clone(existing));
        }

        let device_id = self.load_or_create_device_id(&did_hash)?;
        let home_ds_endpoint = std::env::var("CATMOS_MLS_DS_URL")
            .unwrap_or_else(|_| "https://chat.catbird.blue".to_string());
        let home_ds_did = std::env::var("CATMOS_MLS_DS_DID")
            .unwrap_or_else(|_| "did:web:chat.catbird.blue".to_string());
        let pds_endpoint = self.account_pds_endpoint()?;

        self.transport
            .configure_endpoints(&pds_endpoint, &home_ds_endpoint, &home_ds_did);
        self.transport.set_account_did(Some(normalized.clone()));

        let client = match self.open_client_once(
            &normalized,
            &device_id,
            &home_ds_did,
            &home_ds_endpoint,
            &pds_endpoint,
        ) {
            Ok(client) => client,
            Err(MLSError::LocalStateFormatUnsupported { found, required }) => {
                tracing::warn!(
                    found,
                    required,
                    "Local MLS database format is unsupported; performing one-time clean-slate reset while preserving OAuth and opt-in"
                );
                self.perform_clean_slate_local_reset(&did_hash)?;
                let fresh_device_id = self.load_or_create_device_id(&did_hash)?;
                self.open_client_once(
                    &normalized,
                    &fresh_device_id,
                    &home_ds_did,
                    &home_ds_endpoint,
                    &pds_endpoint,
                )
                .map_err(|e| e.to_string())?
            }
            Err(err) if err.to_string().contains("SQLITE_NOTADB") => {
                // The stored key does not open this file, so nothing here can read it. Start
                // over only when chat is not enabled on this computer, and keep the old file.
                if self.is_opted_in(did) {
                    tracing::warn!("The local MLS database cannot be opened: {err}");
                    return Err(UNREADABLE_DB_MESSAGE.to_string());
                }
                tracing::warn!("Setting aside a local MLS database that cannot be opened: {err}");
                self.set_aside_unreadable_db(&did_hash)?;
                let fresh_device_id = self.load_or_create_device_id(&did_hash)?;
                self.open_client_once(
                    &normalized,
                    &fresh_device_id,
                    &home_ds_did,
                    &home_ds_endpoint,
                    &pds_endpoint,
                )
                .map_err(|e| e.to_string())?
            }
            Err(err) => return Err(err.to_string()),
        };

        let approving_member_did = self
            .session_member_dids
            .read()
            .ok()
            .and_then(|map| map.get(&normalized).cloned());
        if approving_member_did.is_some() {
            client
                .set_session_member_did(approving_member_did)
                .map_err(|e| e.to_string())?;
        }

        guard.insert(did_hash, Arc::clone(&client));
        Ok(client)
    }

    pub fn enable_and_enroll(
        &self,
        did: &str,
        granted_scopes: Option<Vec<String>>,
    ) -> Result<LabyrinthBackupStatus, String> {
        // Hard group-session non-enrollment guard (`Spec §3.2`, `§9.2`, Addendum §4.2):
        // reject BEFORE opening any SQLCipher DB or sending `enrollDevice` when `Session.member`
        // is set or when the target DID publishes `org.atgrp.declaration/self`.
        let normalized_did = normalize_account_did(did).map_err(|e| e.to_string())?;
        let approving_member_did = self
            .session_member_dids
            .read()
            .ok()
            .and_then(|map| map.get(&normalized_did).cloned());
        let session_ctx = SessionIdentityContext {
            session_did: normalized_did.clone(),
            approving_member_did,
        };
        let _ = require_personal_mls_identity(&session_ctx).map_err(|e| e.to_string())?;
        let (tx_handle, pds_base) = self.active_transport_handle();
        if !pds_base.trim().is_empty() {
            let ws_tx = WorkspaceHostTransport::new(tx_handle, &normalized_did, &pds_base);
            let _ = guard_against_group_did_mls_enrollment(&ws_tx, &session_ctx, Some(&pds_base))
                .map_err(|e| e.to_string())?;
        }

        let scopes = granted_scopes.unwrap_or_else(|| {
            REQUIRED_LABYRINTH_OAUTH_SCOPES
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        });
        let was_opted_in = self.is_opted_in(did);
        let mut client = self.open_or_get_client(did)?;
        // The marker says this install enrolled before, but the signer went with the old
        // database. The server and the account's public record still bind the old device ID to
        // that lost key, so this computer has to join as a new device.
        if was_opted_in && !Self::has_enrollment_identity(&client)? {
            tracing::warn!(
                "Chat signer is missing for an opted-in account; enrolling as a new device"
            );
            client = self.replace_unenrolled_device(did, client)?;
        }
        let mut enrolled = client.enroll_device(&scopes);
        if matches!(&enrolled, Err(MLSError::InvalidState(code)) if code == "EnrollmentDeviceIdentityMismatch")
            && !Self::has_enrollment_identity(&client)?
        {
            client = self.replace_unenrolled_device(did, client)?;
            enrolled = client.enroll_device(&scopes);
        }
        if let Err(err) = enrolled {
            if !was_opted_in {
                let _ = self.set_opted_in(did, false);
            }
            return Err(err.to_string());
        }
        self.set_opted_in(did, true)?;
        client.labyrinth_status().map_err(|e| e.to_string())
    }

    /// Whether the local database holds a device signer. The opt-in marker alone is not proof:
    /// it outlives the database when that is reset or removed.
    fn has_enrollment_identity(client: &CatbirdMlsClient) -> Result<bool, String> {
        client
            .db()
            .read_tx(|tx| Ok(tx.get_account_meta("enrolled_signer_json")?.is_some()))
            .map_err(|e| e.to_string())
    }

    /// Discard a local identity that never finished enrolling, and reopen under a fresh device
    /// ID. Callers must first check that the database holds no signer.
    fn replace_unenrolled_device(
        &self,
        did: &str,
        client: Arc<CatbirdMlsClient>,
    ) -> Result<Arc<CatbirdMlsClient>, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        self.clients
            .lock()
            .map_err(|_| "MLS client map mutex poisoned".to_string())?
            .remove(&did_hash);
        // Close the handle before its files go away; background work may still hold the client.
        client.prepare_for_background().map_err(|e| e.to_string())?;
        drop(client);
        self.perform_clean_slate_local_reset(&did_hash)?;
        self.open_or_get_client(did)
    }

    #[cfg(test)]
    pub fn enable_and_enroll_for_test(
        &self,
        did: &str,
        pds_supports_spaces: Option<bool>,
        granted_scopes: Option<Vec<String>>,
    ) -> Result<LabyrinthBackupStatus, String> {
        if self.live_test_transport.is_none()
            && let Some(supports) = pds_supports_spaces
        {
            self.transport
                .set_offline_pds_spaces_override(Some(supports));
        }
        self.enable_and_enroll(did, granted_scopes)
    }

    pub fn status(&self, did: &str) -> Result<Option<LabyrinthBackupStatus>, String> {
        if !self.is_opted_in(did) {
            return Ok(None);
        }
        let client = self.open_or_get_client(did)?;
        if !Self::has_enrollment_identity(&client)? {
            return Ok(None);
        }
        client
            .labyrinth_status()
            .map(Some)
            .map_err(|e| e.to_string())
    }

    pub fn setup_recovery_code(&self, did: &str) -> Result<String, String> {
        let client = self.open_or_get_client(did)?;
        if !Self::has_enrollment_identity(&client)? {
            return Err(DEVICE_NOT_ENROLLED_MESSAGE.to_string());
        }
        if client
            .is_device_pending_approval()
            .map_err(|e| e.to_string())?
        {
            return Err(DEVICE_PENDING_APPROVAL_MESSAGE.to_string());
        }
        client.setup_recovery_code().map_err(|e| e.to_string())
    }

    pub fn restore_recovery_code(
        &self,
        did: &str,
        recovery_code_input: &str,
    ) -> Result<LabyrinthBackupStatus, String> {
        let client = self.open_or_get_client(did)?;
        client
            .restore_with_recovery_code(recovery_code_input)
            .map_err(|e| e.to_string())
    }

    pub fn register_passkey_prf(
        &self,
        did: &str,
        credential_id: Vec<u8>,
        prf_output32: Vec<u8>,
        rp_id: Option<String>,
    ) -> Result<LabyrinthBackupStatus, String> {
        let client = self.open_or_get_client(did)?;
        client
            .register_passkey_prf_with_rp_id(credential_id, prf_output32, rp_id)
            .map_err(|e| e.to_string())
    }

    pub fn list_passkey_bundles_for_rp_id(
        &self,
        did: &str,
        rp_id: String,
    ) -> Result<Vec<PasskeyBundleView>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_passkey_bundles_for_rp_id(rp_id)
            .map_err(|e| e.to_string())
    }

    pub fn initiate_otc(&self, did: &str) -> Result<OtcPairingOffer, String> {
        let client = self.open_or_get_client(did)?;
        client.initiate_otc_pairing().map_err(|e| e.to_string())
    }

    pub fn complete_otc(
        &self,
        did: &str,
        six_digit_code: &str,
    ) -> Result<OtcPairingCompletion, String> {
        let client = self.open_or_get_client(did)?;
        client
            .complete_otc_pairing(six_digit_code)
            .map_err(|e| e.to_string())
    }

    pub fn revoke_device(
        &self,
        did: &str,
        target_device_id: &str,
    ) -> Result<LabyrinthRevocationOutcome, String> {
        let client = self.open_or_get_client(did)?;
        client
            .revoke_labyrinth_device(target_device_id)
            .map_err(|e| e.to_string())
    }

    pub fn sign_out_and_wipe(&self, did: &str) -> Result<(), String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let removed = self
            .clients
            .lock()
            .map_err(|_| "MLS client map mutex poisoned".to_string())?
            .remove(&did_hash);
        if let Some(client) = removed {
            client.sign_out_and_wipe().map_err(|e| e.to_string())?;
        }
        let _ = self.set_opted_in(did, false);
        Ok(())
    }

    pub fn home_ds_did() -> String {
        std::env::var("CATMOS_MLS_DS_DID")
            .unwrap_or_else(|_| "did:web:chat.catbird.blue".to_string())
    }

    pub fn home_ds_endpoint() -> String {
        std::env::var("CATMOS_MLS_DS_URL")
            .unwrap_or_else(|_| "https://chat.catbird.blue".to_string())
    }

    pub fn default_rendezvous_relay_url() -> String {
        std::env::var("CATMOS_RENDEZVOUS_RELAY_URL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(Self::home_ds_endpoint)
    }

    pub fn transport(&self) -> Arc<DesktopTransport> {
        Arc::clone(&self.transport)
    }

    /// If this device is still locally marked `pending_approval`, re-run idempotent
    /// `enroll_device` so `catbird-mls` checks `getOwnDevices` on `chat.catbird.blue`.
    /// Once an existing active device (e.g. iPhone) approves this device, this flips local
    /// status to `active` and publishes `DirectRequestKeys` automatically.
    /// Returns `true` if the device is STILL `pending_approval` on the delivery service.
    fn refresh_pending_device_approval_if_needed(&self, client: &CatbirdMlsClient) -> bool {
        if !client.is_device_pending_approval().unwrap_or(false) {
            return false;
        }
        let scopes: Vec<String> = REQUIRED_LABYRINTH_OAUTH_SCOPES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let _ = client.enroll_device(&scopes);
        client.is_device_pending_approval().unwrap_or(false)
    }

    fn sync_gate(&self, did: &str) -> Arc<SyncGate> {
        let mut gates = self
            .sync_gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(gates.entry(did.trim().to_string()).or_default())
    }

    /// Fetches and applies what is new on the servers. Overlapping calls share a pass, and a
    /// rate limit pauses later ones (see [`SyncGate`]).
    pub fn sync(&self, did: &str) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        self.sync_gate(did).run(|| {
            if self.refresh_pending_device_approval_if_needed(&client) {
                return Ok(0);
            }
            let applied = client.sync().map_err(|e| e.to_string())?;
            let _ = client.fulfill_pending_group_leaves();
            Ok(applied)
        })
    }

    pub fn current_device_id(&self, did: &str) -> Result<Option<String>, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let path = self
            .data_dir
            .join("mls-opt-in")
            .join(format!("{did_hash}.device"));
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Ok(None);
        };
        Ok(uuid::Uuid::parse_str(raw.trim())
            .ok()
            .filter(|u| u.get_version_num() == 4)
            .map(|u| u.hyphenated().to_string()))
    }

    pub fn is_device_pending_approval(&self, did: &str) -> Result<bool, String> {
        if !self.is_opted_in(did) {
            return Ok(false);
        }
        let client = self.open_or_get_client(did)?;
        client
            .is_device_pending_approval()
            .map_err(|e| e.to_string())
    }

    pub fn approve_device(&self, did: &str, target_device_id: &str) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .approve_device(target_device_id)
            .map_err(|e| e.to_string())
    }

    pub fn list_devices(&self, did: &str) -> Result<Vec<RegisteredDeviceInfo>, String> {
        if !self.is_opted_in(did) {
            return Ok(Vec::new());
        }
        let client = self.open_or_get_client(did)?;
        client.list_devices().map_err(|e| e.to_string())
    }

    pub fn revoke_device_live(
        &self,
        did: &str,
        target_device_id: &str,
    ) -> Result<DeviceRevocationReport, String> {
        let client = self.open_or_get_client(did)?;
        client
            .revoke_device(target_device_id)
            .map_err(|e| e.to_string())
    }

    pub fn retire_current_device(&self, did: &str) -> Result<(), String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let client = self.open_or_get_client(did)?;
        client.retire_current_device().map_err(|e| e.to_string())?;
        if let Ok(mut guard) = self.clients.lock() {
            guard.remove(&did_hash);
        }
        if let Ok(mut wm) = self.read_state_watermarks.lock() {
            wm.retain(|(d, _), _| d != &normalized);
        }
        let _ = self.set_opted_in(did, false);
        let _ = std::fs::remove_file(
            self.data_dir
                .join("mls-opt-in")
                .join(format!("{did_hash}.device")),
        );
        Ok(())
    }

    /// Fail-closed full account deletion (`D-3`): deletes remote Space/PDS/DS account state
    /// FIRST, preserving the open client, SQLCipher DB, and opt-in markers if any remote delete
    /// fails.
    pub fn delete_account_data(&self, did: &str) -> Result<(), String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let client = self.open_or_get_client(did)?;
        client.delete_account_data().map_err(|e| e.to_string())?;
        if let Ok(mut guard) = self.clients.lock() {
            guard.remove(&did_hash);
        }
        if let Ok(mut wm) = self.read_state_watermarks.lock() {
            wm.retain(|(d, _), _| d != &normalized);
        }
        let _ = self.set_opted_in(did, false);
        let _ = std::fs::remove_file(
            self.data_dir
                .join("mls-opt-in")
                .join(format!("{did_hash}.device")),
        );
        Ok(())
    }

    pub fn restore_passkey_prf(
        &self,
        did: &str,
        credential_id: Vec<u8>,
        prf_output32: Vec<u8>,
    ) -> Result<LabyrinthBackupStatus, String> {
        let client = self.open_or_get_client(did)?;
        client
            .restore_with_passkey_prf(credential_id, prf_output32)
            .map_err(|e| e.to_string())
    }

    pub fn start_otc(
        &self,
        did: &str,
        six_digit_code: &str,
    ) -> Result<OtcInitiatedSession, String> {
        let client = self.open_or_get_client(did)?;
        client
            .start_otc_pairing(six_digit_code)
            .map_err(|e| e.to_string())
    }

    pub fn respond_otc(
        &self,
        did: &str,
        session_id_hex: &str,
        six_digit_code: Option<&str>,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .respond_otc_pairing(session_id_hex, six_digit_code)
            .map_err(|e| e.to_string())
    }

    pub fn start_otc_with_generated_code(&self, did: &str) -> Result<OtcInitiatedPairing, String> {
        let client = self.open_or_get_client(did)?;
        client
            .start_otc_pairing_with_generated_code()
            .map_err(|e| e.to_string())
    }

    pub fn poll_otc(
        &self,
        did: &str,
        six_digit_code: &str,
    ) -> Result<OtcPairingPollOutcome, String> {
        let client = self.open_or_get_client(did)?;
        client
            .poll_otc_pairing(six_digit_code)
            .map_err(|e| e.to_string())
    }

    pub fn list_pending_otc(&self, did: &str) -> Result<Vec<PendingOtcSessionInfo>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_pending_otc_sessions()
            .map_err(|e| e.to_string())
    }

    pub fn cancel_otc(&self, did: &str) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client.cancel_otc_pairing().map_err(|e| e.to_string())
    }

    pub fn propose_peer_repin(
        &self,
        did: &str,
        peer_did: &str,
    ) -> Result<PeerRepinProposalInfo, String> {
        let client = self.open_or_get_client(did)?;
        client
            .propose_peer_repin(peer_did)
            .map_err(|e| e.to_string())
    }

    pub fn repin_peer(
        &self,
        did: &str,
        peer_did: &str,
        confirmed_head: Vec<u8>,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .repin_peer(peer_did, confirmed_head)
            .map_err(|e| e.to_string())
    }

    pub fn set_witness_endpoint(&self, did: &str, endpoint: Option<String>) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .set_witness_endpoint(endpoint)
            .map_err(|e| e.to_string())
    }

    pub fn cross_check_witness(
        &self,
        did: &str,
        target_did: &str,
    ) -> Result<WitnessCrossCheckReport, String> {
        let client = self.open_or_get_client(did)?;
        let normalized_target = normalize_account_did(target_did).map_err(|e| e.to_string())?;
        let mut pds_devices = std::collections::BTreeMap::new();
        if let Ok(Some(raw)) = client.db().read_tx(|tx| {
            tx.get_account_meta(&format!("authorized_device_keys:{normalized_target}"))
        }) && let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
        {
            for entry in entries {
                let Some(dev_id) = entry.get("device_id").and_then(|v| v.as_str()) else {
                    continue;
                };
                if let Some(arr) = entry.get("signature_public_key").and_then(|v| v.as_array()) {
                    let bytes: Vec<u8> = arr
                        .iter()
                        .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
                        .collect();
                    if bytes.len() == 32 {
                        pds_devices.insert(dev_id.to_owned(), bytes);
                    }
                }
            }
        }
        client
            .cross_check_witness_for_did(&normalized_target, &pds_devices)
            .map_err(|e| e.to_string())
    }

    pub fn store_own_admission_proof(&self, did: &str, proof_json: &str) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .store_own_admission_proof(proof_json)
            .map_err(|e| e.to_string())
    }

    pub fn sign_sibling_leaf_approval(
        &self,
        did: &str,
        target_device_id: &str,
        target_signature_public_key: &[u8],
        target_auth_generation: i64,
    ) -> Result<String, String> {
        let client = self.open_or_get_client(did)?;
        client
            .sign_sibling_leaf_approval(
                target_device_id,
                target_signature_public_key,
                target_auth_generation,
            )
            .map_err(|e| e.to_string())
    }

    pub fn issued_sibling_leaf_approval(
        &self,
        did: &str,
        target_device_id: &str,
    ) -> Result<Option<String>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .issued_sibling_leaf_approval(target_device_id)
            .map_err(|e| e.to_string())
    }

    pub fn verify_and_reindex_history(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        client
            .verify_and_reindex_history(conversation_id)
            .map_err(|e| e.to_string())
    }

    pub fn restore_conversation_from_owner_mailbox(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        client
            .restore_conversation_from_owner_mailbox(conversation_id)
            .map_err(|e| e.to_string())
    }

    fn history_loaded(client: &CatbirdMlsClient) -> Result<BTreeSet<String>, String> {
        let raw = client
            .db()
            .read_tx(|tx| tx.get_account_meta(HISTORY_LOADED_META_KEY))
            .map_err(|e| e.to_string())?;
        Ok(raw
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    fn record_history_loaded(client: &CatbirdMlsClient, loaded: &[String]) -> Result<(), String> {
        if loaded.is_empty() {
            return Ok(());
        }
        let mut done = Self::history_loaded(client)?;
        done.extend(loaded.iter().cloned());
        let json = serde_json::to_string(&done).map_err(|e| e.to_string())?;
        client
            .db()
            .write_tx(|tx| {
                tx.put_account_meta(
                    HISTORY_LOADED_META_KEY,
                    &json,
                    chrono::Utc::now().timestamp_millis(),
                )
            })
            .map_err(|e| e.to_string())
    }

    /// Loads earlier messages for a few joined conversations that never had them loaded.
    /// Fails with [`HISTORY_LOCKED_MESSAGE`] while this device cannot open the backup.
    pub(crate) fn catch_up_history(
        &self,
        did: &str,
        state: &mut HistoryCatchUp,
    ) -> Result<HistoryPass, String> {
        let client = self.open_or_get_client(did)?;
        let status = client.labyrinth_status().map_err(|e| e.to_string())?;
        if !status.backup_enabled {
            return Ok(HistoryPass::default());
        }
        if !status.archive_established {
            return Err(HISTORY_LOCKED_MESSAGE.to_string());
        }
        let joined: Vec<String> = client
            .list_conversations(None, 500)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|row| row.conversation_id)
            .collect();
        let done = Self::history_loaded(&client)?;
        let pass = state.run(std::time::Instant::now(), &joined, &done, |cid| {
            client
                .restore_conversation_from_owner_mailbox(cid)
                .map_err(|e| e.to_string())
        });
        Self::record_history_loaded(&client, &pass.loaded)?;
        Ok(pass)
    }

    /// Discovers existing conversations across live DS inventory (`sync()` -> `conversation_kind:*`),
    /// local conversations, and personal `OwnerMailbox` read states, then pulls & decrypts their
    /// archived Labyrinth message batches into the local SQLite database.
    pub fn restore_archived_conversations(
        &self,
        did: &str,
    ) -> Result<LabyrinthArchiveRestoreSummary, String> {
        let client = self.open_or_get_client(did)?;
        let mut summary = LabyrinthArchiveRestoreSummary::default();

        // Step 0: If this device was enrolled in `pending_approval`, re-check whether an existing
        // authorized device (e.g. iPhone) has approved it yet on `chat.catbird.blue`.
        if self.refresh_pending_device_approval_if_needed(&client) {
            let dev_label = self
                .current_device_id(did)
                .ok()
                .flatten()
                .unwrap_or_else(|| "this device".to_string());
            summary.errors.push(format!(
                "Device {dev_label} is waiting for approval. Open Catbird on a device you already use, go to Settings, then Account & Security, then Devices, and approve {dev_label}. Then tap Sync now."
            ));
        } else if let Err(err) = self
            .sync_gate(did)
            .run(|| client.sync().map_err(|e| e.to_string()))
        {
            // Step 1: Run live sync so `blue.catbird.chat.getConversations` populates
            // `conversation_kind:<cid>` for every active conversation (and processes any pending Welcomes).
            summary.errors.push(format!("sync: {err}"));
        }

        // Step 2: Gather candidate conversation IDs from all authoritative sources.
        let local_ids: Vec<String> = client
            .list_conversations(None, 500)
            .unwrap_or_default()
            .into_iter()
            .map(|row| row.conversation_id)
            .collect();
        let meta_keys: Vec<String> = client
            .db()
            .read_tx(|tx| tx.list_account_meta_prefix("conversation_kind:"))
            .unwrap_or_default()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        let read_state_ids: Vec<String> = match client.list_read_states() {
            Ok(states) => states.into_iter().map(|s| s.conversation_id).collect(),
            Err(err) => {
                summary.errors.push(format!("list_read_states: {err}"));
                Vec::new()
            }
        };

        let candidates =
            collect_archive_candidate_conversation_ids(local_ids, meta_keys, read_state_ids);
        summary.conversations_discovered = candidates.len() as u32;

        // Step 3: Pull & decrypt Labyrinth archive history for each discovered conversation.
        let mut loaded = Vec::new();
        for cid in candidates {
            match client.restore_conversation_from_owner_mailbox(&cid) {
                Ok(restored) => {
                    loaded.push(cid);
                    if restored > 0 {
                        summary.conversations_restored =
                            summary.conversations_restored.saturating_add(1);
                        summary.messages_restored =
                            summary.messages_restored.saturating_add(restored);
                    }
                }
                Err(err) => {
                    let err = err.to_string();
                    summary.errors.push(format!("{cid}: {err}"));
                    if crate::realtime::is_rate_limited_error(&err) {
                        break;
                    }
                }
            }
        }
        if let Err(err) = Self::record_history_loaded(&client, &loaded) {
            summary.errors.push(format!("record loaded history: {err}"));
        }

        Ok(summary)
    }

    pub fn leave_conversation(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<LeaveConversationOutcome, String> {
        let client = self.open_or_get_client(did)?;
        if let Ok(requests) = client.list_requests(None)
            && let Some(pending) = requests
                .into_iter()
                .find(|r| r.request_id == conversation_id || r.conversation_id == conversation_id)
        {
            client
                .decline_direct_request(&pending.request_id)
                .map_err(|e| e.to_string())?;
            return Ok(LeaveConversationOutcome {
                left_immediately: true,
                leave_request_id: None,
                rearchived_messages: 0,
            });
        }
        client
            .leave_conversation(conversation_id)
            .map_err(|e| e.to_string())
    }

    pub fn upload_conversation_attachment(
        &self,
        did: &str,
        conversation_id: &str,
        plaintext: Vec<u8>,
        mime_type: String,
    ) -> Result<UploadedConversationAttachment, String> {
        self.require_no_departed_members(did, conversation_id)?;
        let client = self.open_or_get_client(did)?;
        client
            .upload_conversation_attachment(conversation_id, plaintext, mime_type)
            .map_err(|e| e.to_string())
    }

    pub fn download_conversation_attachment(
        &self,
        did: &str,
        locator: &str,
        key: &[u8],
        iv: &[u8],
        expected_sha256_hex: &str,
        declared_size: Option<u64>,
    ) -> Result<Vec<u8>, String> {
        const MAX_ATTACHMENT_BYTES: usize = 15 * 1024 * 1024;
        const AEAD_OVERHEAD_BYTES: usize = 64;
        if let Some(sz) = declared_size.filter(|s| *s > 0)
            && sz > (MAX_ATTACHMENT_BYTES + AEAD_OVERHEAD_BYTES) as u64
        {
            return Err(format!(
                "attachment declared size ({sz} bytes) exceeds maximum allowed ({MAX_ATTACHMENT_BYTES} bytes)"
            ));
        }
        let (space_raw, repo_did, cid) = split_attachment_locator(locator).ok_or_else(|| {
            format!(
                "invalid Space attachment locator `{locator}`: expected \"{{spaceURI}}|{{repoDID}}|{{cid}}\" or \"{{spaceURI}}/{{repoDID}}#{{cid}}\""
            )
        })?;
        if Did::parse(repo_did).is_err() {
            return Err(format!("invalid Space attachment writer DID: {repo_did}"));
        }
        let space = attachment_space(space_raw)
            .map_err(|e| format!("invalid Space attachment URI `{space_raw}`: {e}"))?;
        if space.space_type().as_str() != "blue.catbird.partridge.conversation" {
            return Err(format!(
                "unsupported attachment Space type: {}",
                space.space_type()
            ));
        }

        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let device_id = self.load_or_create_device_id(&did_hash)?;
        let pds_endpoint = self.account_pds_endpoint()?;
        let home_ds_endpoint = Self::home_ds_endpoint();

        let pop_key = SigningKeyPair::generate_p256()
            .map_err(|e| format!("generate Space attachment PoP key: {e}"))?;
        let cnf_kid = pop_key
            .did_key()
            .map_err(|e| format!("encode Space attachment PoP key: {e}"))?;

        let deleg_resp = self
            .transport
            .execute_http(PlatformHttpRequest {
                method: "GET".to_string(),
                url: format!(
                    "{}/xrpc/com.atproto.space.getDelegationToken?space={}",
                    pds_endpoint.trim_end_matches('/'),
                    urlencoding::encode(space.as_str()),
                ),
                headers: Vec::new(),
                body: None,
            })
            .map_err(|e| format!("getDelegationToken failed: {e}"))?;
        if !(200..300).contains(&deleg_resp.status) {
            return Err(format!(
                "getDelegationToken returned HTTP {}: {}",
                deleg_resp.status,
                String::from_utf8_lossy(&deleg_resp.body)
            ));
        }
        let deleg_json: serde_json::Value = serde_json::from_slice(&deleg_resp.body)
            .map_err(|e| format!("decode delegation token JSON: {e}"))?;
        let delegation_token = deleg_json["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "getDelegationToken response missing token".to_string())?;

        let cred_body = serde_json::to_vec(&serde_json::json!({
            "actorDeviceId": device_id,
            "authorityDid": space.space_did(),
            "space": space.as_str(),
            "delegationToken": delegation_token,
            "cnfKey": cnf_kid,
        }))
        .map_err(|e| format!("encode relaySpaceCredential body: {e}"))?;
        let cred_resp = self
            .transport
            .execute_http(PlatformHttpRequest {
                method: "POST".to_string(),
                url: format!(
                    "{}/xrpc/blue.catbird.chat.relaySpaceCredential",
                    home_ds_endpoint.trim_end_matches('/'),
                ),
                headers: vec![PlatformHttpHeader {
                    name: "content-type".to_string(),
                    value: "application/json".to_string(),
                }],
                body: Some(cred_body),
            })
            .map_err(|e| format!("relaySpaceCredential failed: {e}"))?;
        if !(200..300).contains(&cred_resp.status) {
            return Err(format!(
                "relaySpaceCredential returned HTTP {}: {}",
                cred_resp.status,
                String::from_utf8_lossy(&cred_resp.body)
            ));
        }
        let cred_json: serde_json::Value = serde_json::from_slice(&cred_resp.body)
            .map_err(|e| format!("decode Space credential JSON: {e}"))?;
        let credential_jwt = cred_json["credential"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "relaySpaceCredential response missing credential".to_string())?;

        let signed = sign_credential_request_minimal(credential_jwt, &pop_key, repo_did)
            .map_err(|e| format!("sign Space getBlob credential PoP: {e}"))?;
        let query = format!(
            "cid={}&repo={}&space={}",
            urlencoding::encode(cid),
            urlencoding::encode(repo_did),
            urlencoding::encode(space.as_str()),
        );
        let read_body = serde_json::to_vec(&serde_json::json!({
            "actorDeviceId": device_id,
            "targetDid": repo_did,
            "nsid": "com.atproto.space.getBlob",
            "query": query,
            "credential": credential_jwt,
            "spaceAudience": signed.atproto_space_audience,
            "signatureInput": signed.signature_input,
            "signature": signed.signature,
        }))
        .map_err(|e| format!("encode relaySpaceRead body: {e}"))?;
        let blob_resp = self
            .transport
            .execute_http(PlatformHttpRequest {
                method: "POST".to_string(),
                url: format!(
                    "{}/xrpc/blue.catbird.chat.relaySpaceRead",
                    home_ds_endpoint.trim_end_matches('/'),
                ),
                headers: vec![PlatformHttpHeader {
                    name: "content-type".to_string(),
                    value: "application/json".to_string(),
                }],
                body: Some(read_body),
            })
            .map_err(|e| format!("relaySpaceRead(getBlob) failed: {e}"))?;
        if !(200..300).contains(&blob_resp.status) {
            return Err(format!(
                "relaySpaceRead(getBlob) returned HTTP {}: {}",
                blob_resp.status,
                String::from_utf8_lossy(&blob_resp.body)
            ));
        }

        if blob_resp.body.len() > MAX_ATTACHMENT_BYTES + AEAD_OVERHEAD_BYTES {
            return Err(format!(
                "attachment ciphertext ({} bytes) exceeds maximum allowed ({MAX_ATTACHMENT_BYTES} bytes)",
                blob_resp.body.len()
            ));
        }
        if let Some(sz) = declared_size.filter(|s| *s > 0)
            && blob_resp.body.len() as u64 > sz.saturating_add(AEAD_OVERHEAD_BYTES as u64)
        {
            return Err(format!(
                "attachment ciphertext ({} bytes) exceeds declared size ({sz} bytes)",
                blob_resp.body.len()
            ));
        }

        let plaintext = decrypt_blob(&blob_resp.body, key, iv, expected_sha256_hex)
            .map_err(|e| format!("decrypt Space attachment failed: {e}"))?;
        if plaintext.len() > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "decrypted attachment ({} bytes) exceeds maximum allowed ({MAX_ATTACHMENT_BYTES} bytes)",
                plaintext.len()
            ));
        }
        if let Some(sz) = declared_size.filter(|s| *s > 0)
            && plaintext.len() as u64 > sz
        {
            return Err(format!(
                "decrypted attachment ({} bytes) exceeds declared size ({sz} bytes)",
                plaintext.len()
            ));
        }
        Ok(plaintext)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_image_message(
        &self,
        did: &str,
        conversation_id: &str,
        content: &str,
        data: Vec<u8>,
        content_type: String,
        width: u32,
        height: u32,
        alt_text: Option<String>,
    ) -> Result<catbird_mls::storage::MessageRow, String> {
        let uploaded =
            self.upload_conversation_attachment(did, conversation_id, data, content_type)?;
        let embed = MLSEmbedData::image(MLSImageEmbed {
            blob_id: uploaded.locator,
            key: uploaded.symmetric_key,
            iv: uploaded.iv,
            sha256: hex::encode(&uploaded.ciphertext_sha256),
            content_type: uploaded.mime_type,
            size: uploaded.ciphertext_size as usize,
            width,
            height,
            alt_text,
            blurhash: None,
        })
        .map_err(|e| format!("build image embed: {e}"))?;
        let payload = MLSMessagePayload::text_with_embed(content, embed);
        let payload_json =
            serde_json::to_string(&payload).map_err(|e| format!("serialize image payload: {e}"))?;
        self.send_message(did, conversation_id, &payload_json)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_voice_message(
        &self,
        did: &str,
        conversation_id: &str,
        audio_data: Vec<u8>,
        duration_ms: u64,
        waveform: Vec<f32>,
        content_type: String,
        transcript: Option<String>,
    ) -> Result<catbird_mls::storage::MessageRow, String> {
        if audio_data.is_empty() {
            return Err("Voice recording is empty".to_string());
        }
        if audio_data.len() > crate::media_voice::VOICE_PLAINTEXT_MAX_BYTES {
            return Err(format!(
                "Voice message too large (max {} bytes plaintext)",
                crate::media_voice::VOICE_PLAINTEXT_MAX_BYTES
            ));
        }
        let mime = if content_type.trim().is_empty() {
            crate::media_voice::VOICE_OGG_OPUS_MIME.to_string()
        } else {
            content_type
        };
        if mime.to_ascii_lowercase().starts_with("audio/ogg") && !audio_data.starts_with(b"OggS") {
            return Err(
                "Voice payload must be raw unencrypted Ogg/Opus (missing OggS header; do not pass pre-encrypted ciphertext)"
                    .to_string(),
            );
        }
        // CRITICAL: Pass raw unencrypted `audio_data` (`prepared.opus_data`) so
        // `upload_conversation_attachment` encrypts it exactly once (AES-256-GCM).
        let uploaded =
            self.upload_conversation_attachment(did, conversation_id, audio_data, mime)?;
        let embed = MLSEmbedData::audio(MLSAudioEmbed {
            blob_id: uploaded.locator,
            key: uploaded.symmetric_key,
            iv: uploaded.iv,
            sha256: hex::encode(&uploaded.ciphertext_sha256),
            content_type: uploaded.mime_type,
            size: uploaded.ciphertext_size,
            duration_ms: duration_ms.max(1),
            waveform,
            transcript,
        })
        .map_err(|e| format!("build voice embed: {e}"))?;
        let payload = MLSMessagePayload::text_with_embed("", embed);
        let payload_json =
            serde_json::to_string(&payload).map_err(|e| format!("serialize voice payload: {e}"))?;
        self.send_message(did, conversation_id, &payload_json)
    }

    pub fn get_read_state(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Option<MailboxReadStateRecord>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .get_read_state(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Record the visible read point locally. The SDK coalesces pending mailbox updates
    /// in the same transaction and publishes them on the next archive flush.
    pub(crate) fn mark_conversation_read(
        &self,
        did: &str,
        conversation_id: &str,
        through_seq: i64,
    ) -> Result<(), String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        self.open_or_get_client(&actor_did)?
            .mark_conversation_read(conversation_id, through_seq)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn advance_read_state(
        &self,
        did: &str,
        conversation_id: &str,
        candidate_seq: u64,
    ) -> Result<MailboxReadStateRecord, String> {
        let normalized = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
        let wm_key = (normalized, conversation_id.to_owned());
        if let Ok(wm) = self.read_state_watermarks.lock()
            && let Some(cached) = wm.get(&wm_key)
            && candidate_seq <= cached.read_through_seq
        {
            return Ok(cached.clone());
        }
        let client = self.open_or_get_client(did)?;
        let out = client
            .advance_read_state(conversation_id, candidate_seq)
            .map_err(|e| e.to_string())?;
        if let Ok(mut wm) = self.read_state_watermarks.lock() {
            wm.insert(wm_key, out.clone());
        }
        Ok(out)
    }

    pub fn list_read_states(&self, did: &str) -> Result<Vec<MailboxReadStateRecord>, String> {
        let normalized = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
        let client = self.open_or_get_client(did)?;
        let records = client.list_read_states().map_err(|e| e.to_string())?;
        if let Ok(mut wm) = self.read_state_watermarks.lock() {
            for rec in &records {
                wm.insert(
                    (normalized.clone(), rec.conversation_id.clone()),
                    rec.clone(),
                );
            }
        }
        Ok(records)
    }

    pub fn flush_labyrinth_queue(&self, did: &str) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        client.flush_labyrinth_queue().map_err(|e| e.to_string())
    }

    #[allow(clippy::type_complexity)]
    pub fn list_conversations_detailed(
        &self,
        did: &str,
        limit: u32,
    ) -> Result<
        Vec<(
            catbird_mls::storage::ConversationRow,
            Vec<String>,
            Option<catbird_mls::storage::GroupMetadataRow>,
            Option<catbird_mls::storage::MessageRow>,
            Option<String>,
        )>,
        String,
    > {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        let rows = client
            .list_conversations(None, limit)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let mut members = client
                .list_members(&row.conversation_id)
                .unwrap_or_default();
            let meta = client
                .get_group_metadata(&row.conversation_id)
                .ok()
                .flatten();
            let recent_msgs = client
                .list_messages(&row.conversation_id, None, 50)
                .unwrap_or_default();
            if members.is_empty() && !recent_msgs.is_empty() {
                let mut seen = BTreeSet::new();
                for msg in &recent_msgs {
                    let sender = msg.sender_did.trim();
                    if !sender.is_empty() && seen.insert(sender.to_owned()) {
                        members.push(sender.to_owned());
                    }
                }
                let self_did =
                    normalize_account_did(&actor_did).unwrap_or_else(|_| actor_did.clone());
                if !self_did.is_empty() && seen.insert(self_did.clone()) {
                    members.push(self_did);
                }
            }
            let (conversation_kind, last_msg) = client
                .db()
                .read_tx(|tx| {
                    let kind =
                        tx.get_account_meta(&format!("conversation_kind:{}", row.conversation_id))?;
                    let mut stmt = tx
                        .conn()
                        .prepare(
                            "SELECT message_id, conversation_id, group_id, epoch, seq, \
                             sender_did, sender_device_id, plaintext_json, created_at_ms, is_own \
                             FROM messages WHERE conversation_id = ?1 \
                             ORDER BY seq DESC, message_id DESC",
                        )
                        .map_err(|e| MLSError::Internal(e.to_string()))?;
                    let rows = stmt
                        .query_map(rusqlite::params![&row.conversation_id], |r| {
                            Ok(catbird_mls::storage::MessageRow {
                                message_id: r.get(0)?,
                                conversation_id: r.get(1)?,
                                group_id: r.get(2)?,
                                epoch: r.get(3)?,
                                seq: r.get(4)?,
                                sender_did: r.get(5)?,
                                sender_device_id: r.get(6)?,
                                plaintext_json: r.get(7)?,
                                created_at_ms: r.get(8)?,
                                is_own: r.get::<_, i64>(9)? != 0,
                            })
                        })
                        .map_err(|e| MLSError::Internal(e.to_string()))?;
                    for row_res in rows {
                        let m = row_res.map_err(|e| MLSError::Internal(e.to_string()))?;
                        if is_displayable_message_payload(&m.plaintext_json) {
                            return Ok((kind, Some(m)));
                        }
                    }
                    Ok((kind, None))
                })
                .unwrap_or((None, None));
            out.push((row, members, meta, last_msg, conversation_kind));
        }
        Ok(out)
    }

    pub fn create_group_detailed(
        &self,
        did: &str,
        name: String,
        member_dids: Vec<String>,
        description: Option<String>,
    ) -> Result<
        (
            catbird_mls::storage::ConversationRow,
            Vec<String>,
            Option<catbird_mls::storage::GroupMetadataRow>,
        ),
        String,
    > {
        let client = self.open_or_get_client(did)?;
        let conversation_id = uuid::Uuid::new_v4().hyphenated().to_string();
        let sequencer_did = Self::home_ds_did();
        let title_opt = if name.trim().is_empty() {
            None
        } else {
            Some(name)
        };
        let row = client
            .create_group(
                &conversation_id,
                &sequencer_did,
                member_dids,
                title_opt,
                description,
            )
            .map_err(|e| e.to_string())?;
        let members = client
            .list_members(&row.conversation_id)
            .unwrap_or_default();
        let meta = client
            .get_group_metadata(&row.conversation_id)
            .ok()
            .flatten();
        Ok((row, members, meta))
    }

    pub fn send_message(
        &self,
        did: &str,
        conversation_id: &str,
        content: &str,
    ) -> Result<catbird_mls::storage::MessageRow, String> {
        self.require_no_departed_members(did, conversation_id)?;
        let client = self.open_or_get_client(did)?;
        let message_id = uuid::Uuid::new_v4().hyphenated().to_string();
        let row = client
            .send_message(conversation_id, &message_id, content)
            .map_err(|e| e.to_string())?;
        // Replenish the 1-slot pre-warmed `sendMessage` service-auth token (`WP-4`) and flush
        // queued Labyrinth archive records asynchronously off the send IPC critical path.
        let transport_for_warm = self.transport.clone();
        desktop_http_runtime().spawn(async move {
            let _ = transport_for_warm.warm_send_service_auth_async().await;
        });
        std::thread::spawn(move || {
            let _ = client.flush_labyrinth_queue();
        });
        Ok(row)
    }

    pub async fn warm_send_service_auth(&self, did: &str) -> Result<bool, String> {
        if !self.is_opted_in(did) {
            return Ok(false);
        }
        let transport = self.transport.clone();
        desktop_http_runtime()
            .spawn(async move { transport.warm_send_service_auth_async().await })
            .await
            .map_err(|e| format!("warm_send_service_auth join error: {e}"))?
    }

    pub fn list_messages(
        &self,
        did: &str,
        conversation_id: &str,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<Vec<catbird_mls::storage::MessageRow>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_messages(conversation_id, before_seq, limit)
            .map_err(|e| e.to_string())
    }

    /// Queries up to `limit` **displayable** messages plus folded reactions and per-message
    /// `collapsed_by_local_block` flags for workspace `#channel` conversations (`Spec §6.1`).
    #[allow(clippy::type_complexity)]
    pub fn list_displayable_messages_reactions_and_blocks(
        &self,
        did: &str,
        conversation_id: &str,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<
        (
            Vec<(catbird_mls::storage::MessageRow, bool)>,
            HashMap<String, HashMap<String, Vec<String>>>,
        ),
        String,
    > {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        let cap = limit.max(1) as usize;
        client
            .db()
            .read_tx(|tx| {
                let conn = tx.conn();
                let is_channel = tx
                    .get_account_meta(&format!("conversation_kind:{conversation_id}"))?
                    .is_some_and(|k| k == "channel");
                let blocked_set: BTreeSet<String> = if is_channel {
                    tx.get_account_meta(catbird_mls::workspaces::LOCAL_BLOCKED_DIDS_META_KEY)?
                        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|d| d.trim().to_ascii_lowercase())
                        .collect()
                } else {
                    BTreeSet::new()
                };
                let mut displayable = Vec::with_capacity(cap);
                let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<catbird_mls::storage::MessageRow> {
                    Ok(catbird_mls::storage::MessageRow {
                        message_id: row.get(0)?,
                        conversation_id: row.get(1)?,
                        group_id: row.get(2)?,
                        epoch: row.get(3)?,
                        seq: row.get(4)?,
                        sender_did: row.get(5)?,
                        sender_device_id: row.get(6)?,
                        plaintext_json: row.get(7)?,
                        created_at_ms: row.get(8)?,
                        is_own: row.get::<_, i64>(9)? != 0,
                    })
                };

                if let Some(before) = before_seq {
                    let mut stmt = conn
                        .prepare(
                            "SELECT message_id, conversation_id, group_id, epoch, seq, \
                             sender_did, sender_device_id, plaintext_json, created_at_ms, is_own \
                             FROM messages \
                             WHERE conversation_id = ?1 AND seq < ?2 \
                             ORDER BY seq DESC, message_id DESC",
                        )
                        .map_err(|e| MLSError::Internal(e.to_string()))?;
                    let rows = stmt
                        .query_map(rusqlite::params![conversation_id, before], map_row)
                        .map_err(|e| MLSError::Internal(e.to_string()))?;
                    for row_res in rows {
                        let row = row_res.map_err(|e| MLSError::Internal(e.to_string()))?;
                        if is_displayable_message_payload(&row.plaintext_json) {
                            let sender_norm = normalize_sender_did(&row.sender_did).to_ascii_lowercase();
                            let collapsed = is_channel && !row.is_own && blocked_set.contains(&sender_norm);
                            displayable.push((row, collapsed));
                            if displayable.len() >= cap {
                                break;
                            }
                        }
                    }
                } else {
                    let mut stmt = conn
                        .prepare(
                            "SELECT message_id, conversation_id, group_id, epoch, seq, \
                             sender_did, sender_device_id, plaintext_json, created_at_ms, is_own \
                             FROM messages \
                             WHERE conversation_id = ?1 \
                             ORDER BY seq DESC, message_id DESC",
                        )
                        .map_err(|e| MLSError::Internal(e.to_string()))?;
                    let rows = stmt
                        .query_map(rusqlite::params![conversation_id], map_row)
                        .map_err(|e| MLSError::Internal(e.to_string()))?;
                    for row_res in rows {
                        let row = row_res.map_err(|e| MLSError::Internal(e.to_string()))?;
                        if is_displayable_message_payload(&row.plaintext_json) {
                            let sender_norm = normalize_sender_did(&row.sender_did).to_ascii_lowercase();
                            let collapsed = is_channel && !row.is_own && blocked_set.contains(&sender_norm);
                            displayable.push((row, collapsed));
                            if displayable.len() >= cap {
                                break;
                            }
                        }
                    }
                }
                displayable.reverse();

                let folded = fold_reactions_in_tx(conn, conversation_id)?;
                Ok((displayable, folded))
            })
            .map_err(|e| e.to_string())
    }

    /// Queries up to `limit` **displayable** messages (excluding `Reaction`, `Edit`,
    /// `ReadReceipt`, `Typing`, `DeliveryAck`, `RecoveryRequest`, and `Unknown`) plus ALL reactions for `conversation_id`
    /// folded deterministically in ascending `(seq, message_id)` order across pages.
    #[allow(clippy::type_complexity)]
    pub fn list_displayable_messages_and_reactions(
        &self,
        did: &str,
        conversation_id: &str,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<
        (
            Vec<catbird_mls::storage::MessageRow>,
            HashMap<String, HashMap<String, Vec<String>>>,
        ),
        String,
    > {
        let (rows_with_blocks, folded) = self.list_displayable_messages_reactions_and_blocks(
            did,
            conversation_id,
            before_seq,
            limit,
        )?;
        Ok((
            rows_with_blocks.into_iter().map(|(row, _)| row).collect(),
            folded,
        ))
    }

    /// Scans recent displayable messages and reaction rows across all local conversations
    /// so the realtime stream loop can emit `IncomingMessage` / `Reaction` events.
    #[allow(clippy::type_complexity)]
    pub(crate) fn scan_recent_messages_and_reactions(
        &self,
        did: &str,
    ) -> Result<
        (
            Vec<(
                catbird_mls::storage::MessageRow,
                HashMap<String, Vec<String>>,
                bool,
            )>,
            Vec<(String, String, String, String, String, String)>,
        ),
        String,
    > {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        let convos = client
            .list_conversations(None, 200)
            .map_err(|e| e.to_string())?;
        client
            .db()
            .read_tx(|tx| {
                let conn = tx.conn();
                let blocked_set: BTreeSet<String> = tx
                    .get_account_meta(catbird_mls::workspaces::LOCAL_BLOCKED_DIDS_META_KEY)?
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|d| d.trim().to_ascii_lowercase())
                    .collect();
                let mut displayable_out = Vec::new();
                let mut reaction_out = Vec::new();
                for convo in convos {
                    let cid = &convo.conversation_id;
                    let is_channel = tx
                        .get_account_meta(&format!("conversation_kind:{cid}"))?
                        .is_some_and(|k| k == "channel");
                    let folded = fold_reactions_in_tx(conn, cid)?;
                    let mut recent = tx.list_messages(cid, None, 25)?;
                    recent.sort_by(|a, b| {
                        a.seq
                            .cmp(&b.seq)
                            .then_with(|| a.message_id.cmp(&b.message_id))
                    });
                    for row in recent {
                        if let Ok(payload) =
                            serde_json::from_str::<MLSMessagePayload>(&row.plaintext_json)
                            && payload.message_type
                                == catbird_mls::payload_types::MLSMessageType::Reaction
                            && let Some(rx) = payload.reaction
                        {
                            let action = match rx.action {
                                catbird_mls::payload_types::ReactionAction::Add => "add",
                                catbird_mls::payload_types::ReactionAction::Remove => "remove",
                            };
                            reaction_out.push((
                                row.conversation_id,
                                row.message_id,
                                normalize_sender_did(&row.sender_did),
                                rx.message_id,
                                rx.emoji,
                                action.to_string(),
                            ));
                            continue;
                        }
                        if is_displayable_message_payload(&row.plaintext_json) {
                            let rx_map = folded.get(&row.message_id).cloned().unwrap_or_default();
                            let sender_norm =
                                normalize_sender_did(&row.sender_did).to_ascii_lowercase();
                            let collapsed =
                                is_channel && !row.is_own && blocked_set.contains(&sender_norm);
                            displayable_out.push((row, rx_map, collapsed));
                        }
                    }
                }
                Ok((displayable_out, reaction_out))
            })
            .map_err(|e| e.to_string())
    }

    pub fn prepare_subscription_ticket(&self, did: &str) -> Result<String, String> {
        let client = self.open_or_get_client(did)?;
        client
            .prepare_subscription_ticket()
            .map_err(|e| e.to_string())
    }

    pub fn apply_realtime_event_frame(&self, did: &str, frame_bytes: &[u8]) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        client
            .apply_realtime_event_frame(frame_bytes)
            .map_err(|e| e.to_string())
    }

    pub fn publish_typing(
        &self,
        did: &str,
        conversation_id: &str,
        is_typing: bool,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .publish_typing(conversation_id, is_typing)
            .map_err(|e| e.to_string())
    }

    pub fn list_members(&self, did: &str, conversation_id: &str) -> Result<Vec<String>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_members(conversation_id)
            .map_err(|e| e.to_string())
    }

    fn load_verified_roster_roles(
        client: &catbird_mls::CatbirdMlsClient,
        conversation_id: &str,
    ) -> HashMap<String, String> {
        let trimmed = conversation_id.trim();
        let canonical = uuid::Uuid::parse_str(trimmed)
            .map(|u| u.hyphenated().to_string())
            .unwrap_or_else(|_| trimmed.to_string());
        let roster_json = client
            .db()
            .read_tx(|tx| {
                let key = catbird_mls::client::chat_wire::conversation_roster_key(&canonical);
                if let Some(raw) = tx.get_account_meta(&key)? {
                    return Ok(Some(raw));
                }
                if canonical != trimmed {
                    let raw_key = catbird_mls::client::chat_wire::conversation_roster_key(trimmed);
                    return tx.get_account_meta(&raw_key);
                }
                Ok(None)
            })
            .ok()
            .flatten();
        roster_json
            .as_deref()
            .map(derive_member_roles_from_verified_roster_json)
            .unwrap_or_default()
    }

    pub fn list_members_with_roles(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let members = self.list_members(did, conversation_id)?;
        self.attach_verified_member_roles(did, conversation_id, members)
    }

    pub fn change_participant_role(
        &self,
        did: &str,
        conversation_id: &str,
        target_did: &str,
        role: catbird_mls::groups::lifecycle::MemberRole,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .change_participant_role(conversation_id, target_did, role)
            .map_err(|e| e.to_string())
    }

    /// The caller's own role from the verified roster, falling back to the group's
    /// stored metadata while no roster row exists yet.
    pub(crate) fn verified_caller_role(
        &self,
        client: &CatbirdMlsClient,
        did: &str,
        conversation_id: &str,
    ) -> Result<catbird_mls::groups::lifecycle::MemberRole, String> {
        use catbird_mls::groups::lifecycle::MemberRole;
        let normalized_self = normalize_account_did(did).map_err(|e| e.to_string())?;
        let verified_roles = Self::load_verified_roster_roles(client, conversation_id);
        if let Some(role) = verified_roles.get(&normalized_self.trim().to_ascii_lowercase()) {
            return Ok(match role.as_str() {
                "admin" => MemberRole::Admin,
                "moderator" => MemberRole::Moderator,
                _ => MemberRole::Member,
            });
        }
        Ok(match client.get_group_metadata(conversation_id) {
            Ok(Some(meta_row)) => derive_caller_member_role_from_metadata_json(
                &meta_row.metadata_json,
                &normalized_self,
            ),
            _ => MemberRole::Member,
        })
    }

    pub(crate) fn attach_verified_member_roles(
        &self,
        did: &str,
        conversation_id: &str,
        member_dids: Vec<String>,
    ) -> Result<Vec<(String, String)>, String> {
        let client = self.open_or_get_client(did)?;
        let roles = Self::load_verified_roster_roles(&client, conversation_id);
        Ok(member_dids
            .into_iter()
            .map(|member_did| {
                let role = roles
                    .get(&member_did.trim().to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| "member".to_string());
                (member_did, role)
            })
            .collect())
    }

    pub fn add_group_members(
        &self,
        did: &str,
        conversation_id: &str,
        member_dids: Vec<String>,
    ) -> Result<catbird_mls::storage::ConversationRow, String> {
        let client = self.open_or_get_client(did)?;
        client
            .add_group_members(conversation_id, member_dids)
            .map_err(|e| e.to_string())
    }

    pub fn remove_group_member(
        &self,
        did: &str,
        conversation_id: &str,
        target_did: &str,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        let caller_role = self.verified_caller_role(&client, did, conversation_id)?;
        client
            .remove_group_member(caller_role, conversation_id, target_did)
            .map_err(|e| e.to_string())
    }

    pub fn get_group_metadata(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Option<catbird_mls::storage::GroupMetadataRow>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .get_group_metadata(conversation_id)
            .map_err(|e| e.to_string())
    }

    pub fn snapshot_group_metadata_before_reset(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Option<GroupMetadataSnapshot>, String> {
        let client = self.open_or_get_client(did)?;
        let Some(row) = client
            .get_group_metadata(conversation_id)
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let snapshot = GroupMetadataSnapshot {
            title: row.title.clone().unwrap_or_default(),
            description: row.description.clone().unwrap_or_default(),
            space_avatar: catbird_mls::client::chat_wire::space_avatar_from_metadata_row(&row),
        };
        let normalized = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
        if let Ok(mut guard) = self.pre_reset_metadata.lock() {
            guard.insert((normalized, conversation_id.to_string()), snapshot.clone());
        }
        Ok(Some(snapshot))
    }

    pub fn reset_conversation_with_metadata_republish(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<catbird_mls::storage::ConversationRow, String> {
        let pre_meta = self.snapshot_group_metadata_before_reset(did, conversation_id)?;
        let client = self.open_or_get_client(did)?;
        let reset_row = client
            .reset_conversation(conversation_id)
            .map_err(|e| e.to_string())?;
        if let Some(meta) = pre_meta
            && (!meta.title.is_empty()
                || !meta.description.is_empty()
                || meta.space_avatar.is_some())
        {
            client
                .update_group_metadata(
                    conversation_id,
                    meta.title,
                    meta.description,
                    meta.space_avatar,
                )
                .map_err(|e| e.to_string())?;
            let normalized = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
            if let Ok(mut guard) = self.pre_reset_metadata.lock() {
                guard.remove(&(normalized, conversation_id.to_string()));
            }
        }
        Ok(reset_row)
    }

    pub fn republish_group_metadata(&self, did: &str, conversation_id: &str) -> Result<(), String> {
        let normalized = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
        let cached = self
            .pre_reset_metadata
            .lock()
            .ok()
            .and_then(|mut guard| guard.remove(&(normalized, conversation_id.to_string())));
        let snapshot = match cached {
            Some(snap) => Some(snap),
            None => self.snapshot_group_metadata_before_reset(did, conversation_id)?,
        };
        let Some(meta) = snapshot else {
            return Ok(());
        };
        if meta.title.is_empty() && meta.description.is_empty() && meta.space_avatar.is_none() {
            return Ok(());
        }
        let client = self.open_or_get_client(did)?;
        client
            .update_group_metadata(
                conversation_id,
                meta.title,
                meta.description,
                meta.space_avatar,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn get_quarantine_state(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Option<crate::types::QuarantineStateView>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .db()
            .read_tx(|tx| read_quarantine_state_in_tx(tx.conn(), conversation_id))
            .map_err(|e| e.to_string())
    }

    pub(crate) fn list_quarantined_conversations(
        &self,
        did: &str,
    ) -> Result<Vec<(String, crate::types::QuarantineStateView)>, String> {
        let client = self.open_or_get_client(did)?;
        let convos = client
            .list_conversations(None, 200)
            .map_err(|e| e.to_string())?;
        client
            .db()
            .read_tx(|tx| {
                let mut out = Vec::new();
                for row in convos {
                    if let Some(state) =
                        read_quarantine_state_in_tx(tx.conn(), &row.conversation_id)?
                    {
                        out.push((row.conversation_id, state));
                    }
                }
                Ok(out)
            })
            .map_err(|e| e.to_string())
    }

    pub fn update_group_metadata(
        &self,
        did: &str,
        conversation_id: &str,
        title: String,
        description: String,
    ) -> Result<catbird_mls::storage::GroupMetadataRow, String> {
        let client = self.open_or_get_client(did)?;
        client
            .update_group_metadata(conversation_id, title, description, None)
            .map_err(|e| e.to_string())
    }

    pub fn list_requests(
        &self,
        did: &str,
        consent_filter: Option<&str>,
    ) -> Result<Vec<catbird_mls::storage::RequestRow>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_requests(consent_filter)
            .map_err(|e| e.to_string())
    }

    pub fn accept_direct_request(&self, did: &str, request_id: &str) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .accept_direct_request(request_id)
            .map_err(|e| e.to_string())
    }

    pub fn decline_direct_request(&self, did: &str, request_id: &str) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .decline_direct_request(request_id)
            .map_err(|e| e.to_string())
    }

    pub fn acknowledge_entries_up_to(
        &self,
        did: &str,
        conversation_id: &str,
        up_to_seq: i64,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .acknowledge_entries_up_to(conversation_id, up_to_seq)
            .map_err(|e| e.to_string())
    }

    pub async fn contact_invite_policy(&self, did: &str) -> Result<Option<String>, String> {
        let client = &self.transport.direct_client;
        let pds = resolve_did_pds_endpoint(client, did)
            .await
            .map_err(|err| err.to_string())?;
        let mut response = client
            .get(format!(
                "{}/xrpc/com.atproto.repo.getRecord",
                pds.trim_end_matches('/')
            ))
            .query(&[
                ("repo", did),
                ("collection", "blue.catbird.chat.declaration"),
                ("rkey", "self"),
            ])
            .send()
            .await
            .map_err(|_| "Could not read the contact's invite settings.")?;
        if matches!(response.status().as_u16(), 400 | 404) {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err("Could not read the contact's invite settings.".into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the contact's invite settings.")?
        {
            if body.len() + chunk.len() > 16 * 1024 {
                return Err("Contact invite settings exceeded the response limit.".into());
            }
            body.extend_from_slice(&chunk);
        }
        let record: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| "Could not parse the contact's invite settings.")?;
        Ok(record["value"]["allowIncoming"]
            .as_str()
            .filter(|value| matches!(*value, "all" | "none" | "following"))
            .map(str::to_owned))
    }

    pub fn parse_invite_link_url(raw_url_or_fragment: &str) -> Result<ParsedInviteLinkDto, String> {
        parse_invite_link_url(raw_url_or_fragment).map_err(|e| e.to_string())
    }

    pub fn create_invite_link(
        &self,
        did: &str,
        input: CreateInviteLinkInput,
    ) -> Result<InviteLinkInfo, String> {
        let client = self.open_or_get_client(did)?;
        client.create_invite_link(input).map_err(|e| e.to_string())
    }

    pub fn revoke_invite_link(
        &self,
        did: &str,
        conversation_id: &str,
        invite_link_id: &str,
    ) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .revoke_invite_link(conversation_id, invite_link_id)
            .map_err(|e| e.to_string())
    }

    pub fn preview_invite_link(
        &self,
        did: Option<&str>,
        raw_url_or_fragment: &str,
    ) -> Result<InviteLinkPreviewInfo, String> {
        if let Some(account_did) = did
            && self.is_opted_in(account_did)
            && let Ok(client) = self.open_or_get_client(account_did)
        {
            return client
                .preview_invite_link(raw_url_or_fragment)
                .map_err(|e| e.to_string());
        }
        Self::preview_invite_link_public(&self.transport, raw_url_or_fragment)
    }

    fn preview_invite_link_public(
        transport: &DesktopTransport,
        raw_url_or_fragment: &str,
    ) -> Result<InviteLinkPreviewInfo, String> {
        let trimmed = raw_url_or_fragment.trim();
        let parsed = if trimmed.contains("://") {
            invite_link::decode_invite_link_url(trimmed)
        } else {
            invite_link::decode_invite_link_fragment(trimmed)
        }
        .map_err(|e| e.to_string())?;
        let keys = invite_link::derive_invite_link_keys(&parsed.invite_secret);
        let url = if let Some(host) = parsed.sequencer_did.strip_prefix("did:web:") {
            let host_decoded = host.replace("%3A", ":").replace("%3a", ":");
            format!(
                "https://{host_decoded}/xrpc/blue.catbird.chat.getInviteLinkPreview?inviteLinkId={}",
                urlencoding::encode(&parsed.invite_link_id)
            )
        } else {
            let base = Self::home_ds_endpoint();
            format!(
                "{}/xrpc/blue.catbird.chat.getInviteLinkPreview?inviteLinkId={}&sequencerDid={}",
                base.trim_end_matches('/'),
                urlencoding::encode(&parsed.invite_link_id),
                urlencoding::encode(&parsed.sequencer_did)
            )
        };
        let client = transport.client.clone();
        let (status, bytes) = desktop_http_runtime().block_on(async move {
            let resp = client
                .get(&url)
                .header("Accept", "application/json")
                .send()
                .await
                .map_err(|e| format!("GET getInviteLinkPreview failed: {e}"))?;
            let status = resp.status().as_u16();
            let body = resp
                .bytes()
                .await
                .map_err(|e| format!("read getInviteLinkPreview body: {e}"))?
                .to_vec();
            Ok::<_, String>((status, body))
        })?;
        if !(200..300).contains(&status) {
            return Err(format!(
                "GET blue.catbird.chat.getInviteLinkPreview returned HTTP {status}: {}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        let val: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("parse getInviteLinkPreview response: {e}"))?;
        let active = val["active"]
            .as_bool()
            .ok_or_else(|| "getInviteLinkPreview missing active boolean".to_string())?;
        if !active {
            return Ok(InviteLinkPreviewInfo {
                invite_link_id: parsed.invite_link_id,
                sequencer_did: parsed.sequencer_did,
                active: false,
                inactive_reason: val
                    .get("inactiveReason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                mode: None,
                conversation_id: None,
                title: None,
                description: None,
                inviter_handle: None,
                member_count: None,
                expires_at: None,
                restricted_by_allowlist: false,
            });
        }
        let decode_json_bytes =
            |v: Option<&serde_json::Value>, field: &str| -> Result<Vec<u8>, String> {
                let v = v.ok_or_else(|| format!("active preview missing {field}"))?;
                let b64 = v
                    .as_str()
                    .or_else(|| v.get("$bytes").and_then(serde_json::Value::as_str))
                    .ok_or_else(|| format!("active preview invalid {field}"))?;
                BASE64_STANDARD
                    .decode(b64)
                    .map_err(|e| format!("decode {field} base64: {e}"))
            };
        let ct = decode_json_bytes(val.get("encryptedPreview"), "encryptedPreview")?;
        let nonce = decode_json_bytes(val.get("previewNonce"), "previewNonce")?;
        let decrypted = invite_link::decrypt_invite_preview(
            &keys.preview_key,
            &nonce,
            &parsed.invite_link_id,
            &parsed.sequencer_did,
            &ct,
        )
        .map_err(|e| e.to_string())?;
        let mode = val
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .map(invite_link::InviteLinkMode::from_wire_str)
            .transpose()
            .map_err(|e| e.to_string())?
            .map(InviteLinkModeDto::from);
        let member_count = val
            .get("memberCount")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let expires_at = val
            .get("expiresAt")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let restricted_by_allowlist = val
            .get("restrictedByAllowlist")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        Ok(InviteLinkPreviewInfo {
            invite_link_id: parsed.invite_link_id,
            sequencer_did: parsed.sequencer_did,
            active: true,
            inactive_reason: None,
            mode,
            conversation_id: Some(decrypted.conversation_id),
            title: Some(decrypted.title),
            description: decrypted.description,
            inviter_handle: decrypted.inviter_handle,
            member_count,
            expires_at,
            restricted_by_allowlist,
        })
    }

    pub fn list_invite_links(
        &self,
        did: &str,
        conversation_id: &str,
        include_revoked: bool,
    ) -> Result<Vec<InviteLinkInfo>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_invite_links(conversation_id, include_revoked)
            .map_err(|e| e.to_string())
    }

    pub fn redeem_invite_link(
        &self,
        did: &str,
        raw_url_or_fragment: &str,
    ) -> Result<RedeemInviteLinkResult, String> {
        let client = self.open_or_get_client(did)?;
        client
            .redeem_invite_link(raw_url_or_fragment)
            .map_err(|e| e.to_string())
    }

    pub fn resolve_join_request(
        &self,
        did: &str,
        conversation_id: &str,
        join_request_id: &str,
        approve: bool,
    ) -> Result<ResolveJoinRequestResult, String> {
        let client = self.open_or_get_client(did)?;
        client
            .resolve_join_request(conversation_id, join_request_id, approve)
            .map_err(|e| e.to_string())
    }

    pub fn withdraw_join_request(
        &self,
        did: &str,
        conversation_id: &str,
        sequencer_did: &str,
        join_request_id: &str,
    ) -> Result<OwnJoinRequestInfo, String> {
        let client = self.open_or_get_client(did)?;
        client
            .withdraw_join_request(conversation_id, sequencer_did, join_request_id)
            .map_err(|e| e.to_string())
    }

    pub fn list_join_requests(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Vec<JoinRequestInfo>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_join_requests(conversation_id)
            .map_err(|e| e.to_string())
    }

    pub fn list_own_join_requests(
        &self,
        did: &str,
        include_resolved: bool,
    ) -> Result<Vec<OwnJoinRequestInfo>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_own_join_requests(include_resolved)
            .map_err(|e| e.to_string())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Atmosphere Group Workspaces & Encrypted `#channels` (`catbird_mls::WorkspaceClient`)
    // ─────────────────────────────────────────────────────────────────────────

    pub(crate) fn last_clean_check(&self, did: &str, conversation_id: &str) -> LastCleanCheck {
        self.clean_member_checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry((did.to_owned(), conversation_id.to_owned()))
            .or_default()
            .clone()
    }

    pub(crate) fn open_workspace_client(
        &self,
        did: &str,
    ) -> Result<(Arc<CatbirdMlsClient>, WorkspaceClient), String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        let ws = client.workspace_client();
        Ok((client, ws))
    }

    /// List chat-enabled Atmosphere Group workspaces for the signed-in account.
    pub fn list_workspaces(&self, did: &str) -> Result<Vec<WorkspaceSummary>, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        let workspaces = ws.list_workspaces().map_err(|e| e.to_string())?;
        for w in &workspaces {
            let _ = client.cache_workspace_host_hint(&w.group_did, &w.host_origin, &w.host_did);
        }
        Ok(workspaces)
    }

    /// List joined Atmosphere Groups that do not yet have `blue.catbird.chat.workspace/self`.
    pub fn list_joined_groups_without_channels(
        &self,
        did: &str,
    ) -> Result<Vec<JoinedGroupWithoutChannels>, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        let groups = ws
            .list_joined_groups_without_channels()
            .map_err(|e| e.to_string())?;
        for g in &groups {
            let _ = client.cache_workspace_host_hint(&g.group_did, &g.host_origin, &g.host_did);
        }
        Ok(groups)
    }

    /// Discover both chat-enabled workspaces and joined groups without channels in one pass,
    /// also reporting any locally bound workspace whose `group-host` could not be reached so the
    /// UI can show a non-blocking `"Workspace host unreachable"` banner while MLS chat continues.
    pub fn discover_workspaces(&self, did: &str) -> Result<WorkspaceDiscoverySnapshot, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        // One walk of every joined group answers both lists; asking for each list walks twice.
        let found = ws.discover_joined_groups().map_err(|e| e.to_string())?;
        let workspaces = found.workspaces;
        let groups_without_channels = found.without_channels;
        let mut reachable_groups: BTreeSet<String> = BTreeSet::new();
        for w in &workspaces {
            reachable_groups.insert(w.group_did.clone());
            let _ = client.cache_workspace_host_hint(&w.group_did, &w.host_origin, &w.host_did);
            if w.config.archive_indexer_did.is_some() {
                for ch in &w.channels {
                    let _ = client.set_channel_archive_indexer_config(
                        &ch.conversation_id,
                        w.config.archive_indexer_did.clone(),
                        None,
                    );
                }
            }
        }
        for g in &groups_without_channels {
            reachable_groups.insert(g.group_did.clone());
            let _ = client.cache_workspace_host_hint(&g.group_did, &g.host_origin, &g.host_did);
        }

        // Flag any locally bound workspace whose host did not answer discovery so the UI surfaces
        // a non-blocking `"Workspace host unreachable"` status banner.
        let mut unreachable_hosts = Vec::new();
        let mut seen_unreachable: BTreeSet<String> = BTreeSet::new();
        if let Ok(convos) = self.list_conversations_detailed(did, 200) {
            for (_, _, meta, _, _) in convos {
                let Some(binding) = meta
                    .as_ref()
                    .and_then(extract_workspace_binding_from_metadata_row)
                else {
                    continue;
                };
                if !reachable_groups.contains(&binding.group_did)
                    && seen_unreachable.insert(binding.group_did.clone())
                {
                    let host_origin = ws
                        .host_transport()
                        .resolve_group_host(&binding.group_did)
                        .ok()
                        .map(|h| h.host_origin);
                    unreachable_hosts.push(WorkspaceHostIssue {
                        group_did: binding.group_did,
                        host_origin,
                        message: "Workspace host unreachable — cached MLS channels remain active."
                            .to_string(),
                    });
                }
            }
        }

        Ok(WorkspaceDiscoverySnapshot {
            workspaces,
            groups_without_channels,
            unreachable_hosts,
        })
    }

    /// 1-tap Workspace creation via `org.atgrp.internal.createGroup` + `getGroupAuth`.
    pub fn create_workspace(
        &self,
        did: &str,
        input: CreateWorkspaceInput,
    ) -> Result<WorkspaceSummary, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        let summary = ws.create_workspace(input).map_err(|e| e.to_string())?;
        let _ = client.cache_workspace_host_hint(
            &summary.group_did,
            &summary.host_origin,
            &summary.host_did,
        );
        Ok(summary)
    }

    /// Enable encrypted `#channels` on an existing joined Atmosphere Group (admin-only).
    pub fn enable_channels_for_group(
        &self,
        did: &str,
        input: EnableChannelsInput,
    ) -> Result<WorkspaceSummary, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        let summary = ws
            .enable_channels_for_group(input)
            .map_err(|e| e.to_string())?;
        let _ = client.cache_workspace_host_hint(
            &summary.group_did,
            &summary.host_origin,
            &summary.host_did,
        );
        Ok(summary)
    }

    /// Create a new encrypted `#channel` in a workspace.
    pub fn create_channel(
        &self,
        did: &str,
        input: CreateChannelInput,
    ) -> Result<ChannelRecordDto, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.create_channel(input).map_err(format_mls_error)
    }

    /// Join a workspace `#channel` using its `{ inviteLinkId, inviteSecret }` Space record.
    pub fn join_channel(
        &self,
        did: &str,
        input: JoinChannelInput,
    ) -> Result<RedeemInviteLinkResult, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.join_channel(input).map_err(format_mls_error)
    }

    /// Create a sidebar `blue.catbird.chat.category` in `blue.catbird.chat.workspace/self`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_category(
        &self,
        did: &str,
        group_did: &str,
        host_origin: &str,
        host_did: &str,
        name: String,
        order: i64,
        collapsed_by_default: bool,
    ) -> Result<CategoryRecordDto, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.create_category(
            group_did,
            host_origin,
            host_did,
            name,
            order,
            collapsed_by_default,
        )
        .map_err(|e| e.to_string())
    }

    /// Update a channel's category assignment and/or sort order in its Space record.
    pub fn update_channel_category(
        &self,
        did: &str,
        input: UpdateChannelCategoryInput,
    ) -> Result<ChannelRecordDto, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.update_channel_category(input).map_err(|e| e.to_string())
    }

    /// Compute a read-only `GroupRosterReconciler` drift report for a single workspace channel
    /// (without mutating MLS membership or rotating links) so admins/mods can inspect drift and
    /// trigger one-click reconciliation.
    #[allow(clippy::too_many_arguments)]
    pub fn check_workspace_channel_drift(
        &self,
        did: &str,
        group_did: &str,
        host_origin: &str,
        host_did: &str,
        channel_space_uri: &str,
        conversation_id: &str,
    ) -> Result<WorkspaceDriftReport, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        let snapshot = ws
            .fetch_workspace_snapshot(
                host_origin,
                host_did,
                group_did,
                &[channel_space_uri.to_owned()],
            )
            .map_err(|e| e.to_string())?;
        let meta = client
            .get_group_metadata(conversation_id)
            .map_err(|e| e.to_string())?;
        let binding = meta
            .as_ref()
            .and_then(extract_workspace_binding_from_metadata_row)
            .ok_or_else(|| {
                "UnverifiedWorkspaceBinding: conversation carries no workspaceBinding".to_string()
            })?;
        let (role_at_origin, sequencer_did) = client
            .db()
            .read_tx(|tx| {
                let convo = tx
                    .get_conversation(conversation_id)?
                    .ok_or_else(|| MLSError::group_not_found(conversation_id))?;
                let role_at_origin = tx
                    .get_account_meta(&format!("metadata_snapshot_json:{conversation_id}"))?
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|snap| {
                        catbird_mls::client::chat_wire::metadata_snapshot_role_at_origin(&snap)
                            .map(str::to_owned)
                    });
                let seq_did = if convo.sequencer_did.is_empty() {
                    Self::home_ds_did()
                } else {
                    convo.sequencer_did
                };
                Ok((role_at_origin, seq_did))
            })
            .map_err(|e| e.to_string())?;
        let mls_members = self.list_members_with_roles(did, conversation_id)?;
        let mls_roster: std::collections::BTreeMap<String, MemberRole> = mls_members
            .into_iter()
            .map(|(member_did, role_str)| {
                let role = match role_str.as_str() {
                    "admin" => MemberRole::Admin,
                    "moderator" => MemberRole::Moderator,
                    _ => MemberRole::Member,
                };
                (member_did, role)
            })
            .collect();
        ws.reconciler()
            .diff_channel(
                &snapshot,
                &binding,
                role_at_origin.as_deref(),
                conversation_id,
                &sequencer_did,
                &mls_roster,
            )
            .map_err(|e| e.to_string())
    }

    /// Reconcile a single workspace channel against `org.atgrp.members` + `org.atgrp.policy`
    /// (removes drifted MLS members, updates roles, rotates open invite link, updates Space record).
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile_workspace_channel(
        &self,
        did: &str,
        group_did: &str,
        host_origin: &str,
        host_did: &str,
        channel_space_uri: &str,
        channel_rkey: &str,
        conversation_id: &str,
    ) -> Result<ChannelReconciliationOutcome, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.reconcile_workspace_channel(
            group_did,
            host_origin,
            host_did,
            channel_space_uri,
            channel_rkey,
            conversation_id,
        )
        .map_err(|e| e.to_string())
    }

    /// Execute §5.5 cross-channel ejection reconciliation when a workspace member is kicked/banned.
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile_workspace_ejection(
        &self,
        did: &str,
        group_did: &str,
        host_origin: &str,
        host_did: &str,
        ejected_did: &str,
        ejected_prior_roles: Option<&[String]>,
    ) -> Result<Vec<ChannelReconciliationOutcome>, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.reconcile_workspace_ejection(
            group_did,
            host_origin,
            host_did,
            ejected_did,
            ejected_prior_roles,
        )
        .map_err(|e| e.to_string())
    }

    /// Join an Atmosphere Group workspace by group DID, handle, or invite AT-URI via
    /// `org.atgrp.requestJoin` against the group's dynamically resolved `#atproto_pds` host.
    pub fn join_workspace(
        &self,
        did: &str,
        input: &JoinWorkspaceInput,
    ) -> Result<JoinWorkspaceResult, String> {
        let (client, ws) = self.open_workspace_client(did)?;
        let raw_target = input.target.trim().trim_start_matches('@');
        if raw_target.is_empty() {
            return Err("Enter a workspace handle or group DID".to_string());
        }
        let group_did = if raw_target.starts_with("did:") {
            raw_target.to_string()
        } else if let Some(rest) = raw_target.strip_prefix("at://") {
            let authority = rest.split('/').next().unwrap_or("").trim();
            if authority.starts_with("did:") {
                authority.to_string()
            } else {
                self.resolve_handle_to_did(authority)?
            }
        } else {
            self.resolve_handle_to_did(raw_target)?
        };

        let resolved = ws
            .host_transport()
            .resolve_group_host(&group_did)
            .map_err(|e| e.to_string())?;
        let audience = format!(
            "{}#atgrp",
            resolved
                .host_did
                .split('#')
                .next()
                .unwrap_or(&resolved.host_did)
        );
        let svc_jwt = ws
            .host_transport()
            .mint_service_auth(&audience, "org.atgrp.requestJoin")
            .map_err(|e| e.to_string())?;
        let mut body = serde_json::json!({ "group": group_did });
        if let Some(invite) = input
            .invite_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body["invite"] = serde_json::Value::String(invite.to_string());
        }
        if let Some(msg) = input
            .message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body["message"] = serde_json::Value::String(msg.to_string());
        }
        let payload = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        let (tx_handle, _) = self.active_transport_handle();
        let resp = tx_handle
            .execute_http(PlatformHttpRequest {
                method: "POST".to_string(),
                url: format!(
                    "{}/xrpc/org.atgrp.requestJoin",
                    resolved.host_origin.trim_end_matches('/')
                ),
                headers: vec![
                    PlatformHttpHeader {
                        name: "authorization".to_string(),
                        value: format!("Bearer {svc_jwt}"),
                    },
                    PlatformHttpHeader {
                        name: "content-type".to_string(),
                        value: "application/json".to_string(),
                    },
                    PlatformHttpHeader {
                        name: "accept".to_string(),
                        value: "application/json".to_string(),
                    },
                ],
                body: Some(payload),
            })
            .map_err(|e| e.to_string())?;
        if !(200..300).contains(&resp.status) {
            return Err(format!(
                "org.atgrp.requestJoin returned HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        let parsed: serde_json::Value = serde_json::from_slice(&resp.body)
            .map_err(|e| format!("parse org.atgrp.requestJoin response: {e}"))?;
        let status = parsed
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("pending")
            .to_string();
        let _ =
            client.cache_workspace_host_hint(&group_did, &resolved.host_origin, &resolved.host_did);
        let has_channels = ws
            .host_transport()
            .read_workspace_config(&resolved.host_origin, &resolved.host_did, &group_did)
            .ok()
            .flatten()
            .is_some();
        Ok(JoinWorkspaceResult {
            group_did,
            host_origin: resolved.host_origin,
            host_did: resolved.host_did,
            status,
            has_channels,
        })
    }

    fn resolve_handle_to_did(&self, handle: &str) -> Result<String, String> {
        let clean = handle.trim().trim_start_matches('@');
        if clean.is_empty() {
            return Err("Handle must not be empty".to_string());
        }
        let (tx_handle, pds_base) = self.active_transport_handle();
        let mut bases = Vec::new();
        if !pds_base.trim().is_empty() {
            bases.push(pds_base.trim_end_matches('/').to_string());
        }
        bases.push("https://public.api.bsky.app".to_string());

        let mut last_err = String::new();
        for base in bases {
            let url = format!(
                "{base}/xrpc/com.atproto.identity.resolveHandle?handle={}",
                urlencoding::encode(clean)
            );
            match tx_handle.execute_http(PlatformHttpRequest {
                method: "GET".to_string(),
                url,
                headers: vec![PlatformHttpHeader {
                    name: "accept".to_string(),
                    value: "application/json".to_string(),
                }],
                body: None,
            }) {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&resp.body)
                        && let Some(did) = val.get("did").and_then(serde_json::Value::as_str)
                        && did.starts_with("did:")
                    {
                        return Ok(did.to_string());
                    }
                    last_err = format!("resolveHandle for `{clean}` returned no DID");
                }
                Ok(resp) => {
                    last_err = format!("resolveHandle for `{clean}` returned HTTP {}", resp.status);
                }
                Err(err) => {
                    last_err = err.to_string();
                }
            }
        }
        Err(if last_err.is_empty() {
            format!("Could not resolve handle `{clean}`")
        } else {
            last_err
        })
    }

    /// Replace the signed-in account's locally cached Bluesky block list for `#channel`
    /// message collapsing (`Spec §6.1` — zero pairwise `getRelationships` calls).
    pub fn set_local_blocked_dids(
        &self,
        did: &str,
        blocked_dids: Vec<String>,
    ) -> Result<(), String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .set_local_blocked_dids(blocked_dids)
            .map_err(|e| e.to_string())
    }

    /// Read the locally cached Bluesky block list used for `#channel` message collapsing.
    pub fn list_local_blocked_dids(&self, did: &str) -> Result<Vec<String>, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client.list_local_blocked_dids().map_err(|e| e.to_string())
    }

    /// Return `true` iff `conversation_id` is a workspace `#channel` and `sender_did` is in the
    /// viewer's locally cached Bluesky block list (`Spec §6.1`).
    pub fn is_sender_locally_blocked_in_channel(
        &self,
        did: &str,
        conversation_id: &str,
        sender_did: &str,
    ) -> Result<bool, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .is_sender_locally_blocked_in_channel(conversation_id, sender_did)
            .map_err(|e| e.to_string())
    }

    /// List deterministic `postPolicy` rejections recorded locally for `conversation_id`.
    pub fn list_post_policy_rejections(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Vec<PostPolicyRejectionRecord>, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .list_post_policy_rejections(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Read `(workspace_binding, post_policy, binding_status)` snapshot helper for a conversation.
    ///
    /// Note: Local metadata alone cannot prove two-way Space binding (`Spec §5.3`), so the third
    /// element is `None` here until `WorkspaceClient` two-way discovery verifies the Space record.
    #[allow(clippy::type_complexity)]
    pub fn channel_policy_projection(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<
        (
            Option<WorkspaceBinding>,
            Option<ChannelPostPolicy>,
            Option<WorkspaceBindingStatus>,
        ),
        String,
    > {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        let meta = client
            .get_group_metadata(conversation_id)
            .map_err(|e| e.to_string())?;
        let binding = meta
            .as_ref()
            .and_then(extract_workspace_binding_from_metadata_row);
        let post_policy = binding.as_ref().map(|b| b.post_policy);
        Ok((binding, post_policy, None))
    }

    // -----------------------------------------------------------------------
    // Wave 2 Scalable MLS Channels (`Task W2-4`): Paginated Roster, Scheduled D-1,
    // Per-Channel Notification Modes, and Dormant Leaf Inspection
    // -----------------------------------------------------------------------

    /// Fetch a single snapshot-committed page from `blue.catbird.chat.getConversationRoster`.
    pub fn get_conversation_roster_page(
        &self,
        did: &str,
        conversation_id: &str,
        cursor: Option<&str>,
        limit: Option<u32>,
        roster_version: Option<i64>,
    ) -> Result<PaginatedRosterPage, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_conversation_roster_page(conversation_id, cursor, limit, roster_version)
            .map_err(|e| e.to_string())
    }

    /// Paginate `blue.catbird.chat.getConversationRoster` to completion with automatic
    /// `409 SnapshotChanged` restarts and canonical `O8` `rosterHash` verification.
    pub fn fetch_complete_conversation_roster(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<PaginatedRosterPage, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .fetch_complete_conversation_roster(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Read current non-blocking background `D-1` verification progress for a channel.
    pub fn get_channel_verification_progress(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelVerificationProgress, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_verification_progress(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Advance the bounded 5-way background `D-1` device-proof verification backlog for a channel.
    pub fn advance_channel_d1_verification_backlog(
        &self,
        did: &str,
        conversation_id: &str,
        max_dids: Option<u32>,
    ) -> Result<ChannelVerificationProgress, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .advance_channel_d1_verification_backlog(conversation_id, max_dids)
            .map_err(|e| e.to_string())
    }

    /// List `O12` quarantined inbound channel messages whose sender leaf failed `D-1` verification.
    pub fn list_channel_d1_quarantined_entries(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Vec<ChannelD1QuarantineRecord>, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .list_channel_d1_quarantined_entries(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Read this device's cached or default per-channel push notification mode
    /// (`all | mentions | muted`, defaulting to `mentions` when `> 50` members).
    pub fn get_channel_notification_mode(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelNotificationMode, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_notification_mode(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Fetch this device's per-channel push notification mode from
    /// `GET /xrpc/blue.catbird.chat.getConversationPushLevel` and cache it locally.
    pub fn fetch_channel_notification_mode(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelNotificationMode, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .fetch_channel_notification_mode(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Update this device's per-channel push notification mode via
    /// `POST /xrpc/blue.catbird.chat.setConversationPushLevel` and persist locally.
    pub fn set_channel_notification_mode(
        &self,
        did: &str,
        conversation_id: &str,
        mode: ChannelNotificationMode,
    ) -> Result<ChannelNotificationMode, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .set_channel_notification_mode(conversation_id, mode)
            .map_err(|e| e.to_string())
    }

    /// List 60-day dormant leaves flagged in `getConversationRoster` for a channel.
    pub fn list_dormant_channel_leaves(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Vec<ChannelRosterLeaf>, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .list_dormant_channel_leaves(conversation_id)
            .map_err(|e| e.to_string())
    }

    /// Remove up to `max_removals` (1..=64) 60-day dormant leaves from a channel in one batch commit.
    pub fn cleanup_dormant_channel_leaves(
        &self,
        did: &str,
        conversation_id: &str,
        max_removals: u32,
    ) -> Result<u32, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .cleanup_dormant_channel_leaves(conversation_id, max_removals)
            .map_err(format_mls_error)
    }

    // -----------------------------------------------------------------------
    // Wave 3 Partridge v2 O(1) Channel Archives, 1-Request Scrollback & Era State
    // -----------------------------------------------------------------------

    /// Read a channel's deterministic Partridge v2 archive era state.
    pub fn get_channel_era_state(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelEraStateDto, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_era_state(conversation_id)
            .map_err(format_mls_error)
    }

    /// Read a channel's Partridge v2 `historyVisibility` (`shared` | `rollingDays` | `fromJoin`).
    pub fn get_channel_history_visibility(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelHistoryVisibilityDto, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_history_visibility(conversation_id)
            .map_err(format_mls_error)
    }

    /// Update a channel's Partridge v2 `historyVisibility` (`shared` | `rollingDays` | `fromJoin`)
    /// locally, and when workspace Space coordinates are supplied also update the channel's
    /// `blue.catbird.chat.channel` Space record via `getGroupAuth` (stripping static `inviteSecret`
    /// if OD-1C enforcement is active).
    #[allow(clippy::too_many_arguments)]
    /// Configure the standalone Partridge v2 Archive Indexer target (`archiveIndexerDid` /
    /// optional endpoint override) for `conversation_id`.
    pub fn set_channel_archive_indexer_config(
        &self,
        did: &str,
        conversation_id: &str,
        archive_indexer_did: Option<String>,
        archive_indexer_endpoint: Option<String>,
    ) -> Result<(), String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .set_channel_archive_indexer_config(
                conversation_id,
                archive_indexer_did,
                archive_indexer_endpoint,
            )
            .map_err(format_mls_error)
    }

    /// Read the configured standalone Archive Indexer target for `conversation_id`.
    pub fn get_channel_archive_indexer_config(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelArchiveIndexerConfig, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_archive_indexer_config(conversation_id)
            .map_err(format_mls_error)
    }

    /// Mint or return a cached `<300s` `blue.catbird.chat.getChannelArchiveToken` membership JWT.
    pub fn get_channel_archive_token(
        &self,
        did: &str,
        conversation_id: &str,
        generation: u64,
        archive_indexer_did: Option<&str>,
    ) -> Result<CachedChannelArchiveToken, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_archive_token(conversation_id, generation, archive_indexer_did)
            .map_err(format_mls_error)
    }

    /// Trigger an explicit signed `eraRoll: true` commit for `conversation_id`.
    pub fn request_channel_era_roll(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelEraStateDto, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .request_channel_era_roll(conversation_id)
            .map_err(format_mls_error)
    }

    /// Flush pending Partridge v2 channel archive batches to per-era owner shards + Archive Indexer.
    pub fn flush_channel_archive_v2(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelArchiveFlushReport, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .flush_channel_archive_v2(conversation_id)
            .map_err(format_mls_error)
    }

    /// Flush sharded `blue.catbird.partridge.channelKeyring` records to `OwnerMailbox`.
    pub fn flush_channel_keyring_to_mailbox(
        &self,
        did: &str,
        conversation_id: &str,
        force: bool,
    ) -> Result<u32, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .flush_channel_keyring_to_mailbox(conversation_id, force)
            .map_err(format_mls_error)
    }

    /// Restore sharded `blue.catbird.partridge.channelKeyring` records from `OwnerMailbox`.
    pub fn restore_channel_keyring_from_mailbox(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<u32, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .restore_channel_keyring_from_mailbox(conversation_id)
            .map_err(format_mls_error)
    }

    /// Fetch 1 page of verified Partridge v2 channel scrollback (`ArchiveIndexer` 1-request path
    /// with transparent `PerEraOwnerShards` fallback on `seq` gaps, tamper rejection, or 503 outage).
    pub fn fetch_channel_scrollback_page(
        &self,
        did: &str,
        conversation_id: &str,
        before_seq: Option<u64>,
        after_seq: Option<u64>,
        era_id: Option<u64>,
        limit: Option<u32>,
    ) -> Result<ChannelScrollbackPage, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .fetch_channel_scrollback_page(conversation_id, before_seq, after_seq, era_id, limit)
            .map_err(format_mls_error)
    }

    /// Cross-language verification against `labyrinth/vectors/partridge_v2_channel_eras.json`.
    pub fn verify_partridge_v2_golden_vectors(
        vectors_json: &str,
    ) -> Result<PartridgeV2GoldenVectorReport, String> {
        verify_partridge_v2_golden_vectors_json(vectors_json).map_err(format_mls_error)
    }

    // -----------------------------------------------------------------------
    // Wave 4 OD-1C Server-Side Delegation-Token Enforcement & Outage Signaling
    // -----------------------------------------------------------------------

    /// Enable or disable global `OD-1C` delegation-token enforcement on this desktop client.
    pub fn set_od1c_enforcement_enabled(&self, did: &str, enabled: bool) -> Result<(), String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .set_od1c_enforcement_enabled(enabled)
            .map_err(format_mls_error)
    }

    /// Returns whether global `OD-1C` delegation-token enforcement is enabled on this client.
    pub fn is_od1c_enforcement_enabled(&self, did: &str) -> Result<bool, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .is_od1c_enforcement_enabled()
            .map_err(format_mls_error)
    }

    /// Enable or disable per-channel `OD-1C` delegation-token enforcement for `conversation_id`.
    pub fn set_channel_od1c_enabled(
        &self,
        did: &str,
        conversation_id: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .set_channel_od1c_enabled(conversation_id, enabled)
            .map_err(format_mls_error)
    }

    /// Returns whether `OD-1C` delegation-token enforcement is active for `conversation_id`.
    pub fn is_channel_od1c_enabled(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<bool, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .is_channel_od1c_enabled(conversation_id)
            .map_err(format_mls_error)
    }

    /// Admin-signed `setWorkspaceBinding` transition registering `(groupDid, channelSpaceUri)`
    /// on `mls-ds` (fails closed with `PublicReadSpaceForbidden` if the Space has `publicRead: true`).
    pub fn set_workspace_binding(
        &self,
        did: &str,
        conversation_id: &str,
        binding: WorkspaceBinding,
    ) -> Result<SetWorkspaceBindingResult, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .set_workspace_binding(conversation_id, binding)
            .map_err(format_mls_error)
    }

    /// Linkless OD-1C channel admission or `approvalRequired` knock keyed by
    /// `(conversationId, requesterDid)` without requiring any static `inviteSecret`.
    pub fn join_channel_with_delegation(
        &self,
        did: &str,
        input: JoinChannelOd1cInput,
    ) -> Result<RedeemInviteLinkResult, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.join_channel_od1c(input).map_err(format_mls_error)
    }

    /// Mint a single-use `com.atproto.space.getDelegationToken` JWT for `channel_space_uri`.
    pub fn mint_channel_delegation_token(
        &self,
        did: &str,
        channel_space_uri: &str,
        group_did: &str,
    ) -> Result<String, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .mint_channel_delegation_token(channel_space_uri, group_did)
            .map_err(format_mls_error)
    }

    /// Strip any legacy static `inviteSecret` from a channel's `blue.catbird.chat.channel` Space
    /// record and migrate `joinAccess` to `#delegationAccess` (`Task W4-2`).
    #[allow(clippy::too_many_arguments)]
    pub fn strip_channel_invite_secret(
        &self,
        did: &str,
        group_did: &str,
        host_origin: &str,
        host_did: &str,
        channel_space_uri: &str,
        channel_rkey: &str,
    ) -> Result<ChannelRecordDto, String> {
        let (_client, ws) = self.open_workspace_client(did)?;
        ws.strip_channel_invite_secret(
            group_did,
            host_origin,
            host_did,
            channel_space_uri,
            channel_rkey,
        )
        .map_err(format_mls_error)
    }

    /// Read non-blocking Policy B stale-allow outage banner state for `conversation_id`.
    pub fn get_channel_auth_outage_state(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<ChannelAuthOutageState, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_channel_auth_outage_state(conversation_id)
            .map_err(format_mls_error)
    }

    /// Read non-blocking Policy B stale-allow outage banner state for `channel_space_uri`.
    pub fn get_space_auth_outage_state(
        &self,
        did: &str,
        channel_space_uri: &str,
    ) -> Result<ChannelAuthOutageState, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .get_space_auth_outage_state(channel_space_uri)
            .map_err(format_mls_error)
    }

    /// List all currently active Policy B stale-allow outages across workspace Spaces.
    pub fn list_active_channel_auth_outages(
        &self,
        did: &str,
    ) -> Result<Vec<ChannelAuthOutageState>, String> {
        let actor_did = self.effective_mls_actor_did(did)?;
        let client = self.open_or_get_client(&actor_did)?;
        client
            .list_active_channel_auth_outages()
            .map_err(format_mls_error)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

fn format_mls_error(err: MLSError) -> String {
    match err {
        MLSError::SpacesUnsupportedByPds { pds_endpoint, .. } => {
            if pds_endpoint.trim().is_empty() {
                format!("SpacesUnsupportedByPds: {SPACES_UNSUPPORTED_BY_PDS_MESSAGE}")
            } else {
                format!(
                    "SpacesUnsupportedByPds ({pds_endpoint}): {SPACES_UNSUPPORTED_BY_PDS_MESSAGE}"
                )
            }
        }
        other => other.to_string(),
    }
}

/// Returns `true` when `err` indicates a legacy third-party PDS lacking
/// `com.atproto.space.getDelegationToken` support (`Task W4-2`).
pub fn is_spaces_unsupported_error(err: &str) -> bool {
    err.contains("SpacesUnsupportedByPds")
        || err.contains("does not support ATProto Spaces delegation tokens")
}

/// Produce clean user-facing copy for workspace/channel errors, stripping internal recovery
/// prefixes and surfacing the clear legacy-PDS explanation for `SpacesUnsupportedByPds`.
pub fn format_channel_error_for_display(err: &str) -> String {
    let stripped = err
        .strip_prefix("catmos-recovery:")
        .and_then(|rest| rest.split_once(':').map(|(_, msg)| msg))
        .unwrap_or(err)
        .trim();
    if is_spaces_unsupported_error(stripped) {
        return SPACES_UNSUPPORTED_BY_PDS_MESSAGE.to_string();
    }
    if stripped.contains("PublicReadSpaceForbidden") {
        return "Channel Space has publicRead enabled and cannot be bound under OD-1C. Make the Space private first.".to_string();
    }
    if stripped.contains("ChannelAccessDenied") {
        return "Access to this workspace channel was denied by the workspace host.".to_string();
    }
    stripped.to_string()
}

/// Returns `true` when an error returned by `getConversationRoster` indicates HTTP `409 SnapshotChanged`
/// and pagination must restart cleanly from page 1 (`Spec §6.4 #1`).
pub fn is_snapshot_changed_error(err: &str) -> bool {
    err.contains("SnapshotChanged")
}

/// Returns `true` iff `plaintext_json` represents a user-displayable message
/// bubble or system line (`Text`, `System`, and the settings-change notices for
/// `AdminRoster` / `AdminAction`), filtering out `Reaction`, `Edit`, `ReadReceipt`,
/// `Typing`, `DeliveryAck`, `RecoveryRequest`, and `Unknown` control payloads from message lists, `last_message`, and search.
pub(crate) fn is_displayable_message_payload(plaintext_json: &str) -> bool {
    if let Ok(payload) = serde_json::from_str::<MLSMessagePayload>(plaintext_json) {
        return matches!(
            payload.message_type,
            catbird_mls::payload_types::MLSMessageType::Text
                | catbird_mls::payload_types::MLSMessageType::System
                | catbird_mls::payload_types::MLSMessageType::AdminRoster
                | catbird_mls::payload_types::MLSMessageType::AdminAction
        );
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(plaintext_json)
        && let Some(mt) = val
            .get("messageType")
            .or_else(|| val.get("type"))
            .and_then(|v| v.as_str())
    {
        return matches!(
            mt,
            "text" | "system" | "image" | "voice" | "event" | "adminRoster" | "adminAction"
        );
    }
    true
}

fn normalize_sender_did(raw: &str) -> String {
    let bare = raw.split('#').next().unwrap_or(raw).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

/// Folds ALL `MLSMessageType::Reaction` rows in `conversation_id` ordered by
/// `(seq ASC, message_id ASC)` keyed by `(normalize_account_did(sender_did), emoji)`.
fn fold_reactions_in_tx(
    conn: &rusqlite::Connection,
    conversation_id: &str,
) -> Result<HashMap<String, HashMap<String, Vec<String>>>, MLSError> {
    let mut stmt = conn
        .prepare(
            "SELECT sender_did, plaintext_json FROM messages \
             WHERE conversation_id = ?1 AND plaintext_json LIKE '%\"reaction\"%' \
             ORDER BY seq ASC, message_id ASC",
        )
        .map_err(|e| MLSError::Internal(e.to_string()))?;
    let rows = stmt
        .query_map(rusqlite::params![conversation_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| MLSError::Internal(e.to_string()))?;

    let mut folded: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, BTreeSet<String>>,
    > = std::collections::BTreeMap::new();

    for row_res in rows {
        let (sender_did, plaintext_json) =
            row_res.map_err(|e| MLSError::Internal(e.to_string()))?;
        let Ok(payload) = serde_json::from_str::<MLSMessagePayload>(&plaintext_json) else {
            continue;
        };
        if payload.message_type != catbird_mls::payload_types::MLSMessageType::Reaction {
            continue;
        }
        let Some(rx) = payload.reaction else {
            continue;
        };
        if rx.message_id.trim().is_empty() || rx.emoji.is_empty() {
            continue;
        }
        let normalized_sender = normalize_sender_did(&sender_did);
        if normalized_sender.is_empty() {
            continue;
        }
        match rx.action {
            catbird_mls::payload_types::ReactionAction::Add => {
                folded
                    .entry(rx.message_id)
                    .or_default()
                    .entry(rx.emoji)
                    .or_default()
                    .insert(normalized_sender);
            }
            catbird_mls::payload_types::ReactionAction::Remove => {
                if let Some(by_emoji) = folded.get_mut(&rx.message_id) {
                    if let Some(senders) = by_emoji.get_mut(&rx.emoji) {
                        senders.remove(&normalized_sender);
                        if senders.is_empty() {
                            by_emoji.remove(&rx.emoji);
                        }
                    }
                    if by_emoji.is_empty() {
                        folded.remove(&rx.message_id);
                    }
                }
            }
        }
    }

    Ok(folded
        .into_iter()
        .map(|(target_id, by_emoji)| {
            let map = by_emoji
                .into_iter()
                .map(|(emoji, senders)| (emoji, senders.into_iter().collect()))
                .collect();
            (target_id, map)
        })
        .collect())
}

fn read_quarantine_state_in_tx(
    conn: &rusqlite::Connection,
    conversation_id: &str,
) -> Result<Option<crate::types::QuarantineStateView>, MLSError> {
    use rusqlite::OptionalExtension;

    let fork_key = catbird_mls::client::chat_wire::fork_detected_key(conversation_id);
    let fork_row: Option<(String, i64)> = conn
        .query_row(
            "SELECT value_json, updated_at_ms FROM account_meta WHERE key = ?1",
            rusqlite::params![fork_key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| MLSError::Internal(e.to_string()))?;

    if let Some((value_json, since_ms)) = fork_row {
        let suspected_dids = serde_json::from_str::<serde_json::Value>(&value_json)
            .ok()
            .and_then(|v| {
                v.get("suspectedDids")
                    .and_then(|arr| arr.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
            })
            .unwrap_or_default();
        return Ok(Some(crate::types::QuarantineStateView {
            reason_tag: "fork_detected".to_string(),
            since_ms,
            suspected_dids,
        }));
    }

    let convo_row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT state_tag, needs_rejoin, updated_at_ms FROM conversations \
             WHERE conversation_id = ?1",
            rusqlite::params![conversation_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|e| MLSError::Internal(e.to_string()))?;

    if let Some((state_tag, needs_rejoin, updated_at_ms)) = convo_row
        && (needs_rejoin != 0 || matches!(state_tag.as_str(), "quarantined" | "needs_rejoin"))
    {
        let reason_tag = if state_tag == "quarantined" {
            "quarantined".to_string()
        } else {
            "needs_rejoin".to_string()
        };
        return Ok(Some(crate::types::QuarantineStateView {
            reason_tag,
            since_ms: updated_at_ms,
            suspected_dids: Vec::new(),
        }));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_archive_auth;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub(super) const LIVE_PDS_URL: &str = "https://pds.catmos.test";
    pub(super) const LIVE_DS_URL: &str = "https://ds.catmos.test";
    pub(super) const LIVE_DS_DID: &str = "did:web:ds.catmos.test";

    #[test]
    fn isolated_desktop_rejects_all_mls_key_operations() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = crate::DesktopEngine::new_isolated(tmp.path().to_owned());
        let store = &engine.mls_manager().keystore;
        assert!(store.read_secret("fixture").is_err());
        assert!(store.write_secret("fixture", b"demo").is_err());
        assert!(store.delete_secret("fixture").is_err());
    }

    struct FixtureAuth {
        seen: Mutex<Vec<(String, String)>>,
    }

    impl AccountAuth for FixtureAuth {
        fn service_token<'a>(
            &'a self,
            audience: &'a str,
            method: &'a str,
        ) -> AuthFuture<'a, String> {
            self.seen
                .lock()
                .unwrap()
                .push((audience.to_owned(), method.to_owned()));
            Box::pin(async { Ok("fixture-service-token".to_owned()) })
        }

        fn pds_exchange<'a>(
            &'a self,
            request: &'a PlatformHttpRequest,
        ) -> AuthFuture<'a, PlatformHttpResponse> {
            self.seen
                .lock()
                .unwrap()
                .push(("pds".to_owned(), request.url.clone()));
            Box::pin(async {
                Ok(PlatformHttpResponse {
                    status: 400,
                    headers: vec![],
                    body: br#"{"error":"InvalidRequest"}"#.to_vec(),
                })
            })
        }
    }

    fn serve_once(
        listener: std::net::TcpListener,
    ) -> std::thread::JoinHandle<(String, HashMap<String, String>)> {
        use std::io::{BufRead, BufReader, Write};
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&socket);
            let mut start = String::new();
            reader.read_line(&mut start).unwrap();
            let mut headers = HashMap::new();
            for line in reader.lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(':') {
                    headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
                }
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            (start, headers)
        })
    }

    #[test]
    fn backup_rpc_uses_a_service_token_even_when_the_origins_match() {
        let method = "blue.catbird.partridge.getRecoveryShareCapabilities";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mock = serve_once(listener);

        let auth = Arc::new(FixtureAuth {
            seen: Mutex::new(Vec::new()),
        });
        let transport = DesktopTransport::new(None);
        transport.configure_endpoints(&endpoint, &endpoint, LIVE_DS_DID);
        transport.set_account_auth(Some(auth.clone()));
        let response = transport
            .execute_http(PlatformHttpRequest {
                method: "GET".into(),
                url: format!("{endpoint}/xrpc/{method}"),
                headers: vec![],
                body: None,
            })
            .unwrap();
        assert_eq!(response.status, 200);
        let (start, headers) = mock.join().unwrap();
        assert!(start.starts_with(&format!("GET /xrpc/{method} ")));
        assert_eq!(headers["authorization"], "Bearer fixture-service-token");
        // The audience names the delivery service's entry in its DID document,
        // which is what an `rpc:` permission and the service both match on.
        assert_eq!(
            *auth.seen.lock().unwrap(),
            [(format!("{LIVE_DS_DID}#atproto_mls"), method.to_owned())]
        );
    }

    #[test]
    fn signed_inventory_read_forwards_device_proof_with_method_bound_service_token() {
        let method = "blue.catbird.chat.getOwnDevices";
        let query = "actorDeviceId=11111111-1111-4111-8111-111111111111&limit=100";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mock = serve_once(listener);
        let auth = Arc::new(FixtureAuth {
            seen: Mutex::new(Vec::new()),
        });
        let transport = DesktopTransport::new(None);
        transport.configure_endpoints(LIVE_PDS_URL, &endpoint, LIVE_DS_DID);
        transport.set_account_auth(Some(auth.clone()));
        let response = transport
            .execute_http(PlatformHttpRequest {
                method: "GET".into(),
                url: format!("{endpoint}/xrpc/{method}?{query}"),
                headers: vec![
                    PlatformHttpHeader {
                        name: "catbird-chat-read".into(),
                        value: "fixture-claim".into(),
                    },
                    PlatformHttpHeader {
                        name: "catbird-chat-read-signature".into(),
                        value: "fixture-signature".into(),
                    },
                ],
                body: None,
            })
            .unwrap();
        assert_eq!(response.status, 200);
        let (start, headers) = mock.join().unwrap();
        assert_eq!(
            start.trim_end(),
            format!("GET /xrpc/{method}?{query} HTTP/1.1")
        );
        assert_eq!(headers["catbird-chat-read"], "fixture-claim");
        assert_eq!(headers["catbird-chat-read-signature"], "fixture-signature");
        assert_eq!(headers["authorization"], "Bearer fixture-service-token");
        assert_eq!(
            *auth.seen.lock().unwrap(),
            [(format!("{LIVE_DS_DID}#atproto_mls"), method.to_owned())]
        );
    }

    #[test]
    fn own_server_calls_go_through_the_account_session_and_keep_error_bodies() {
        let auth = Arc::new(FixtureAuth {
            seen: Mutex::new(Vec::new()),
        });
        let transport = DesktopTransport::new(None);
        transport.configure_endpoints(LIVE_PDS_URL, LIVE_DS_URL, LIVE_DS_DID);
        transport.set_account_auth(Some(auth.clone()));
        let url = format!("{LIVE_PDS_URL}/xrpc/com.atproto.repo.getRecord?repo=did%3Aplc%3Aabc");
        let response = transport
            .execute_http(PlatformHttpRequest {
                method: "GET".into(),
                url: url.clone(),
                headers: vec![],
                body: None,
            })
            .unwrap();
        assert_eq!(response.status, 400);
        assert_eq!(response.body, br#"{"error":"InvalidRequest"}"#);
        assert_eq!(*auth.seen.lock().unwrap(), [("pds".to_owned(), url)]);
    }

    #[test]
    fn a_signed_out_transport_sends_no_credentials() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mock = serve_once(listener);
        let transport = DesktopTransport::new(None);
        transport.configure_endpoints(&endpoint, &endpoint, LIVE_DS_DID);
        transport
            .execute_http(PlatformHttpRequest {
                method: "GET".into(),
                url: format!("{endpoint}/xrpc/blue.catbird.chat.getDevices"),
                headers: vec![],
                body: None,
            })
            .unwrap();
        assert!(!mock.join().unwrap().1.contains_key("authorization"));
    }

    #[test]
    fn personal_space_read_rewrites_gateway_origin_to_direct_pds_and_preserves_headers() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let account_did = "did:plc:directspaceread123";
        let direct_pds = TcpListener::bind("127.0.0.1:0").unwrap();
        let direct_pds_url = format!("http://{}", direct_pds.local_addr().unwrap());

        let mock_pds = std::thread::spawn(move || {
            let (mut socket, _) = direct_pds.accept().unwrap();
            let mut reader = BufReader::new(&socket);
            let mut start = String::new();
            reader.read_line(&mut start).unwrap();
            let mut seen = HashMap::new();
            for line in reader.lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    seen.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                }
            }
            let body = r#"{"value":{"$type":"blue.catbird.partridge.epoch"}}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
            (start, seen)
        });

        let transport = DesktopTransport::new(None);
        transport.configure_endpoints(
            "https://api.catbird.blue",
            "https://chat.catbird.blue",
            "did:web:chat.catbird.blue",
        );
        transport.set_account_did(Some(account_did.into()));
        transport.set_resolved_pds_for_testing(account_did, &direct_pds_url);

        let query = "space=at%3A%2F%2Fdid%3Aplc%3Adirectspaceread123%2Fspace%2Fblue.catbird.partridge.mailbox%2Fself&repo=did%3Aplc%3Adirectspaceread123&collection=blue.catbird.partridge.epoch&rkey=000000000000";
        let response = transport
            .execute_http(PlatformHttpRequest {
                method: "GET".into(),
                url: format!("https://api.catbird.blue/xrpc/com.atproto.space.getRecord?{query}"),
                headers: vec![
                    PlatformHttpHeader {
                        name: "Authorization".into(),
                        value: "Atproto-Space-Credential cred.jwt.sig".into(),
                    },
                    PlatformHttpHeader {
                        name: "Atproto-Space-Audience".into(),
                        value: account_did.into(),
                    },
                    PlatformHttpHeader {
                        name: "Signature-Input".into(),
                        value: "sig1=(\"@method\" \"@target-uri\");created=1700000000".into(),
                    },
                    PlatformHttpHeader {
                        name: "Signature".into(),
                        value: "sig1=:dGVzdA==:".into(),
                    },
                    PlatformHttpHeader {
                        name: "Accept-Signature".into(),
                        value: "sig1=(\"atproto-space-record\")".into(),
                    },
                ],
                body: None,
            })
            .unwrap();
        assert_eq!(response.status, 200);
        let (start, headers) = mock_pds.join().unwrap();
        assert!(start.starts_with(&format!("GET /xrpc/com.atproto.space.getRecord?{query} ")));
        assert_eq!(
            headers.get("authorization").map(String::as_str),
            Some("Atproto-Space-Credential cred.jwt.sig")
        );
        assert_eq!(
            headers.get("atproto-space-audience").map(String::as_str),
            Some(account_did)
        );
        assert_eq!(
            headers.get("signature").map(String::as_str),
            Some("sig1=:dGVzdA==:")
        );
        assert!(headers.contains_key("signature-input"));
        assert!(headers.contains_key("accept-signature"));
    }

    #[test]
    fn personal_space_read_rejects_mismatched_audience() {
        let req = PlatformHttpRequest {
            method: "GET".into(),
            url: "https://api.catbird.blue/xrpc/com.atproto.space.getRecord?space=at%3A%2F%2Fdid%3Aplc%3Aalice%2Fspace%2Fblue.catbird.partridge.mailbox%2Fself".into(),
            headers: vec![
                PlatformHttpHeader {
                    name: "Authorization".into(),
                    value: "Atproto-Space-Credential cred.jwt.sig".into(),
                },
                PlatformHttpHeader {
                    name: "Atproto-Space-Audience".into(),
                    value: "did:plc:bob".into(),
                },
            ],
            body: None,
        };
        let err = personal_space_read_url(
            &req,
            "did:plc:alice",
            "https://api.catbird.blue",
            "https://swan.place",
        )
        .unwrap_err();
        assert!(err.to_string().contains("signed-in account"));
    }

    #[derive(Default)]
    struct LiveMockState {
        repo: BTreeMap<(String, String, String), serde_json::Value>,
        heads: HashMap<String, Vec<serde_json::Value>>,
        chat_keys: HashMap<String, Vec<(String, serde_json::Value)>>,
        inventory_reads: usize,
    }

    pub(super) struct FaultableLiveTransport {
        did: String,
        archive_auth: Arc<native_archive_auth::NativeArchiveAuthFixture>,
        state: Mutex<LiveMockState>,
        delete_fault: AtomicBool,
        pending_approval: AtomicBool,
        http_requests: AtomicUsize,
    }

    impl FaultableLiveTransport {
        pub(super) fn new(did: &str) -> Arc<Self> {
            Arc::new(Self {
                did: did.to_string(),
                archive_auth: Arc::new(native_archive_auth::NativeArchiveAuthFixture::new(
                    did,
                    Arc::new(|| chrono::Utc::now().timestamp_millis()),
                )),
                state: Mutex::new(LiveMockState::default()),
                delete_fault: AtomicBool::new(false),
                pending_approval: AtomicBool::new(false),
                http_requests: AtomicUsize::new(0),
            })
        }

        fn set_delete_fault(&self, fault: bool) {
            self.delete_fault.store(fault, Ordering::SeqCst);
        }

        fn ok_json(val: serde_json::Value) -> Result<PlatformHttpResponse, MLSError> {
            Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: serde_json::to_vec(&val).unwrap(),
            })
        }

        fn err_json(status: u16, code: &str) -> Result<PlatformHttpResponse, MLSError> {
            Ok(PlatformHttpResponse {
                status,
                headers: Vec::new(),
                body: serde_json::to_vec(&serde_json::json!({ "error": code, "message": code }))
                    .unwrap(),
            })
        }
    }

    impl PlatformTransport for FaultableLiveTransport {
        fn execute_http(
            &self,
            request: PlatformHttpRequest,
        ) -> Result<PlatformHttpResponse, MLSError> {
            self.http_requests.fetch_add(1, Ordering::SeqCst);
            if let Some(did) = request.url.strip_prefix("https://plc.directory/") {
                return Self::ok_json(self.archive_auth.did_document(did, LIVE_PDS_URL)?);
            }
            self.archive_auth.execute_for(&self.did, &request, |req| {
                let (path, query_opt) = match req.url.split_once('?') {
                    Some((p, q)) => (p, Some(q)),
                    None => (req.url.as_str(), None),
                };
                let Some((_, nsid)) = path.rsplit_once("/xrpc/") else {
                    return Self::err_json(404, "NotFound");
                };
                let mut q = HashMap::new();
                if let Some(qs) = query_opt {
                    for pair in qs.split('&').filter(|s| !s.is_empty()) {
                        if let Some((k, v)) = pair.split_once('=') {
                            q.insert(percent_decode_query_param(k), percent_decode_query_param(v));
                        }
                    }
                }
                let body: serde_json::Value = req
                    .body
                    .as_deref()
                    .and_then(|b| serde_json::from_slice(b).ok())
                    .unwrap_or(serde_json::Value::Null);
                let mut st = self.state.lock().unwrap();
                match nsid {
                    "com.atproto.repo.createRecord" | "com.atproto.repo.putRecord" => {
                        let repo = body["repo"].as_str().unwrap_or_default().to_string();
                        let col = body["collection"].as_str().unwrap_or_default().to_string();
                        let rkey = body["rkey"].as_str().unwrap_or_default().to_string();
                        if nsid == "com.atproto.repo.createRecord"
                            && st
                                .repo
                                .contains_key(&(repo.clone(), col.clone(), rkey.clone()))
                        {
                            return Self::err_json(400, "RecordAlreadyExists");
                        }
                        let uri = format!("at://{repo}/{col}/{rkey}");
                        st.repo.insert((repo, col, rkey), body["record"].clone());
                        Self::ok_json(serde_json::json!({ "uri": uri, "cid": "bafyreilivetest" }))
                    }
                    "com.atproto.repo.getRecord" => {
                        let repo = q.get("repo").cloned().unwrap_or_default();
                        let col = q.get("collection").cloned().unwrap_or_default();
                        let rkey = q.get("rkey").cloned().unwrap_or_default();
                        match st.repo.get(&(repo.clone(), col.clone(), rkey.clone())) {
                            Some(val) => Self::ok_json(serde_json::json!({
                                "uri": format!("at://{repo}/{col}/{rkey}"),
                                "cid": "bafyreilivetest",
                                "value": val,
                            })),
                            None => Self::err_json(400, "RecordNotFound"),
                        }
                    }
                    "com.atproto.repo.listRecords" => {
                        let repo = q.get("repo").cloned().unwrap_or_default();
                        let col = q.get("collection").cloned().unwrap_or_default();
                        let records: Vec<serde_json::Value> = st
                            .repo
                            .iter()
                            .filter(|((r, c, _), _)| *r == repo && *c == col)
                            .map(|((r, c, k), v)| {
                                serde_json::json!({
                                    "uri": format!("at://{r}/{c}/{k}"),
                                    "cid": "bafyreilivetest",
                                    "value": v,
                                })
                            })
                            .collect();
                        Self::ok_json(serde_json::json!({ "records": records }))
                    }
                    "com.atproto.repo.deleteRecord" => {
                        if self.delete_fault.load(Ordering::SeqCst) {
                            return Self::err_json(500, "InternalServerError");
                        }
                        let repo = body["repo"].as_str().unwrap_or_default().to_string();
                        let col = body["collection"].as_str().unwrap_or_default().to_string();
                        let rkey = body["rkey"].as_str().unwrap_or_default().to_string();
                        st.repo.remove(&(repo, col, rkey));
                        Self::ok_json(serde_json::json!({}))
                    }
                    "blue.catbird.chat.enrollDevice" => {
                        let b = &body["signedRequest"]["body"];
                        let dev = b["deviceId"].as_str().unwrap_or_default().to_string();
                        let pk_raw =
                            catbird_mls::client::chat_wire::json_bytes(&b["signaturePublicKey"])?;
                        let key_id = catbird_mls::canonical_transport::derive_key_id(&pk_raw);
                        let pk = if b["signaturePublicKey"].is_string() {
                            serde_json::json!({ "$bytes": b["signaturePublicKey"] })
                        } else {
                            b["signaturePublicKey"].clone()
                        };
                        let status = if self.pending_approval.load(Ordering::SeqCst) {
                            "pending_approval"
                        } else {
                            "active"
                        };
                        let keys = st.chat_keys.entry(self.did.clone()).or_default();
                        if keys.iter().any(|(id, key)| *id == dev && *key != pk) {
                            return Self::err_json(409, "DeviceAlreadyExists");
                        }
                        if !keys.iter().any(|(_, existing)| existing == &pk) {
                            keys.push((dev.clone(), pk.clone()));
                        }
                        Self::ok_json(serde_json::json!({
                            "device": {
                                "deviceId": dev,
                                "keyId": key_id,
                                "signaturePublicKey": pk,
                                "authGeneration": 1,
                                "status": status,
                                "createdAt": "2026-11-14T00:00:00.000Z",
                                "updatedAt": "2026-11-14T00:00:00.000Z",
                                "availablePackageCount": 2,
                                "reservedPackageCount": 0,
                            }
                        }))
                    }
                    // Only reached to read back a device ID held under another key.
                    "blue.catbird.chat.getOwnDevices" => Self::err_json(401, "InvalidSignature"),
                    "blue.catbird.chat.getConversations" => {
                        st.inventory_reads += 1;
                        Self::err_json(429, "RateLimited")
                    }
                    "blue.catbird.chat.publishDirectRequestKeys" => {
                        Self::ok_json(serde_json::json!({ "published": true }))
                    }
                    "blue.catbird.chat.replenishKeyPackages" => {
                        Self::ok_json(serde_json::json!({ "acceptedCount": 4 }))
                    }
                    "blue.catbird.partridge.publishEpochHead" => {
                        let epoch = body["epoch"].clone();
                        let n = epoch["epochNumber"].as_u64();
                        let list = st.heads.entry(self.did.clone()).or_default();
                        list.retain(|e| e["epochNumber"].as_u64() != n);
                        list.push(epoch);
                        list.sort_by_key(|e| e["epochNumber"].as_u64());
                        Self::ok_json(serde_json::json!({}))
                    }
                    "blue.catbird.partridge.getEpochHead" => {
                        let did = q.get("did").cloned().unwrap_or_default();
                        let seq = q.get("epochNumber").and_then(|s| s.parse::<u64>().ok());
                        let list = st.heads.get(&did).cloned().unwrap_or_default();
                        let found = match seq {
                            Some(n) => list
                                .iter()
                                .find(|e| e["epochNumber"].as_u64() == Some(n))
                                .cloned(),
                            None => list.last().cloned(),
                        };
                        match found {
                            Some(epoch) => {
                                let upto = epoch["epochNumber"].as_u64();
                                let chain: Vec<serde_json::Value> = list
                                    .iter()
                                    .filter(|e| e["epochNumber"].as_u64() <= upto)
                                    .cloned()
                                    .collect();
                                let floor = chain
                                    .first()
                                    .and_then(|e| e["epochNumber"].as_u64())
                                    .unwrap_or(0);
                                Self::ok_json(serde_json::json!({
                                    "epoch": epoch,
                                    "chain": chain,
                                    "floorSeq": floor,
                                    "receivedAt": "2026-11-14T00:00:00Z",
                                }))
                            }
                            None => Self::err_json(404, "EpochNotFound"),
                        }
                    }
                    "blue.catbird.partridge.deleteAccountData" => {
                        if self.delete_fault.load(Ordering::SeqCst) {
                            return Self::err_json(500, "InternalServerError");
                        }
                        st.heads.remove(&self.did);
                        st.chat_keys.remove(&self.did);
                        Self::ok_json(serde_json::json!({}))
                    }
                    "blue.catbird.partridge.getChatDeviceKeys"
                    | "blue.catbird.partridge.getMemberDevices" => {
                        let did = q.get("did").cloned().unwrap_or_default();
                        let items: Vec<serde_json::Value> = st
                            .chat_keys
                            .get(&did)
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(dev_id, k)| {
                                serde_json::json!({
                                    "deviceId": dev_id,
                                    "signingPublicKey": k,
                                    "joinedSeq": 0,
                                    "status": "active",
                                })
                            })
                            .collect();
                        Self::ok_json(serde_json::json!({ "items": items }))
                    }
                    other => Self::err_json(501, other),
                }
            })
        }

        fn connect_realtime_stream(&self, _: String, _: Option<i64>) -> Result<(), MLSError> {
            Ok(())
        }

        fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
            Ok(())
        }
    }

    #[test]
    fn fresh_login_is_opted_out_and_creates_zero_mls_db_files_ctl2() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let did = "did:plc:catmostaurictl2user01";

        assert!(!mgr.is_opted_in(did));
        assert!(mgr.status(did).expect("status while opted out").is_none());
        assert!(
            !tmp.path().join("catbird-mls").exists(),
            "ctl #2: fresh sign-in without opt-in must not create catbird-mls DB directory"
        );
    }

    #[test]
    fn enable_and_enroll_opens_hashed_db_and_rotates_recovery_and_otc_epochs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let did = "did:plc:catmostauriuser000001";
        let did_hash = account_did_hash_hex(did).expect("did hash");

        // Seed a legacy non-UUIDv4 `.device` file and verify migration to canonical lowercase UUIDv4.
        let opt_dir = tmp.path().join("mls-opt-in");
        std::fs::create_dir_all(&opt_dir).expect("mkdir mls-opt-in");
        std::fs::write(
            opt_dir.join(format!("{did_hash}.device")),
            b"catmos-desktop-legacy",
        )
        .expect("seed legacy device file");

        let status = mgr
            .enable_and_enroll_for_test(did, Some(true), None)
            .expect("enroll should succeed when Spaces + scopes are available");
        assert!(mgr.is_opted_in(did));
        assert!(status.backup_enabled);
        assert_eq!(status.epoch_seq, 1);
        assert_eq!(status.active_device_ids.len(), 1);
        let parsed_uuid = uuid::Uuid::parse_str(&status.active_device_ids[0])
            .expect("enrolled device_id must be valid UUID");
        assert_eq!(parsed_uuid.get_version_num(), 4);
        assert_eq!(
            status.active_device_ids[0],
            parsed_uuid.hyphenated().to_string()
        );

        assert!(
            tmp.path()
                .join("catbird-mls")
                .join(format!("{did_hash}.db"))
                .exists(),
            "I8: per-account SQLCipher DB must use sha256(normalized_did).db"
        );
        assert!(
            !tmp.path()
                .join("catbird-mls")
                .join("accounts.json")
                .exists(),
            "I8: plaintext accounts.json must never exist"
        );

        let code = mgr.setup_recovery_code(did).expect("setup recovery code");
        assert_eq!(
            code.chars().filter(|c| c.is_ascii_alphanumeric()).count(),
            40
        );

        let restored = mgr
            .restore_recovery_code(did, &code)
            .expect("restore with 40-char code");
        assert_eq!(restored.epoch_seq, 2);

        let offer = mgr.initiate_otc(did).expect("initiate OTC");
        let completion = mgr
            .complete_otc(did, &offer.six_digit_code)
            .expect("complete PQ OTC");
        assert_eq!(completion.initiator_mlkem768_ek_len, 1184);
        assert_eq!(completion.responder_mlkem768_ct_len, 1088);
        assert_eq!(completion.new_epoch_seq, 3);

        mgr.sign_out_and_wipe(did).expect("sign out and wipe");
        assert!(!mgr.is_opted_in(did));
        assert!(
            !tmp.path()
                .join("catbird-mls")
                .join(format!("{did_hash}.db"))
                .exists()
        );
    }

    /// An account that enrolled on this install, then lost its local database while the
    /// opt-in marker and device ID file survived. Returns the old device ID.
    fn lose_local_db_after_enrolling(
        data_dir: &Path,
        did: &str,
        live_tx: &Arc<FaultableLiveTransport>,
    ) -> (DesktopMlsManager, String) {
        let first = live_manager(data_dir, live_tx);
        first
            .enable_and_enroll(did, None)
            .expect("first enrollment");
        let old_device = first.current_device_id(did).unwrap().unwrap();
        let keystore = Arc::clone(&first.keystore);
        drop(first);
        let did_hash = account_did_hash_hex(did).unwrap();
        for suffix in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(
                data_dir
                    .join("catbird-mls")
                    .join(format!("{did_hash}.{suffix}")),
            );
        }
        let mut reopened = live_manager(data_dir, live_tx);
        reopened.keystore = keystore;
        (reopened, old_device)
    }

    fn live_manager(data_dir: &Path, live_tx: &Arc<FaultableLiveTransport>) -> DesktopMlsManager {
        DesktopMlsManager::new_with_live_transport_for_testing(
            data_dir.to_path_buf(),
            Arc::clone(live_tx) as Arc<dyn PlatformTransport>,
            LIVE_PDS_URL,
            LIVE_DS_URL,
            LIVE_DS_DID,
        )
    }

    #[test]
    fn a_rate_limited_sync_is_not_repeated_at_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosratelimitedaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let mgr = live_manager(tmp.path(), &live_tx);
        mgr.enable_and_enroll(did, None).expect("enroll");

        let refused = mgr.sync(did).expect_err("the delivery service refuses");
        assert!(refused.contains("RateLimited"), "{refused}");
        assert_eq!(live_tx.state.lock().unwrap().inventory_reads, 1);
        let paused = mgr.sync(did).expect_err("still cooling down");
        assert!(paused.contains("sync paused"), "{paused}");
    }

    #[test]
    fn history_waits_for_the_backup_and_is_loaded_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmoshistoryaaaaaaaaaa";
        let mgr = DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        mgr.enable_and_enroll_for_test(did, Some(true), None)
            .expect("enroll");
        let client = mgr.open_or_get_client(did).expect("client");
        let cid = "01900000-0000-4000-8000-0000000000aa";
        let set_established = |established: bool| {
            let mut status = client.labyrinth_status().expect("status");
            status.archive_established = established;
            client
                .db()
                .write_tx(|tx| {
                    tx.put_labyrinth_state(
                        "status_json",
                        &serde_json::to_vec(&status).expect("status json"),
                        1_700_000_000_000,
                    )
                })
                .expect("store status");
        };
        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&catbird_mls::storage::ConversationRow {
                    conversation_id: cid.to_string(),
                    group_id: cid.as_bytes().to_vec(),
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: None,
                    epoch: 1,
                    generation: 0,
                    last_seq: 0,
                    unread_count: 0,
                    updated_at_ms: 1_700_000_000_000,
                })
            })
            .expect("seed conversation");

        let mut state = HistoryCatchUp::default();
        set_established(false);
        for _ in 0..4 {
            let locked = mgr.catch_up_history(did, &mut state);
            assert_eq!(locked, Err(HISTORY_LOCKED_MESSAGE.to_string()));
        }
        set_established(true);
        let pass = mgr.catch_up_history(did, &mut state).expect("unlocked");
        assert_eq!(pass.loaded, vec![cid.to_string()], "{:?}", pass.errors);
        let again = mgr
            .catch_up_history(did, &mut HistoryCatchUp::default())
            .expect("after a restart");
        assert_eq!(again, HistoryPass::default());
    }

    #[test]
    fn signer_missing_is_not_reported_as_enrolled() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmoslostsigneraaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let (mgr, _) = lose_local_db_after_enrolling(tmp.path(), did, &live_tx);

        assert!(mgr.is_opted_in(did));
        assert!(
            mgr.status(did).expect("status").is_none(),
            "a surviving opt-in marker must not stand in for device enrollment"
        );
        let err = mgr
            .setup_recovery_code(did)
            .expect_err("no recovery code before this device is enrolled");
        assert_eq!(err, DEVICE_NOT_ENROLLED_MESSAGE);
    }

    #[test]
    fn signer_missing_reenrolls_under_a_fresh_device_id() {
        // The server either still holds the old device, or was reset and forgot it while the
        // account's public device record survived.
        for server_forgot_device in [false, true] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let did = "did:plc:catmosreenrollaaaaaaaaaa";
            let live_tx = FaultableLiveTransport::new(did);
            let (mgr, old_device) = lose_local_db_after_enrolling(tmp.path(), did, &live_tx);
            if server_forgot_device {
                live_tx.state.lock().unwrap().chat_keys.clear();
            }

            mgr.enable_and_enroll(did, None).unwrap_or_else(|e| {
                panic!("re-enroll (server_forgot_device={server_forgot_device}): {e}")
            });
            assert!(mgr.status(did).expect("status").is_some());
            assert_ne!(mgr.current_device_id(did).unwrap().unwrap(), old_device);
        }
    }

    #[test]
    fn signer_mismatch_on_server_replaces_the_device_id_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosmismatchaaaaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let (mgr, old_device) = lose_local_db_after_enrolling(tmp.path(), did, &live_tx);
        // Without the marker nothing local says this ID was used before; only the server does.
        mgr.set_opted_in(did, false).unwrap();
        live_tx.state.lock().unwrap().repo.clear();

        mgr.enable_and_enroll(did, None).expect("enroll");
        assert!(mgr.is_opted_in(did));
        assert_ne!(mgr.current_device_id(did).unwrap().unwrap(), old_device);
    }

    #[test]
    fn signer_replacement_survives_a_refused_keychain_delete() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosrefuseddeleteaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let (mut mgr, old_device) = lose_local_db_after_enrolling(tmp.path(), did, &live_tx);
        let did_hash = account_did_hash_hex(did).unwrap();
        let old_signer = HashMap::from([(format!("sig:mls-signer:{did_hash}"), vec![0x77; 64])]);
        mgr.keystore = Arc::new(DesktopKeyStore {
            backend: KeyStoreBackend::SimulatedDeleteRefused(Mutex::new(old_signer)),
            dpop_tokens: Mutex::new(HashMap::new()),
        });

        mgr.enable_and_enroll(did, None)
            .expect("a leftover signer entry must not stop the reset halfway");
        assert!(mgr.status(did).unwrap().is_some());
        assert_ne!(mgr.current_device_id(did).unwrap().unwrap(), old_device);
    }

    /// Leaves a database on disk that the stored key no longer opens.
    fn replace_db_key_after_enrolling(
        data_dir: &Path,
        did: &str,
        live_tx: &Arc<FaultableLiveTransport>,
    ) -> (DesktopMlsManager, PathBuf, Vec<u8>) {
        let mgr = live_manager(data_dir, live_tx);
        mgr.enable_and_enroll(did, None).expect("first enroll");
        let did_hash = account_did_hash_hex(did).unwrap();
        let client = mgr.clients.lock().unwrap().remove(&did_hash).unwrap();
        client.prepare_for_background().unwrap();
        drop(client);
        mgr.keystore
            .write_secret(&format!("db-key:{did_hash}"), &[0x5a; 32])
            .unwrap();
        let db_path = data_dir.join("catbird-mls").join(format!("{did_hash}.db"));
        let bytes = std::fs::read(&db_path).unwrap();
        (mgr, db_path, bytes)
    }

    #[test]
    fn unreadable_db_is_set_aside_when_chat_is_not_enabled_here() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosunreadableaaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let (mgr, db_path, old_bytes) = replace_db_key_after_enrolling(tmp.path(), did, &live_tx);
        mgr.set_opted_in(did, false).unwrap();

        mgr.enable_and_enroll(did, None)
            .expect("enroll with a new database");
        assert!(mgr.status(did).unwrap().is_some());
        let kept: Vec<PathBuf> = std::fs::read_dir(tmp.path().join(UNREADABLE_DB_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().path().join(db_path.file_name().unwrap()))
            .collect();
        assert_eq!(kept.len(), 1, "the old database is kept, not deleted");
        assert_eq!(std::fs::read(&kept[0]).unwrap(), old_bytes);
    }

    #[test]
    fn unreadable_db_is_left_alone_while_chat_is_enabled_here() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosunreadableenabledaa";
        let live_tx = FaultableLiveTransport::new(did);
        let (mgr, db_path, old_bytes) = replace_db_key_after_enrolling(tmp.path(), did, &live_tx);

        let err = mgr.enable_and_enroll(did, None).expect_err("wrong key");
        assert_eq!(err, UNREADABLE_DB_MESSAGE);
        assert_eq!(std::fs::read(&db_path).unwrap(), old_bytes);
    }

    #[test]
    fn signer_present_keeps_its_device_id_when_enrolling_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmoskeepidentityaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let mgr = live_manager(tmp.path(), &live_tx);
        mgr.enable_and_enroll(did, None).expect("enroll");
        let device = mgr.current_device_id(did).unwrap();
        mgr.enable_and_enroll(did, None).expect("enroll again");
        assert_eq!(mgr.current_device_id(did).unwrap(), device);
        assert!(mgr.status(did).unwrap().is_some());
    }

    #[test]
    fn signer_awaiting_approval_cannot_create_a_recovery_code() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmospendingcodeaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        live_tx.pending_approval.store(true, Ordering::SeqCst);
        let mgr = live_manager(tmp.path(), &live_tx);
        mgr.enable_and_enroll(did, None).expect("enroll");
        assert!(mgr.is_device_pending_approval(did).unwrap());
        assert!(
            mgr.status(did).unwrap().is_some(),
            "pending is enrolled, so onboarding shows approval instead of enrolling again"
        );
        let err = mgr.setup_recovery_code(did).expect_err("pending device");
        assert_eq!(err, DEVICE_PENDING_APPROVAL_MESSAGE);
    }

    #[test]
    fn spaces_gate_blocks_enrollment_when_pds_lacks_spaces_i15() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), false);
        let did = "did:plc:catmosnospacesuser001";

        let err = mgr
            .enable_and_enroll_for_test(did, Some(false), None)
            .expect_err("PDS without Spaces must reject enrollment");
        assert!(err.contains("does not support encrypted chat"), "{err}");
        assert!(!mgr.is_opted_in(did));
    }

    #[test]
    fn delete_account_data_fails_closed_when_remote_delete_errors_d3() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosdfailclosedaaaaaaa";
        let did_hash = account_did_hash_hex(did).expect("did hash");
        let live_tx = FaultableLiveTransport::new(did);
        let mgr = DesktopMlsManager::new_with_live_transport_for_testing(
            tmp.path().to_path_buf(),
            Arc::clone(&live_tx) as Arc<dyn PlatformTransport>,
            LIVE_PDS_URL,
            LIVE_DS_URL,
            LIVE_DS_DID,
        );

        mgr.enable_and_enroll(did, None)
            .expect("enroll should succeed");
        assert!(mgr.is_opted_in(did));
        let db_path = tmp
            .path()
            .join("catbird-mls")
            .join(format!("{did_hash}.db"));
        assert!(db_path.exists());

        live_tx.set_delete_fault(true);
        let err = mgr
            .delete_account_data(did)
            .expect_err("D-3: remote delete failure must fail closed");
        assert!(!err.is_empty());
        assert!(
            mgr.is_opted_in(did),
            "D-3: opt-in marker must remain intact when remote delete fails"
        );
        assert!(
            db_path.exists(),
            "D-3: encrypted SQLite DB must remain intact when remote delete fails"
        );

        live_tx.set_delete_fault(false);
        mgr.delete_account_data(did)
            .expect("delete_account_data succeeds once remote delete succeeds");
        assert!(!mgr.is_opted_in(did));
        assert!(!db_path.exists());
    }

    #[test]
    fn opening_a_chat_marks_read_locally_and_coalesces_mailbox_writes() {
        use crate::service::{DesktopEngine, SystemBrowserOpener};
        use catbird_mls::payload_types::MLSMessagePayload;
        use catbird_mls::storage::{ConversationRow, MessageRow};

        let tmp = tempfile::tempdir().unwrap();
        let did = "did:plc:catmosreadstateaaaaaaaaa";
        let cid = "01900000-0000-7000-8000-0000000000aa";
        let transport = FaultableLiveTransport::new(did);
        let mgr = Arc::new(live_manager(tmp.path(), &transport));
        assert!(
            mgr.enable_and_enroll(did, None)
                .expect("enroll")
                .backup_enabled
        );
        let client = mgr.open_or_get_client(did).unwrap();
        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(SystemBrowserOpener),
            mgr.clone(),
            did.to_string(),
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let pending = || {
            client
                .db()
                .read_tx(|tx| tx.list_pending_ops_by_kind("native_read_state_advance"))
                .unwrap()
        };
        let unread = || {
            client
                .db()
                .read_tx(|tx| Ok(tx.get_conversation(cid)?.unwrap().unread_count))
                .unwrap()
        };

        transport.http_requests.store(0, Ordering::SeqCst);
        for seq in 1..=2 {
            client
                .db()
                .write_tx(|tx| {
                    tx.upsert_conversation(&ConversationRow {
                        conversation_id: cid.to_owned(),
                        group_id: vec![1, 2, 3, 4],
                        generation: 1,
                        epoch: 1,
                        last_seq: seq,
                        sequencer_did: LIVE_DS_DID.to_owned(),
                        space_uri: None,
                        title: None,
                        unread_count: 1,
                        updated_at_ms: 1_763_120_000_000 + seq,
                    })?;
                    tx.insert_message(&MessageRow {
                        message_id: format!("msg-{seq}"),
                        conversation_id: cid.to_owned(),
                        group_id: vec![1, 2, 3, 4],
                        seq,
                        epoch: 1,
                        sender_did: "did:plc:catmospeerbbbbbbbbbbbbbb".to_owned(),
                        sender_device_id: "00000000-0000-4000-8000-000000000002".to_owned(),
                        plaintext_json: serde_json::to_string(&MLSMessagePayload::text("hello"))
                            .unwrap(),
                        created_at_ms: 1_763_120_000_000 + seq,
                        is_own: false,
                    })?;
                    Ok(())
                })
                .unwrap();
            rt.block_on(engine.get_messages(cid.to_owned(), None, Some(false)))
                .unwrap();
            rt.block_on(engine.get_messages(cid.to_owned(), Some(seq.to_string()), None))
                .unwrap();
            assert_eq!(unread(), 1, "previews and older pages must not mark read");

            let page = rt
                .block_on(engine.get_messages(cid.to_owned(), None, None))
                .unwrap();
            assert_eq!(page.last().unwrap().sequence_number, seq as u64);
            assert_eq!(unread(), 0);
        }
        assert_eq!(
            transport.http_requests.load(Ordering::SeqCst),
            0,
            "loading local rows must not wait on the mailbox"
        );
        assert_eq!(pending().len(), 1);
        mgr.flush_labyrinth_queue(did).expect("publish read state");
        assert!(pending().is_empty());
        assert_eq!(
            mgr.get_read_state(did, cid)
                .unwrap()
                .unwrap()
                .read_through_seq,
            2
        );
    }

    #[test]
    fn read_state_roundtrip_via_space() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosreadstateaaaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let mgr = DesktopMlsManager::new_with_live_transport_for_testing(
            tmp.path().to_path_buf(),
            Arc::clone(&live_tx) as Arc<dyn PlatformTransport>,
            LIVE_PDS_URL,
            LIVE_DS_URL,
            LIVE_DS_DID,
        );

        mgr.enable_and_enroll(did, None)
            .expect("enroll should succeed");

        let convo_id = "01900000-0000-7000-8000-0000000000aa";
        assert!(
            mgr.get_read_state(did, convo_id)
                .expect("initial get")
                .is_none()
        );

        let r5 = mgr
            .advance_read_state(did, convo_id, 5)
            .expect("advance to 5");
        assert_eq!(r5.read_through_seq, 5);

        let r3 = mgr
            .advance_read_state(did, convo_id, 3)
            .expect("monotonic advance with smaller seq");
        assert_eq!(r3.read_through_seq, 5);

        let listed_reads = mgr.list_read_states(did).expect("list read states");
        assert_eq!(listed_reads.len(), 1);
        assert_eq!(listed_reads[0].conversation_id, convo_id);
        assert_eq!(listed_reads[0].read_through_seq, 5);
    }

    #[test]
    fn desktop_keystore_fails_closed_when_os_keyring_unavailable() {
        let store = DesktopKeyStore::new_simulated_unavailable("Secret Service locked");
        let err = store
            .load_or_create_db_key("a".repeat(64))
            .expect_err("locked OS keyring must fail closed without RAM fallback");
        assert!(err.to_string().contains("refusing ephemeral fallback"));
        assert!(
            store
                .store_signature_keypair("key-1".to_string(), vec![1u8; 32])
                .is_err()
        );
        assert!(store.load_signature_keypair("key-1".to_string()).is_err());
        assert!(store.delete_account_keys("a".repeat(64)).is_err());
    }

    fn seed_v1_sqlcipher_db(db_path: &Path, db_key: &[u8; 32]) {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir catbird-mls");
        }
        let key_spec = catbird_mls::storage::driver_native::derive_sqlcipher_96hex_key_spec(db_key);
        let conn = rusqlite::Connection::open(db_path).expect("open v1 db");
        conn.execute_batch(&format!(
            "PRAGMA key = \"{key_spec}\";\n\
             PRAGMA cipher_plaintext_header_size = 32;\n\
             PRAGMA journal_mode = WAL;\n"
        ))
        .expect("configure sqlcipher");
        conn.execute_batch(catbird_mls::storage::schema::UNIFIED_SCHEMA_DDL)
            .expect("init v1 unified schema");
        conn.execute(
            "INSERT OR REPLACE INTO account_meta(key, value_json, updated_at_ms) VALUES(?1, ?2, 0)",
            [catbird_mls::storage::schema::LOCAL_STATE_FORMAT_KEY, "1"],
        )
        .expect("stamp v1 format version");
    }

    #[test]
    fn v1_db_triggers_single_clean_slate_reset_preserving_oauth_and_opt_in() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosv1resettest000001";
        let did_hash = account_did_hash_hex(did).expect("did hash");

        // Seed v1 DB, old .device UUIDv4, .enabled opt-in marker, and OAuth store files/key.
        let old_db_key = [0x42u8; 32];
        let old_signer_key = vec![0x99u8; 64];
        let old_device_id = uuid::Uuid::new_v4().hyphenated().to_string();

        let keystore = Arc::new(DesktopKeyStore::new_in_memory());
        keystore
            .write_secret(&format!("db-key:{did_hash}"), &old_db_key)
            .expect("seed old db key");
        keystore
            .store_signature_keypair(format!("mls-signer:{did_hash}"), old_signer_key.clone())
            .expect("seed old signer key");
        // Sentinel simulating unrelated OAuth key material that must never be touched.
        keystore
            .write_secret("oauth_store_key", b"preserved-oauth-key")
            .expect("seed oauth sentinel");

        let db_path = tmp
            .path()
            .join("catbird-mls")
            .join(format!("{did_hash}.db"));
        seed_v1_sqlcipher_db(&db_path, &old_db_key);

        let opt_dir = tmp.path().join("mls-opt-in");
        std::fs::create_dir_all(&opt_dir).expect("mkdir mls-opt-in");
        let enabled_path = opt_dir.join(format!("{did_hash}.enabled"));
        let device_path = opt_dir.join(format!("{did_hash}.device"));
        std::fs::write(&enabled_path, b"1").expect("seed .enabled");
        std::fs::write(&device_path, old_device_id.as_bytes()).expect("seed old .device");

        let oauth_dir = tmp.path().join("oauth");
        std::fs::create_dir_all(&oauth_dir).expect("mkdir oauth");
        let oauth_store_file = oauth_dir.join("catmos-desktop.enc");
        std::fs::write(&oauth_store_file, b"encrypted-session").expect("seed oauth store");

        let mgr = DesktopMlsManager::new_with_keystore_for_testing(
            tmp.path().to_path_buf(),
            Arc::clone(&keystore),
            true,
        );

        let client = mgr
            .open_or_get_client(did)
            .expect("v1 DB should trigger one clean-slate reset and reopen as v3");
        assert_eq!(
            mgr.open_attempts(),
            2,
            "open_or_get_client must retry at most once (initial open + 1 retry)"
        );

        // Verify reopened DB is format version 3 with active generation stamp.
        let (fmt_ver, generation) = client
            .db()
            .read_tx(|tx| {
                Ok((
                    tx.get_account_meta(catbird_mls::storage::schema::LOCAL_STATE_FORMAT_KEY)?,
                    tx.get_account_meta(catbird_mls::storage::schema::CHAT_DATA_GENERATION_KEY)?,
                ))
            })
            .expect("read reopened account_meta");
        assert_eq!(
            fmt_ver.as_deref(),
            Some("3"),
            "reopened DB must be format version 3"
        );
        assert_eq!(
            generation.as_deref(),
            Some(catbird_mls::storage::schema::CHAT_DATA_GENERATION)
        );

        // Verify fresh UUIDv4 .device and rotated MLS keys.
        let new_device_id = mgr
            .current_device_id(did)
            .expect("read new device id")
            .expect("device id present");
        assert_ne!(
            new_device_id, old_device_id,
            "clean-slate reset must mint a fresh UUIDv4 device ID"
        );
        let new_db_key = keystore
            .read_secret(&format!("db-key:{did_hash}"))
            .expect("read new db key")
            .expect("new db key present");
        assert_eq!(new_db_key.len(), 32);
        assert_ne!(
            new_db_key.as_slice(),
            &old_db_key,
            "clean-slate reset must replace old db-key"
        );
        assert!(
            keystore
                .load_signature_keypair(format!("mls-signer:{did_hash}"))
                .expect("read signer key")
                .is_none(),
            "clean-slate reset must remove old sig:mls-signer key"
        );

        // Verify OAuth session & opt-in marker were completely preserved.
        assert!(enabled_path.exists(), ".enabled opt-in marker must remain");
        assert_eq!(
            std::fs::read(&oauth_store_file).expect("read oauth store"),
            b"encrypted-session"
        );
        assert_eq!(
            keystore
                .read_secret("oauth_store_key")
                .expect("read oauth sentinel")
                .as_deref(),
            Some(b"preserved-oauth-key".as_slice())
        );
    }

    #[test]
    fn v1_reset_fails_closed_without_wiping_oauth_or_looping_when_keyring_unavailable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosv1lockedkey000001";
        let did_hash = account_did_hash_hex(did).expect("did hash");

        let old_db_key = [0x55u8; 32];
        let db_path = tmp
            .path()
            .join("catbird-mls")
            .join(format!("{did_hash}.db"));
        seed_v1_sqlcipher_db(&db_path, &old_db_key);

        let opt_dir = tmp.path().join("mls-opt-in");
        std::fs::create_dir_all(&opt_dir).expect("mkdir mls-opt-in");
        let enabled_path = opt_dir.join(format!("{did_hash}.enabled"));
        let device_path = opt_dir.join(format!("{did_hash}.device"));
        let old_device_id = uuid::Uuid::new_v4().hyphenated().to_string();
        std::fs::write(&enabled_path, b"1").expect("seed .enabled");
        std::fs::write(&device_path, old_device_id.as_bytes()).expect("seed .device");

        let oauth_dir = tmp.path().join("oauth");
        std::fs::create_dir_all(&oauth_dir).expect("mkdir oauth");
        let oauth_store_file = oauth_dir.join("catmos-desktop.enc");
        std::fs::write(&oauth_store_file, b"encrypted-session").expect("seed oauth store");

        // Case 1: Keyring locked on open — fails closed immediately without retry or file wipes.
        let locked_store = Arc::new(DesktopKeyStore::new_simulated_unavailable("locked"));
        let mgr_locked = DesktopMlsManager::new_with_keystore_for_testing(
            tmp.path().to_path_buf(),
            locked_store,
            true,
        );
        let err = mgr_locked
            .open_or_get_client(did)
            .err()
            .expect("locked keyring must fail closed");
        assert!(
            err.to_ascii_lowercase().contains("keyring"),
            "error must mention keyring: {err}"
        );
        assert!(
            mgr_locked.open_attempts() <= 1,
            "locked keyring must not retry/loop (attempts={})",
            mgr_locked.open_attempts()
        );
        assert!(db_path.exists());
        assert!(enabled_path.exists());
        assert_eq!(
            std::fs::read_to_string(&device_path).expect("read .device"),
            old_device_id
        );
        assert_eq!(
            std::fs::read(&oauth_store_file).expect("read oauth store"),
            b"encrypted-session"
        );

        // Case 2: Keyring readable on initial open (so v1 triggers LocalStateFormatUnsupported),
        // then refuses writes during clean-slate reset — must fail closed BEFORE deleting DB,
        // .device, .enabled, or OAuth files and retry 0 times.
        let mut seeded_keys = HashMap::new();
        seeded_keys.insert(format!("db-key:{did_hash}"), old_db_key.to_vec());
        seeded_keys.insert(format!("sig:mls-signer:{did_hash}"), vec![0x77u8; 64]);
        seeded_keys.insert(
            "oauth_store_key".to_string(),
            b"preserved-oauth-key".to_vec(),
        );
        let write_locked_store = Arc::new(DesktopKeyStore::new_simulated_write_unavailable(
            seeded_keys,
            "locked during reset",
        ));
        let mgr_write_locked = DesktopMlsManager::new_with_keystore_for_testing(
            tmp.path().to_path_buf(),
            Arc::clone(&write_locked_store),
            true,
        );
        let err = mgr_write_locked
            .open_or_get_client(did)
            .err()
            .expect("write-locked keyring during v1 reset must fail closed");
        assert!(
            err.to_ascii_lowercase().contains("keyring"),
            "error must mention keyring: {err}"
        );
        assert_eq!(
            mgr_write_locked.open_attempts(),
            1,
            "write-locked keyring must fail before retrying open"
        );
        assert!(
            db_path.exists(),
            "v1 DB must not be deleted when keyring write fails"
        );
        assert!(enabled_path.exists(), ".enabled marker must remain");
        assert_eq!(
            std::fs::read_to_string(&device_path).expect("read .device"),
            old_device_id
        );
        assert_eq!(
            std::fs::read(&oauth_store_file).expect("read oauth store"),
            b"encrypted-session"
        );
    }

    #[test]
    fn archive_candidate_discovery_merges_and_deduplicates_all_sources() {
        let ids = collect_archive_candidate_conversation_ids(
            vec!["convo-local".to_string(), "convo-shared".to_string()],
            vec![
                "conversation_kind:convo-ds-only".to_string(),
                "conversation_kind:convo-shared".to_string(),
                "unrelated_meta:ignored".to_string(),
            ],
            vec![
                "convo-readstate".to_string(),
                "convo-ds-only".to_string(),
                "  ".to_string(),
            ],
        );
        assert_eq!(
            ids,
            vec![
                "convo-ds-only".to_string(),
                "convo-local".to_string(),
                "convo-readstate".to_string(),
                "convo-shared".to_string(),
            ]
        );
    }

    #[test]
    fn desktop_transport_reuses_pooled_keepalive_connections_across_sequential_calls() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_server = Arc::clone(&accepted);

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            accepted_server.fetch_add(1, Ordering::SeqCst);
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("set timeout");
            for i in 0..4usize {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let n = stream.read(&mut tmp).expect("read request");
                    assert!(n > 0, "unexpected EOF before request {i}");
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let body = format!("{{\"seq\":{i}}}");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).expect("write response");
                stream.flush().expect("flush");
            }
        });

        let transport = DesktopTransport::new(None);
        // First 2 requests from a plain thread, next 2 from inside an active Tokio runtime.
        for i in 0..2usize {
            let resp = transport
                .execute_http(PlatformHttpRequest {
                    method: "GET".to_string(),
                    url: format!("http://{addr}/ping/{i}"),
                    headers: vec![],
                    body: None,
                })
                .expect("sequential pooled HTTP request must succeed");
            assert_eq!(resp.status, 200);
            assert_eq!(
                String::from_utf8(resp.body).unwrap(),
                format!("{{\"seq\":{i}}}")
            );
        }

        let caller_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("caller rt");
        caller_rt.block_on(async {
            for i in 2..4usize {
                let resp = transport
                    .execute_http(PlatformHttpRequest {
                        method: "GET".to_string(),
                        url: format!("http://{addr}/ping/{i}"),
                        headers: vec![],
                        body: None,
                    })
                    .expect("nested-runtime pooled HTTP request must succeed");
                assert_eq!(resp.status, 200);
                assert_eq!(
                    String::from_utf8(resp.body).unwrap(),
                    format!("{{\"seq\":{i}}}")
                );
            }
        });

        server.join().expect("server thread");
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "all 4 requests should reuse the single keep-alive pooled connection"
        );
    }

    #[test]
    fn home_ds_resolve_did_fallback_only_matches_configured_home_ds_and_preserves_d1() {
        let own_ds_req = PlatformHttpRequest {
            method: "GET".to_string(),
            url: "https://api.catbird.blue/xrpc/com.atproto.identity.resolveDid?did=did%3Aweb%3Achat.catbird.blue".to_string(),
            headers: vec![],
            body: None,
        };
        assert_eq!(
            home_ds_resolve_did_fallback_url(
                &own_ds_req,
                "https://api.catbird.blue",
                "https://chat.catbird.blue",
                "did:web:chat.catbird.blue",
            ),
            Some("https://chat.catbird.blue/.well-known/did.json".to_string())
        );

        // Foreign did:web:* must NEVER fall back directly (preserves D1).
        let foreign_ds_req = PlatformHttpRequest {
            method: "GET".to_string(),
            url: "https://api.catbird.blue/xrpc/com.atproto.identity.resolveDid?did=did%3Aweb%3Aforeign.example.com".to_string(),
            headers: vec![],
            body: None,
        };
        assert_eq!(
            home_ds_resolve_did_fallback_url(
                &foreign_ds_req,
                "https://api.catbird.blue",
                "https://chat.catbird.blue",
                "did:web:chat.catbird.blue",
            ),
            None
        );

        // Non-resolveDid XRPCs and non-GET requests never match.
        let other_req = PlatformHttpRequest {
            method: "GET".to_string(),
            url: "https://api.catbird.blue/xrpc/com.atproto.space.getSpace?did=did%3Aweb%3Achat.catbird.blue".to_string(),
            headers: vec![],
            body: None,
        };
        assert_eq!(
            home_ds_resolve_did_fallback_url(
                &other_req,
                "https://api.catbird.blue",
                "https://chat.catbird.blue",
                "did:web:chat.catbird.blue",
            ),
            None
        );
    }

    #[test]
    fn desktop_transport_warm_send_service_auth_is_single_use_and_respects_opt_in_and_invalidation()
    {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingAuth {
            calls: Arc<AtomicUsize>,
        }
        impl AccountAuth for CountingAuth {
            fn service_token<'a>(
                &'a self,
                audience: &'a str,
                method: &'a str,
            ) -> AuthFuture<'a, String> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                let tok = format!("jti-{method}-{audience}-{n}");
                Box::pin(async move { Ok(tok) })
            }
            fn pds_exchange<'a>(
                &'a self,
                _request: &'a PlatformHttpRequest,
            ) -> AuthFuture<'a, PlatformHttpResponse> {
                Box::pin(async {
                    Ok(PlatformHttpResponse {
                        status: 200,
                        headers: vec![],
                        body: b"{}".to_vec(),
                    })
                })
            }
        }

        // ctl #2: Un-opted-in accounts must NEVER mint service tokens on warmSendServiceAuth.
        let tmp = tempfile::tempdir().expect("tempdir");
        let (event_tx, _) = broadcast::channel(16);
        let mgr = DesktopMlsManager::new(tmp.path().to_path_buf(), event_tx);
        let opt_out_calls = Arc::new(AtomicUsize::new(0));
        mgr.set_account_did(Some("did:plc:alicewarmtest00000000001".to_string()));
        mgr.set_account_auth(Some((
            "https://pds.example.test".to_string(),
            Arc::new(CountingAuth {
                calls: opt_out_calls.clone(),
            }),
        )));
        let opted_out_res = desktop_http_runtime()
            .block_on(mgr.warm_send_service_auth("did:plc:alicewarmtest00000000001"))
            .expect("warm_send_service_auth on opted-out account");
        assert!(!opted_out_res);
        assert_eq!(opt_out_calls.load(Ordering::SeqCst), 0);

        // Local mock DS server recording Authorization headers across 2 sendMessage POSTs.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock DS");
        let addr = listener.local_addr().expect("addr");
        let seen_auths = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = seen_auths.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            for _ in 0..2 {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).expect("read");
                let raw = String::from_utf8_lossy(&buf[..n]);
                let auth_line = raw
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                seen_clone.lock().unwrap().push(auth_line);
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\n{}",
                    )
                    .expect("write");
            }
        });

        let calls = Arc::new(AtomicUsize::new(0));
        let transport = DesktopTransport::new(None);
        let ds_url = format!("http://{addr}");
        transport.configure_endpoints(
            "https://pds.example.test",
            &ds_url,
            "did:web:chat.catbird.blue",
        );
        transport.set_account_did(Some("did:plc:alicewarmtest00000000001".to_string()));
        transport.set_account_auth(Some(Arc::new(CountingAuth {
            calls: calls.clone(),
        })));

        // Warm + duplicate warm (<30s) -> exactly 1 service_token call.
        assert!(
            desktop_http_runtime()
                .block_on(transport.warm_send_service_auth_async())
                .unwrap()
        );
        assert!(
            desktop_http_runtime()
                .block_on(transport.warm_send_service_auth_async())
                .unwrap()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let send_req = || PlatformHttpRequest {
            method: "POST".to_string(),
            url: format!("{ds_url}/xrpc/blue.catbird.chat.sendMessage"),
            headers: vec![PlatformHttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body: Some(b"{}".to_vec()),
        };

        // 1st sendMessage consumes jti #1 with 0 new service_token calls.
        let r1 = transport.execute_http(send_req()).expect("send 1");
        assert_eq!(r1.status, 200);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 2nd sendMessage without re-warming MUST NOT reuse jti #1; it mints jti #2.
        let r2 = transport.execute_http(send_req()).expect("send 2");
        assert_eq!(r2.status, 200);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        server.join().expect("join server");
        let auths = seen_auths.lock().unwrap().clone();
        assert_eq!(auths.len(), 2);
        assert_ne!(
            auths[0], auths[1],
            "ENFORCE_JTI: sendMessage tokens must never be reused"
        );

        // Account change immediately invalidates any staged warm token.
        assert!(
            desktop_http_runtime()
                .block_on(transport.warm_send_service_auth_async())
                .unwrap()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        transport.set_account_did(Some("did:plc:bobwarmtest0000000000002".to_string()));
        assert!(transport.warm_send_auth.lock().unwrap().is_none());
    }
}

// Older messages contain alpha Space URIs. Normalize only when reading a stored
// attachment locator so the credential request and signed read use the current URI.
fn attachment_space(stored: &str) -> Result<SpaceRef, petrel_core::SyntaxError> {
    let current = AtUri::from_legacy_space_uri(stored);
    SpaceRef::parse(current.as_deref().unwrap_or(stored))
}

/// Split a Space attachment locator into `(spaceURI, repoDID, cid)`.
///
/// Accepts both shapes Catbird iOS reads (`MLSSpaceBlobLocator.parse`):
/// `"{spaceURI}|{repoDID}|{cid}"` and `"{spaceURI}/{repoDID}#{cid}"`.
pub(crate) fn split_attachment_locator(locator: &str) -> Option<(&str, &str, &str)> {
    let trimmed = locator.trim();
    if trimmed.contains('|') {
        let mut parts = trimmed.splitn(3, '|');
        let (space, repo, cid) = (parts.next()?, parts.next()?, parts.next()?);
        return (!space.trim().is_empty() && !repo.trim().is_empty() && !cid.trim().is_empty())
            .then_some((space, repo, cid));
    }
    let (before_hash, cid) = trimmed.split_once('#')?;
    let (space, repo) = before_hash.rsplit_once('/')?;
    (!space.is_empty() && !repo.is_empty() && !cid.is_empty()).then_some((space, repo, cid))
}

#[cfg(test)]
mod attachment_locator_tests {
    use super::split_attachment_locator;

    const SPACE: &str =
        "at://did:web:chat.catbird.blue/space/blue.catbird.partridge.conversation/abc";

    #[test]
    fn legacy_and_current_attachment_spaces_use_the_same_wire_value() {
        let current = "at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/abc";
        assert_eq!(super::attachment_space(SPACE).unwrap().as_str(), current);
        assert_eq!(super::attachment_space(current).unwrap().as_str(), current);
        assert!(super::attachment_space(&format!("{SPACE}/unexpected")).is_err());
    }

    #[test]
    fn splits_pipe_locator() {
        let raw = format!("{SPACE}|did:plc:writer|bafkreicid");
        assert_eq!(
            split_attachment_locator(&raw),
            Some((SPACE, "did:plc:writer", "bafkreicid"))
        );
    }

    #[test]
    fn splits_hash_locator() {
        let raw = format!("{SPACE}/did:plc:writer#bafkreicid");
        assert_eq!(
            split_attachment_locator(&raw),
            Some((SPACE, "did:plc:writer", "bafkreicid"))
        );
    }

    #[test]
    fn rejects_bare_cid_and_empty_parts() {
        assert_eq!(split_attachment_locator("bafkreicid"), None);
        assert_eq!(split_attachment_locator("||"), None);
        assert_eq!(
            split_attachment_locator(&format!("{SPACE}/did:plc:writer#")),
            None
        );
    }

    #[test]
    fn derives_caller_role_from_stored_roster_and_rejects_oversized_declared_attachment() {
        use catbird_mls::groups::lifecycle::MemberRole;
        let roster_json = r#"{"roster":{"did:plc:alice":{"status":"active","role":"admin"},"did:plc:bob":{"status":"active","role":"member"}}}"#;
        assert_eq!(
            super::derive_caller_member_role_from_metadata_json(roster_json, "did:plc:alice"),
            MemberRole::Admin
        );
        assert_eq!(
            super::derive_caller_member_role_from_metadata_json(roster_json, "did:plc:bob"),
            MemberRole::Member
        );
        assert_eq!(
            super::derive_caller_member_role_from_metadata_json("{}", "did:plc:alice"),
            MemberRole::Member
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        let (event_tx, _) = tokio::sync::broadcast::channel(16);
        let mgr = super::DesktopMlsManager::new(tmp.path().to_path_buf(), event_tx);
        let err = mgr
            .download_conversation_attachment(
                "did:plc:alice",
                &format!(
                    "{}|did:plc:writer|bafkreicid",
                    "at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/abc"
                ),
                &[0x11; 32],
                &[0x22; 12],
                &"aa".repeat(32),
                Some(20 * 1024 * 1024),
            )
            .expect_err("declared size above 15 MiB must fail before network I/O");
        assert!(err.contains("exceeds maximum allowed"));
    }

    #[test]
    fn desktop_member_roles_read_verified_stored_roster_not_hardcoded_member() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = super::DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let alice = "did:plc:catmosrolealice000001";
        let bob = "did:plc:catmosrolebob00000002";
        let carol = "did:plc:catmosrolecarol000003";
        mgr.enable_and_enroll_for_test(alice, Some(true), None)
            .expect("enroll alice");

        let cid = "6b84df18-d3cc-4e62-9e95-ac6b11798810";
        let client = mgr.open_or_get_client(alice).expect("open alice client");
        let verified_roster = serde_json::json!({
            alice: { "role": "admin", "status": "active" },
            bob: { "role": "member", "status": "active" },
            carol: { "role": "admin", "status": "pending" },
        });
        client
            .db()
            .write_tx(|tx| {
                tx.put_account_meta(
                    &catbird_mls::client::chat_wire::conversation_roster_key(cid),
                    &verified_roster.to_string(),
                    1_700_000_000_000,
                )
            })
            .expect("write verified roster");

        let members_with_roles = mgr
            .attach_verified_member_roles(
                alice,
                &cid.to_uppercase(),
                vec![alice.to_string(), bob.to_string(), carol.to_string()],
            )
            .expect("attach verified roles");

        assert_eq!(
            members_with_roles,
            vec![
                (alice.to_string(), "admin".to_string()),
                (bob.to_string(), "member".to_string()),
                (carol.to_string(), "member".to_string()),
            ],
            "active admin must be reported as admin; active member and pending admin must fail closed to member"
        );
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn moderator_role_is_preserved_in_verified_roster_and_metadata() {
        let roster_json = r#"{
            "did:plc:admin": {"status": "active", "role": "admin"},
            "did:plc:mod": {"status": "active", "role": "moderator"},
            "did:plc:pendingmod": {"status": "pending", "role": "moderator"},
            "did:plc:member": {"status": "active", "role": "member"}
        }"#;
        let roles = derive_member_roles_from_verified_roster_json(roster_json);
        assert_eq!(
            roles.get("did:plc:admin").map(String::as_str),
            Some("admin")
        );
        assert_eq!(
            roles.get("did:plc:mod").map(String::as_str),
            Some("moderator")
        );
        assert_eq!(
            roles.get("did:plc:pendingmod").map(String::as_str),
            Some("member")
        );
        assert_eq!(
            roles.get("did:plc:member").map(String::as_str),
            Some("member")
        );

        let meta_json = format!(r#"{{"roster":{roster_json}}}"#);
        assert_eq!(
            derive_caller_member_role_from_metadata_json(&meta_json, "did:plc:mod"),
            MemberRole::Moderator
        );
        assert_eq!(
            derive_caller_member_role_from_metadata_json(&meta_json, "did:plc:admin"),
            MemberRole::Admin
        );
        assert_eq!(
            derive_caller_member_role_from_metadata_json(&meta_json, "did:plc:pendingmod"),
            MemberRole::Member
        );
    }

    #[test]
    fn group_session_member_guard_blocks_mls_enrollment_and_routes_to_member() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let group_did = "did:plc:atgrpgroup000000000001";
        let member_did = "did:plc:personalmember0000001";

        let routing = mgr
            .set_session_member_did(group_did, Some(member_did.to_string()))
            .expect("set group session member");
        assert_eq!(
            routing,
            MlsSessionRouting::RouteToApprovingMember {
                group_did: group_did.to_string(),
                member_did: member_did.to_string(),
            }
        );
        assert_eq!(mgr.session_mls_routing(group_did).unwrap(), routing);

        let err = mgr
            .enable_and_enroll(group_did, None)
            .expect_err("group session MUST NEVER enroll in MLS");
        assert!(
            err.contains("GroupSessionMlsForbidden"),
            "unexpected error: {err}"
        );
        assert_eq!(
            mgr.open_attempts(),
            0,
            "guard must reject before opening any MLS SQLCipher DB"
        );
        assert!(!mgr.is_opted_in(group_did));

        // Clearing Session.member returns personal routing.
        let personal = mgr
            .set_session_member_did(member_did, None)
            .expect("personal session routing");
        assert_eq!(
            personal,
            MlsSessionRouting::PersonalAccount {
                actor_did: member_did.to_string(),
            }
        );
    }

    type MockHttpHandler =
        Box<dyn Fn(&PlatformHttpRequest) -> Result<PlatformHttpResponse, MLSError> + Send + Sync>;

    struct MockWorkspaceTransport {
        handler: MockHttpHandler,
    }

    impl PlatformTransport for MockWorkspaceTransport {
        fn execute_http(
            &self,
            request: PlatformHttpRequest,
        ) -> Result<PlatformHttpResponse, MLSError> {
            (self.handler)(&request)
        }

        fn connect_realtime_stream(
            &self,
            _home_ds_endpoint: String,
            _cursor_seq: Option<i64>,
        ) -> Result<(), MLSError> {
            Ok(())
        }

        fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
            Ok(())
        }
    }

    fn json_resp(status: u16, value: serde_json::Value) -> PlatformHttpResponse {
        PlatformHttpResponse {
            status,
            headers: vec![PlatformHttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body: serde_json::to_vec(&value).expect("serialize json"),
        }
    }

    #[test]
    fn atgrp_declaration_did_cannot_enroll_in_mls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let group_did = "did:plc:declaredgroup00000001";
        let tx = Arc::new(MockWorkspaceTransport {
            handler: Box::new(move |req| {
                if req.url.contains("com.atproto.repo.getRecord")
                    && req.url.contains("org.atgrp.declaration")
                {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "uri": format!("at://{group_did}/org.atgrp.declaration/self"),
                            "value": { "$type": "org.atgrp.declaration" }
                        }),
                    ));
                }
                Ok(json_resp(404, serde_json::json!({ "error": "NotFound" })))
            }),
        });
        let mgr = DesktopMlsManager::new_offline_with_transport_for_testing(
            tmp.path().to_path_buf(),
            tx,
            "https://pds.example.test",
            "https://chat.catbird.blue",
            "did:web:chat.catbird.blue",
        );

        let err = mgr
            .enable_and_enroll(group_did, None)
            .expect_err("DID publishing org.atgrp.declaration must be rejected");
        assert!(
            err.contains("GroupDidCannotEnrollInMls"),
            "unexpected error: {err}"
        );
        assert_eq!(mgr.open_attempts(), 0);
    }

    #[test]
    fn local_bluesky_blocks_collapse_channel_messages_only_with_zero_network_calls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = DesktopMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let alice = "did:plc:channelalice000000001";
        let bob_blocked = "did:plc:blockedbob00000000002";
        let carol = "did:plc:allowedcarol000000003";

        mgr.enable_and_enroll_for_test(alice, Some(true), None)
            .expect("enroll alice");
        mgr.set_local_blocked_dids(alice, vec![bob_blocked.to_string()])
            .expect("cache local blocked DID");
        assert_eq!(
            mgr.list_local_blocked_dids(alice).unwrap(),
            vec![bob_blocked.to_string()]
        );

        let client = mgr.open_or_get_client(alice).expect("client");
        let channel_cid = "01900000-0000-7000-8000-000000000101";
        let dm_cid = "01900000-0000-7000-8000-000000000102";

        let binding = WorkspaceBinding {
            group_did: "did:plc:ws0000000000000000001".to_string(),
            channel_space_uri:
                "at:space/did:plc:ws0000000000000000001/blue.catbird.chat.channels/default"
                    .to_string(),
            channel_rkey: "3lgeneral0001".to_string(),
            channel_mode: "mls".to_string(),
            history_policy: catbird_mls::ChannelHistoryPolicy::Shared,
            post_policy: ChannelPostPolicy::ModeratorsAndAdmins,
            predecessor_conversation_id: None,
            history_rolling_days: None,
        };
        let meta_json = serde_json::json!({
            "v": 1,
            "name": "announcements",
            "description": "Official updates",
            "workspaceBinding": binding,
        })
        .to_string();

        client
            .db()
            .write_tx(|tx| {
                for (cid, kind) in [(channel_cid, "channel"), (dm_cid, "direct")] {
                    tx.upsert_conversation(&catbird_mls::storage::ConversationRow {
                        conversation_id: cid.to_string(),
                        group_id: cid.as_bytes().to_vec(),
                        sequencer_did: "did:web:chat.catbird.blue".to_string(),
                        space_uri: None,
                        title: Some(format!("room-{kind}")),
                        epoch: 1,
                        generation: 0,
                        last_seq: 2,
                        unread_count: 0,
                        updated_at_ms: 1_700_000_002_000,
                    })?;
                    tx.put_account_meta(
                        &format!("conversation_kind:{cid}"),
                        kind,
                        1_700_000_000_000,
                    )?;
                    tx.insert_message(&catbird_mls::storage::MessageRow {
                        message_id: format!("{cid}-m1"),
                        conversation_id: cid.to_string(),
                        group_id: cid.as_bytes().to_vec(),
                        epoch: 1,
                        seq: 1,
                        sender_did: bob_blocked.to_string(),
                        sender_device_id: "dev-bob".to_string(),
                        plaintext_json:
                            serde_json::json!({"messageType": "text", "text": "Blocked message"})
                                .to_string(),
                        created_at_ms: 1_700_000_001_000,
                        is_own: false,
                    })?;
                    tx.insert_message(&catbird_mls::storage::MessageRow {
                        message_id: format!("{cid}-m2"),
                        conversation_id: cid.to_string(),
                        group_id: cid.as_bytes().to_vec(),
                        epoch: 1,
                        seq: 2,
                        sender_did: carol.to_string(),
                        sender_device_id: "dev-carol".to_string(),
                        plaintext_json:
                            serde_json::json!({"messageType": "text", "text": "Normal message"})
                                .to_string(),
                        created_at_ms: 1_700_000_002_000,
                        is_own: false,
                    })?;
                }
                tx.upsert_group_metadata(&catbird_mls::storage::GroupMetadataRow {
                    conversation_id: channel_cid.to_string(),
                    metadata_version: 1,
                    epoch: 1,
                    title: Some("announcements".to_string()),
                    description: Some("Official updates".to_string()),
                    avatar_setter_did: None,
                    avatar_blob_cid: None,
                    avatar_sym_key: None,
                    avatar_sha256: None,
                    avatar_mime_type: None,
                    metadata_json: meta_json,
                    updated_at_ms: 1_700_000_000_000,
                })?;
                Ok(())
            })
            .expect("seed conversations & messages");

        // Channel: blocked sender collapsed, allowed sender visible.
        assert!(
            mgr.is_sender_locally_blocked_in_channel(alice, channel_cid, bob_blocked)
                .unwrap()
        );
        assert!(
            !mgr.is_sender_locally_blocked_in_channel(alice, dm_cid, bob_blocked)
                .unwrap()
        );

        let (ch_rows, _) = mgr
            .list_displayable_messages_reactions_and_blocks(alice, channel_cid, None, 20)
            .expect("list channel msgs");
        assert_eq!(ch_rows.len(), 2);
        assert!(
            ch_rows[0].1,
            "blocked sender message in channel MUST be collapsed"
        );
        assert!(
            !ch_rows[1].1,
            "unblocked sender message in channel MUST remain visible"
        );

        let (dm_rows, _) = mgr
            .list_displayable_messages_reactions_and_blocks(alice, dm_cid, None, 20)
            .expect("list dm msgs");
        assert_eq!(dm_rows.len(), 2);
        assert!(
            !dm_rows[0].1,
            "DM messages MUST NOT use channel local-block collapse"
        );

        // Conversation projection carries conversation_kind, workspace_binding, and post_policy.
        let detailed = mgr.list_conversations_detailed(alice, 50).unwrap();
        let ch_entry = detailed
            .iter()
            .find(|(row, _, _, _, _)| row.conversation_id == channel_cid)
            .expect("channel conversation present");
        assert_eq!(ch_entry.4.as_deref(), Some("channel"));
        let extracted = ch_entry
            .2
            .as_ref()
            .and_then(extract_workspace_binding_from_metadata_row)
            .expect("workspace_binding extracted");
        assert_eq!(
            extracted.post_policy,
            ChannelPostPolicy::ModeratorsAndAdmins
        );
        assert_eq!(extracted.group_did, "did:plc:ws0000000000000000001");
    }

    /// Answers what enrolling `alice` asks her server and the delivery service.
    fn enrollment_resp(alice: &str, req: &PlatformHttpRequest) -> PlatformHttpResponse {
        let url = &req.url;
        if url.contains("com.atproto.space.getSpace")
            || url.contains("com.atproto.space.createSpace")
        {
            return json_resp(
                200,
                serde_json::json!({
                    "uri": format!("at:space/{alice}/blue.catbird.partridge.mailbox/self")
                }),
            );
        }
        if url.contains("com.atproto.repo.createRecord")
            || url.contains("com.atproto.repo.putRecord")
        {
            return json_resp(
                200,
                serde_json::json!({
                    "uri": format!("at://{alice}/blue.catbird.chat.device/self"),
                    "cid": "bafydev1"
                }),
            );
        }
        if url.contains("com.atproto.repo.listRecords") {
            return json_resp(200, serde_json::json!({ "records": [] }));
        }
        if url.contains("blue.catbird.chat.enrollDevice") {
            let body: serde_json::Value =
                serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
            let b = &body["signedRequest"]["body"];
            let dev = b["deviceId"].as_str().unwrap_or_default().to_string();
            let pk_raw = catbird_mls::client::chat_wire::json_bytes(&b["signaturePublicKey"])
                .unwrap_or_default();
            let key_id = catbird_mls::canonical_transport::derive_key_id(&pk_raw);
            let pk = if b["signaturePublicKey"].is_string() {
                serde_json::json!({ "$bytes": b["signaturePublicKey"] })
            } else {
                b["signaturePublicKey"].clone()
            };
            return json_resp(
                200,
                serde_json::json!({
                    "authGeneration": 1,
                    "device": {
                        "deviceId": dev,
                        "keyId": key_id,
                        "signaturePublicKey": pk,
                        "authGeneration": 1,
                        "status": "active",
                        "createdAt": "2026-12-28T00:00:00.000Z",
                        "updatedAt": "2026-12-28T00:00:00.000Z",
                        "availablePackageCount": 2,
                        "reservedPackageCount": 0
                    }
                }),
            );
        }
        if url.contains("blue.catbird.chat.publishDirectRequestKeys")
            || url.contains("blue.catbird.chat.replenishKeyPackages")
        {
            return json_resp(200, serde_json::json!({ "accepted": true }));
        }
        json_resp(404, serde_json::json!({ "error": "NotFound" }))
    }

    #[test]
    fn channel_sends_are_held_while_a_departed_member_can_read() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let alice = "did:plc:holdaliceaaaaaaaaaaaaaaa";
        let group = "did:plc:holdgroupaaaaaaaaaaaaaaa";
        let host_origin = "https://groups.catbird.blue";
        let channel = "01900000-0000-7000-8000-000000000301";
        let private_group = "01900000-0000-7000-8000-000000000302";
        let space = format!("at:space/{group}/blue.catbird.chat.channels/default");

        // What the workspace host answers for its member list. None is an outage.
        let members: Arc<StdMutex<Option<Vec<&str>>>> = Arc::new(StdMutex::new(None));
        let members_ref = Arc::clone(&members);
        let host_calls = Arc::new(AtomicUsize::new(0));
        let host_calls_ref = Arc::clone(&host_calls);
        let space_ref = space.clone();
        let tx = Arc::new(MockWorkspaceTransport {
            handler: Box::new(move |req| {
                let url = &req.url;
                if url.contains("getServiceAuth") {
                    return Ok(json_resp(200, serde_json::json!({ "token": "h.p.s" })));
                }
                if url.contains("plc.directory/") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "id": group,
                            "service": [{
                                "id": "#atproto_pds",
                                "type": "AtprotoPersonalDataServer",
                                "serviceEndpoint": host_origin
                            }]
                        }),
                    ));
                }
                if url.contains("org.atgrp.internal.listMembers") {
                    host_calls_ref.fetch_add(1, Ordering::SeqCst);
                    let Some(dids) = members_ref.lock().unwrap().clone() else {
                        return Ok(json_resp(503, serde_json::json!({ "error": "Down" })));
                    };
                    let members: Vec<_> = dids
                        .iter()
                        .map(|did| {
                            serde_json::json!({
                                "actor": { "did": did },
                                "roles": [{ "role": "admin" }]
                            })
                        })
                        .collect();
                    return Ok(json_resp(200, serde_json::json!({ "members": members })));
                }
                if url.contains("org.atgrp.internal.getGroup?") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                                                   "group": { "did": group,
                        "handle": "hold.groups.catbird.blue", "viewer": { "member": true, "actions": [] } },
                                                   "spaces": [{
                                                       "uri": space_ref,
                                                       "spaceType": "blue.catbird.chat.channels",
                                                       "policy": {
                                                           "$type": "org.atgrp.policy",
                                                           "grants": [{ "role": "admin", "read": true }]
                                                       }
                                                   }]
                                               }),
                    ));
                }
                if url.contains("listSpaceRecords") && url.contains("blue.catbird.chat.channel") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "records": [{
                                "uri": format!("at://{group}/blue.catbird.chat.channel/general"),
                                "cid": "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                                "repo": group,
                                "createdAt": "2026-12-28T00:00:00.000Z",
                                "value": {
                                    "$type": "blue.catbird.chat.channel",
                                    "channelMode": "mls",
                                    "conversationId": channel,
                                    "sequencerDid": "did:web:chat.catbird.blue",
                                    "name": "general",
                                    "order": 100,
                                    "historyVisibility": { "$type": "blue.catbird.chat.channel#historyShared" },
                                    "postPolicy": "allMembers",
                                    "archived": false,
                                    "createdAt": "2026-12-28T00:00:00.000Z"
                                }
                            }]
                        }),
                    ));
                }
                if url.contains("listSpaceRecords") || url.contains("listRecords") {
                    return Ok(json_resp(200, serde_json::json!({ "records": [] })));
                }
                Ok(enrollment_resp(alice, req))
            }),
        });
        let mgr = DesktopMlsManager::new_offline_with_transport_for_testing(
            tmp.path().to_path_buf(),
            tx,
            "https://pds.example.test",
            "https://chat.catbird.blue",
            "did:web:chat.catbird.blue",
        );
        mgr.enable_and_enroll(alice, None).expect("enroll alice");
        let client = mgr.open_or_get_client(alice).expect("client");
        for cid in [channel, private_group] {
            client
                .create_group(cid, "did:web:chat.catbird.blue", vec![], None, None)
                .expect("create group");
        }
        let binding = serde_json::json!({
            "groupDid": group,
            "channelSpaceUri": space,
            "channelRkey": "general",
            "channelMode": "mls",
            "historyPolicy": "shared",
            "postPolicy": "allMembers",
        });
        client
            .db()
            .write_tx(|tx| {
                tx.put_account_meta(
                    &format!("channel_workspace_binding:{channel}"),
                    &binding.to_string(),
                    1,
                )
            })
            .expect("link channel to workspace");

        mgr.send_message(alice, private_group, "hi")
            .expect("a private group is never held");
        assert_eq!(host_calls.load(Ordering::SeqCst), 0);

        let message_count = || {
            client
                .list_messages(channel, None, 50)
                .expect("messages")
                .len()
        };
        let before = message_count();
        let outage = mgr.send_message(alice, channel, "hi").unwrap_err();
        assert!(outage.contains("couldn’t check"), "{outage}");

        *members.lock().unwrap() = Some(vec!["did:plc:someoneelseaaaaaaaaaaaaa"]);
        let departed = mgr.send_message(alice, channel, "hi").unwrap_err();
        assert!(
            departed.contains("no longer in this workspace"),
            "{departed}"
        );
        let upload = mgr
            .upload_conversation_attachment(alice, channel, vec![1], "image/png".into())
            .unwrap_err();
        assert!(upload.contains("no longer in this workspace"), "{upload}");
        assert_eq!(message_count(), before, "nothing may be sent while held");

        *members.lock().unwrap() = Some(vec![alice]);
        mgr.send_message(alice, channel, "hi")
            .expect("clean channel");
        assert_eq!(message_count(), before + 1);
    }

    #[test]
    fn workspace_discovery_categories_and_join_workspace_wire_through_manager() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let alice = "did:plc:wsaliceaaaaaaaaaaaaaaaaa";
        let chat_group = "did:plc:chatgroupaaaaaaaaaaaaaaa";
        let plain_group = "did:plc:plaingroupaaaaaaaaaaaaaa";
        let host_origin = "https://groups.catbird.blue";
        let host_did = "did:web:groups.catbird.blue";

        let created_categories: Arc<StdMutex<Vec<serde_json::Value>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let join_requests: Arc<StdMutex<Vec<serde_json::Value>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let cats_ref = Arc::clone(&created_categories);
        let joins_ref = Arc::clone(&join_requests);

        let tx = Arc::new(MockWorkspaceTransport {
            handler: Box::new(move |req| {
                let url = &req.url;
                if url.contains("com.atproto.server.getServiceAuth") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({ "token": "hdr.pay.sig" }),
                    ));
                }
                if url.contains("com.atproto.identity.resolveHandle") {
                    return Ok(json_resp(200, serde_json::json!({ "did": chat_group })));
                }
                if url.contains("plc.directory/") {
                    let target = url.rsplit('/').next().unwrap_or("");
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "id": target,
                            "service": [{
                                "id": "#atproto_pds",
                                "type": "AtprotoPersonalDataServer",
                                "serviceEndpoint": host_origin
                            }]
                        }),
                    ));
                }
                if url.contains("/.well-known/did.json") {
                    return Ok(json_resp(200, serde_json::json!({ "id": host_did })));
                }
                if url.contains("com.atproto.space.listSpaces") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "spaces": [
                                { "uri": format!("at:space/{chat_group}/org.atgrp.members/self") },
                                { "uri": format!("at:space/{plain_group}/org.atgrp.members/self") }
                            ]
                        }),
                    ));
                }
                if url.contains("org.atgrp.internal.getGroup")
                    && !url.contains("org.atgrp.internal.getGroupAuth")
                {
                    if url.contains("chatgroupaaaaaaaaaaaaaaa") {
                        return Ok(json_resp(
                            200,
                            serde_json::json!({
                                "group": {
                                    "did": chat_group,
                                    "handle": "core.groups.catbird.blue",
                                    "displayName": "Catbird Core",
                                    "description": "Core team",
                                    "memberCount": 14,
                                    "viewer": {
                                        "member": true,
                                        "roles": [{ "role": "admin" }],
                                        "actions": []
                                    }
                                },
                                "spaces": [
                                    {
                                        "uri": format!("at:space/{chat_group}/blue.catbird.chat.channels/default"),
                                        "spaceType": "blue.catbird.chat.channels"
                                    }
                                ]
                            }),
                        ));
                    }
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "group": {
                                "did": plain_group,
                                "handle": "tidder.groups.tidder.online",
                                "displayName": "Tidder Community",
                                "memberCount": 42,
                                "viewer": {
                                    "member": true,
                                    "roles": [{ "role": "admin" }],
                                    "actions": []
                                }
                            },
                            "spaces": []
                        }),
                    ));
                }
                if url.contains("org.atgrp.internal.listSpaceRecords") {
                    if url.contains("chatgroupaaaaaaaaaaaaaaa")
                        && url.contains("blue.catbird.chat.workspaceConfig")
                    {
                        return Ok(json_resp(
                            200,
                            serde_json::json!({
                                "records": [{
                                    "uri": format!("at://{chat_group}/blue.catbird.chat.workspaceConfig/self"),
                                    "cid": "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                                    "repo": chat_group,
                                    "createdAt": "2026-12-28T00:00:00.000Z",
                                    "value": {
                                        "$type": "blue.catbird.chat.workspaceConfig",
                                        "defaultSequencerDid": "did:web:chat.catbird.blue",
                                        "defaultChannelSpace": format!("at:space/{chat_group}/blue.catbird.chat.channels/default"),
                                        "createdAt": "2026-12-28T00:00:00.000Z"
                                    }
                                }]
                            }),
                        ));
                    }
                    if url.contains("chatgroupaaaaaaaaaaaaaaa")
                        && url.contains("blue.catbird.chat.category")
                    {
                        return Ok(json_resp(
                            200,
                            serde_json::json!({
                                "records": [{
                                    "uri": format!("at://{chat_group}/blue.catbird.chat.category/3lcat00000001"),
                                    "cid": "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                                    "repo": chat_group,
                                    "createdAt": "2026-12-28T00:00:00.000Z",
                                    "value": {
                                        "$type": "blue.catbird.chat.category",
                                        "name": "General",
                                        "order": 100,
                                        "collapsedByDefault": false,
                                        "createdAt": "2026-12-28T00:00:00.000Z"
                                    }
                                }]
                            }),
                        ));
                    }
                    if url.contains("chatgroupaaaaaaaaaaaaaaa")
                        && url.contains("blue.catbird.chat.channel")
                    {
                        return Ok(json_resp(
                            200,
                            serde_json::json!({
                                "records": [{
                                    "uri": format!("at://{chat_group}/blue.catbird.chat.channel/3lchn00000001"),
                                    "cid": "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                                    "repo": chat_group,
                                    "createdAt": "2026-12-28T00:00:00.000Z",
                                    "value": {
                                        "$type": "blue.catbird.chat.channel",
                                        "channelMode": "mls",
                                        "conversationId": "01900000-0000-7000-8000-000000000201",
                                        "sequencerDid": "did:web:chat.catbird.blue",
                                        "categoryRkey": "3lcat00000001",
                                        "name": "general",
                                        "topic": "Welcome",
                                        "order": 100,
                                        "historyVisibility": { "$type": "blue.catbird.chat.channel#historyShared" },
                                        "postPolicy": "allMembers",
                                        "archived": false,
                                        "createdAt": "2026-12-28T00:00:00.000Z"
                                    }
                                }]
                            }),
                        ));
                    }
                    return Ok(json_resp(200, serde_json::json!({ "records": [] })));
                }
                if url.contains("org.atgrp.internal.getGroupAuth") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "did": chat_group,
                            "accessJwt": "group.jwt.token",
                            "pds": host_origin,
                            "expiresAt": "2026-12-28T01:00:00.000Z",
                            "collections": []
                        }),
                    ));
                }
                if url.contains("com.atproto.space.putRecord") {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    cats_ref.lock().unwrap().push(body);
                    return Ok(json_resp(
                        200,
                        serde_json::json!({ "uri": "at://ok", "cid": "bafyput" }),
                    ));
                }
                if url.contains("org.atgrp.requestJoin") {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    joins_ref.lock().unwrap().push(body);
                    return Ok(json_resp(200, serde_json::json!({ "status": "admitted" })));
                }
                Ok(enrollment_resp(alice, req))
            }),
        });

        let mgr = DesktopMlsManager::new_offline_with_transport_for_testing(
            tmp.path().to_path_buf(),
            tx,
            "https://pds.example.test",
            "https://chat.catbird.blue",
            "did:web:chat.catbird.blue",
        );
        mgr.enable_and_enroll(alice, None).expect("enroll alice");

        let discovery = mgr.discover_workspaces(alice).expect("discover workspaces");
        assert_eq!(discovery.workspaces.len(), 1);
        assert_eq!(discovery.workspaces[0].display_name, "Catbird Core");
        assert_eq!(discovery.workspaces[0].channels.len(), 1);
        assert_eq!(discovery.workspaces[0].channels[0].name, "general");
        assert_eq!(discovery.groups_without_channels.len(), 1);
        assert_eq!(
            discovery.groups_without_channels[0].display_name,
            "Tidder Community"
        );
        assert!(discovery.groups_without_channels[0].viewer_is_admin);

        let cat = mgr
            .create_category(
                alice,
                chat_group,
                host_origin,
                host_did,
                "Engineering".to_string(),
                200,
                false,
            )
            .expect("create category");
        assert_eq!(cat.name, "Engineering");
        assert_eq!(created_categories.lock().unwrap().len(), 1);

        let joined = mgr
            .join_workspace(
                alice,
                &JoinWorkspaceInput {
                    target: "@core.groups.catbird.blue".to_string(),
                    invite_uri: None,
                    message: Some("Hello team!".to_string()),
                },
            )
            .expect("join workspace");
        assert_eq!(joined.group_did, chat_group);
        assert_eq!(joined.status, "admitted");
        assert!(joined.has_channels);
        assert_eq!(join_requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn desktop_mls_wave2_roster_pagination_snapshot_restart_push_mode_and_d1_progress() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let alice = "did:plc:alicewtwocoreaaaaaaaaaaa";
        let bob = "did:plc:bobwtwocoreaaaaaaaaaaaaa";
        let carol = "did:plc:carolwtwocoreaaaaaaaaaaa";
        let cid = "11111111-1111-4111-8111-111111111111";

        let roster_calls = Arc::new(AtomicUsize::new(0));
        let roster_calls_ref = Arc::clone(&roster_calls);
        let push_level_state = Arc::new(Mutex::new("mentions".to_string()));
        let push_level_ref = Arc::clone(&push_level_state);
        let set_push_calls = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let set_push_ref = Arc::clone(&set_push_calls);

        let all_participants = vec![
            catbird_mls::ChannelRosterParticipant {
                user_did: alice.to_string(),
                role: "admin".to_string(),
                status: "active".to_string(),
                leaf_count: 1,
                invitation_transition_id: None,
                invited_by_did: None,
                invited_by_device_id: None,
            },
            catbird_mls::ChannelRosterParticipant {
                user_did: bob.to_string(),
                role: "moderator".to_string(),
                status: "active".to_string(),
                leaf_count: 2,
                invitation_transition_id: None,
                invited_by_did: None,
                invited_by_device_id: None,
            },
            catbird_mls::ChannelRosterParticipant {
                user_did: carol.to_string(),
                role: "member".to_string(),
                status: "active".to_string(),
                leaf_count: 1,
                invitation_transition_id: None,
                invited_by_did: None,
                invited_by_device_id: None,
            },
        ];
        let canonical_hash =
            catbird_mls::client::channel_scaling::compute_canonical_roster_hash(&all_participants)
                .expect("compute roster hash");
        let hash_b64 = BASE64_STANDARD.encode(canonical_hash);

        struct ClosureTransport {
            handler: Box<
                dyn Fn(PlatformHttpRequest) -> Result<PlatformHttpResponse, MLSError> + Send + Sync,
            >,
        }
        impl PlatformTransport for ClosureTransport {
            fn execute_http(
                &self,
                request: PlatformHttpRequest,
            ) -> Result<PlatformHttpResponse, MLSError> {
                (self.handler)(request)
            }
            fn connect_realtime_stream(
                &self,
                _home_ds_endpoint: String,
                _cursor_seq: Option<i64>,
            ) -> Result<(), MLSError> {
                Ok(())
            }
            fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
                Ok(())
            }
        }

        let json_resp = |status: u16, body: serde_json::Value| PlatformHttpResponse {
            status,
            headers: vec![PlatformHttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body: serde_json::to_vec(&body).unwrap(),
        };

        let fallback = super::tests::FaultableLiveTransport::new(alice);
        let tx: Arc<dyn PlatformTransport> = Arc::new(ClosureTransport {
            handler: Box::new(move |req| {
                let url = req.url.as_str();
                if url.contains("com.atproto.server.getServiceAuth") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({ "token": "mock.service.jwt" }),
                    ));
                }
                if url.contains("blue.catbird.chat.getConversationRoster") {
                    let call_idx = roster_calls_ref.fetch_add(1, Ordering::SeqCst);
                    // Call 0: page 1 at rosterVersion=7 with cursor=p2
                    // Call 1: page 2 with rosterVersion=7 returns 409 SnapshotChanged!
                    // Call 2: restarted page 1 at rosterVersion=8 with cursor=p2
                    // Call 3: page 2 at rosterVersion=8 with final participant + dormant leaf
                    if call_idx == 1 && url.contains("rosterVersion=7") {
                        return Ok(json_resp(
                            409,
                            serde_json::json!({
                                "error": "SnapshotChanged",
                                "message": "roster snapshot advanced from 7 to 8"
                            }),
                        ));
                    }
                    let version = if call_idx == 0 { 7 } else { 8 };
                    if url.contains("cursor=p2") {
                        return Ok(json_resp(
                            200,
                            serde_json::json!({
                                "conversationId": cid,
                                "rosterVersion": version,
                                "rosterHash": { "$bytes": hash_b64 },
                                "memberCount": 64,
                                "leafCount": 4,
                                "participants": [
                                    { "userDid": carol, "role": "member", "status": "active", "leafCount": 1 }
                                ],
                                "leaves": [
                                    {
                                        "userDid": carol,
                                        "deviceId": "dev-carol-old",
                                        "leafOrigin": "member",
                                        "keyId": "kid-carol-1",
                                        "deviceStatus": "dormant"
                                    }
                                ]
                            }),
                        ));
                    }
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "conversationId": cid,
                            "rosterVersion": version,
                            "rosterHash": { "$bytes": hash_b64 },
                            "memberCount": 64,
                            "leafCount": 4,
                            "cursor": "p2",
                            "participants": [
                                { "userDid": alice, "role": "admin", "status": "active", "leafCount": 1 },
                                { "userDid": bob, "role": "moderator", "status": "active", "leafCount": 2 }
                            ],
                            "leaves": [
                                {
                                    "userDid": alice,
                                    "deviceId": "dev-alice-1",
                                    "leafOrigin": "member",
                                    "keyId": "kid-alice-1",
                                    "deviceStatus": "active"
                                },
                                {
                                    "userDid": bob,
                                    "deviceId": "dev-bob-active",
                                    "leafOrigin": "member",
                                    "keyId": "kid-bob-1",
                                    "deviceStatus": "active"
                                },
                                {
                                    "userDid": bob,
                                    "deviceId": "dev-bob-dormant",
                                    "leafOrigin": "member",
                                    "keyId": "kid-bob-2",
                                    "deviceStatus": "dormant"
                                }
                            ]
                        }),
                    ));
                }
                if url.contains("blue.catbird.chat.setConversationPushLevel") {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    let level = body["level"].as_str().unwrap_or("all").to_string();
                    let device_id = body["deviceId"].as_str().unwrap_or("dev-self").to_string();
                    *push_level_ref.lock().unwrap() = level.clone();
                    set_push_ref.lock().unwrap().push(body);
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "conversationId": cid,
                            "deviceId": device_id,
                            "level": level,
                            "updatedAt": "2026-12-28T23:00:00Z"
                        }),
                    ));
                }
                if url.contains("blue.catbird.chat.getConversationPushLevel") {
                    let level = push_level_ref.lock().unwrap().clone();
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "conversationId": cid,
                            "deviceId": "dev-self",
                            "level": level,
                            "isExplicit": true,
                            "updatedAt": "2026-12-28T23:00:00Z"
                        }),
                    ));
                }
                fallback.execute_http(req)
            }),
        });

        let mgr = DesktopMlsManager::new_with_live_transport_for_testing(
            tmp.path().to_path_buf(),
            tx,
            super::tests::LIVE_PDS_URL,
            super::tests::LIVE_DS_URL,
            super::tests::LIVE_DS_DID,
        );
        mgr.enable_and_enroll(alice, None).expect("enroll alice");

        // 1. Page 1 succeeds with cursor="p2" & rosterVersion=7; page 2 triggers 409 SnapshotChanged!
        let p1 = mgr
            .get_conversation_roster_page(alice, cid, None, Some(2), None)
            .expect("page 1");
        assert_eq!(p1.roster_version, 7);
        assert_eq!(p1.member_count, 64);
        assert_eq!(p1.next_cursor.as_deref(), Some("p2"));
        assert_eq!(p1.participants.len(), 2);
        assert!(p1.leaves.iter().any(|l| l.user_did == bob && l.is_dormant));

        let err = mgr
            .get_conversation_roster_page(
                alice,
                cid,
                p1.next_cursor.as_deref(),
                Some(2),
                Some(p1.roster_version),
            )
            .expect_err("page 2 on stale version must return 409 SnapshotChanged");
        assert!(is_snapshot_changed_error(&err), "unexpected err: {err}");

        // 2. Complete paginated roster auto-walks across cursor pages & verifies O8 rosterHash.
        let complete = mgr
            .fetch_complete_conversation_roster(alice, cid)
            .expect("complete roster");
        assert_eq!(complete.roster_version, 8);
        assert_eq!(complete.participants.len(), 3);
        assert_eq!(complete.leaves.iter().filter(|l| l.is_dormant).count(), 2);

        // 3. Channel with >50 members defaults to Mentions before any explicit override.
        let default_mode = mgr
            .get_channel_notification_mode(alice, cid)
            .expect("default notification mode");
        assert_eq!(default_mode, ChannelNotificationMode::Mentions);

        // 4. Setting and fetching push level hits setConversationPushLevel / getConversationPushLevel.
        let updated = mgr
            .set_channel_notification_mode(alice, cid, ChannelNotificationMode::Muted)
            .expect("set push level muted");
        assert_eq!(updated, ChannelNotificationMode::Muted);
        assert_eq!(set_push_calls.lock().unwrap().len(), 1);
        assert_eq!(set_push_calls.lock().unwrap()[0]["level"], "muted");

        let fetched = mgr
            .fetch_channel_notification_mode(alice, cid)
            .expect("fetch push level");
        assert_eq!(fetched, ChannelNotificationMode::Muted);

        // 5. D-1 verification progress & quarantine listing succeed cleanly offline/non-blocking.
        let progress = mgr
            .get_channel_verification_progress(alice, cid)
            .expect("verification progress");
        assert_eq!(progress.conversation_id, cid);
        assert_eq!(progress.failed_leaves, 0);
        assert!(
            mgr.list_channel_d1_quarantined_entries(alice, cid)
                .expect("quarantined entries")
                .is_empty()
        );
    }

    #[test]
    fn desktop_mls_wave3_partridge_v2_golden_vectors_and_tamper_rejection() {
        let vectors_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../labyrinth/vectors/partridge_v2_channel_eras.json");
        let vectors_json = std::fs::read_to_string(&vectors_path).unwrap_or_else(|e| {
            panic!(
                "failed to read golden vectors at {}: {e}",
                vectors_path.display()
            )
        });

        let report = DesktopMlsManager::verify_partridge_v2_golden_vectors(&vectors_json)
            .expect("Partridge v2 golden vectors must verify cleanly");
        assert_eq!(report.schema_version, 1);
        assert!(
            report.checks_passed >= 15,
            "expected >=15 golden checks, got {}",
            report.checks_passed
        );
        assert!(!report.era0_space_uri.is_empty());
        assert!(!report.mode_a_mek_id_hex.is_empty());
        assert!(!report.mode_b_mek_id_hex.is_empty());
        assert_eq!(report.selected_witnesses.len(), 2);

        // Negative tamper check: modifying a single hex digit in the golden ciphertext fails closed.
        let mut parsed: serde_json::Value =
            serde_json::from_str(&vectors_json).expect("parse golden vectors json");
        let hex_field = parsed["eraLink"]["ciphertextHex"]
            .as_str()
            .expect("eraLink.ciphertextHex present")
            .to_string();
        let mut tampered_bytes: Vec<u8> = hex_field.into_bytes();
        tampered_bytes[0] = if tampered_bytes[0] == b'0' {
            b'1'
        } else {
            b'0'
        };
        parsed["eraLink"]["ciphertextHex"] =
            serde_json::Value::String(String::from_utf8(tampered_bytes).unwrap());
        let tampered_json = serde_json::to_string(&parsed).unwrap();
        assert!(
            DesktopMlsManager::verify_partridge_v2_golden_vectors(&tampered_json).is_err(),
            "tampered Partridge v2 golden vector must fail closed"
        );
    }

    type TestDeviceKeyMap = HashMap<(String, String), Vec<u8>>;

    struct Wave34ReceiptSigner<'a> {
        receipt_key: &'a p256::ecdsa::SigningKey,
        receipt_kid: &'a str,
        ds_did: &'a str,
    }

    impl<'a> Wave34ReceiptSigner<'a> {
        fn sign_control_receipt(
            &self,
            device_keys: &TestDeviceKeyMap,
            cid: &str,
            seq: i64,
            signed_req: &serde_json::Value,
            coords: &serde_json::Value,
        ) -> serde_json::Value {
            use base64::engine::general_purpose::STANDARD;
            use catbird_mls::chat_v2::transcript::SignedMutationKind;
            use catbird_mls::client::chat_wire;
            use labyrinth::protocol::receipt::{SequencerReceiptPayload, sign_sequencer_receipt};

            let now_ms = chrono::Utc::now().timestamp_millis();
            let received_at = chrono::DateTime::from_timestamp_millis(now_ms)
                .unwrap()
                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                .to_string();
            let body = &signed_req["body"];
            let actor_did = body["actorDid"].as_str().unwrap();
            let actor_dev = body["actorDeviceId"].as_str().unwrap();
            let kind = SignedMutationKind::from_type_id(body["$type"].as_str().unwrap()).unwrap();
            let pk = device_keys
                .get(&(actor_did.to_owned(), actor_dev.to_owned()))
                .expect("enrolled actor key");
            let (_, request_digest) =
                chat_wire::verify_signed_mutation_body_and_digest(signed_req, kind, pk)
                    .expect("valid control mutation");
            let entry_id = body["transitionId"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().hyphenated().to_string());
            let group_id = chat_wire::json_bytes(&coords["groupId"]).unwrap();
            let epoch = coords["epoch"].as_u64().unwrap_or(0);
            let generation = coords["generation"].as_u64().unwrap_or(0);
            let payload = SequencerReceiptPayload {
                sequencer_did: self.ds_did.to_owned(),
                conversation_id: cid.to_owned(),
                group_id,
                epoch,
                sender_device_did_url: format!("{actor_did}#{actor_dev}"),
                entry_id: entry_id.clone(),
                archive_commitment: request_digest,
                seq: seq as u64,
                issued_at_ms: now_ms,
            };
            let signed =
                sign_sequencer_receipt(self.receipt_key, self.receipt_kid, &payload).unwrap();
            serde_json::json!({
                "entryId": entry_id,
                "receivedAt": received_at,
                "receipt": {
                    "$type": "blue.catbird.chat.defs#sequencerReceipt",
                    "sequencerDid": signed.payload.sequencer_did,
                    "kid": signed.key_id,
                    "conversationId": signed.payload.conversation_id,
                    "groupId": coords["groupId"],
                    "generation": generation,
                    "epoch": signed.payload.epoch,
                    "seq": signed.payload.seq,
                    "entryId": signed.payload.entry_id,
                    "messageId": entry_id,
                    "archiveCommitment": { "$bytes": STANDARD.encode(signed.payload.archive_commitment) },
                    "issuedAtMs": signed.payload.issued_at_ms,
                    "senderDid": actor_did,
                    "senderDeviceId": actor_dev,
                    "signature": { "$bytes": STANDARD.encode(signed.signature) },
                }
            })
        }
    }

    fn wave34_ds_did_doc(
        receipt_key: &p256::ecdsa::SigningKey,
        receipt_kid: &str,
        ds_did: &str,
        ds_url: &str,
    ) -> serde_json::Value {
        let compressed = receipt_key
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .to_vec();
        let mut prefixed = Vec::with_capacity(2 + compressed.len());
        prefixed.extend_from_slice(&[0x80, 0x24]);
        prefixed.extend_from_slice(&compressed);
        let pub_mb = multibase::encode(multibase::Base::Base58Btc, &prefixed);
        serde_json::json!({
            "id": ds_did,
            "verificationMethod": [{
                "id": receipt_kid,
                "type": "Multikey",
                "controller": ds_did,
                "publicKeyMultibase": pub_mb,
            }],
            "service": [{
                "id": "#atproto_mls",
                "type": "AtprotoMlsDeliveryService",
                "serviceEndpoint": ds_url,
            }]
        })
    }

    #[test]
    fn desktop_mls_wave3_history_visibility_indexer_config_scrollback_fallback_and_keyring() {
        use catbird_mls::ChannelScrollbackSource;
        use std::sync::atomic::AtomicBool;
        let tmp = tempfile::tempdir().expect("tempdir");
        let alice = "did:plc:alicewthreeaaaaaaaaaaaaa";
        let cid = "22222222-2222-4222-8222-222222222222";
        let ds_did = super::tests::LIVE_DS_DID;
        let ds_url = super::tests::LIVE_DS_URL;
        let receipt_key =
            p256::ecdsa::SigningKey::from_bytes(&[0x43u8; 32].into()).expect("test p256 key");
        let receipt_kid = format!("{ds_did}#mls-receipt-1");
        let device_keys: Arc<Mutex<TestDeviceKeyMap>> = Arc::new(Mutex::new(HashMap::new()));
        let device_keys_ref = Arc::clone(&device_keys);

        let indexer_503 = Arc::new(AtomicBool::new(false));
        let indexer_503_ref = Arc::clone(&indexer_503);
        let indexer_calls = Arc::new(AtomicUsize::new(0));
        let indexer_calls_ref = Arc::clone(&indexer_calls);

        struct ClosureTransport {
            handler: Box<
                dyn Fn(PlatformHttpRequest) -> Result<PlatformHttpResponse, MLSError> + Send + Sync,
            >,
        }
        impl PlatformTransport for ClosureTransport {
            fn execute_http(
                &self,
                request: PlatformHttpRequest,
            ) -> Result<PlatformHttpResponse, MLSError> {
                (self.handler)(request)
            }
            fn connect_realtime_stream(
                &self,
                _home_ds_endpoint: String,
                _cursor_seq: Option<i64>,
            ) -> Result<(), MLSError> {
                Ok(())
            }
            fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
                Ok(())
            }
        }
        let json_resp = |status: u16, body: serde_json::Value| PlatformHttpResponse {
            status,
            headers: vec![PlatformHttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body: serde_json::to_vec(&body).unwrap(),
        };

        let fallback = super::tests::FaultableLiveTransport::new(alice);
        let tx: Arc<dyn PlatformTransport> = Arc::new(ClosureTransport {
            handler: Box::new(move |req| {
                let url = req.url.as_str();
                if url.contains("/.well-known/did.json") {
                    return Ok(json_resp(
                        200,
                        wave34_ds_did_doc(&receipt_key, &receipt_kid, ds_did, ds_url),
                    ));
                }
                if url.contains("blue.catbird.chat.enrollDevice") {
                    if let Some(raw_body) = req.body.as_deref()
                        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw_body)
                    {
                        let b = &val["signedRequest"]["body"];
                        let dev = b["deviceId"].as_str().unwrap_or_default().to_owned();
                        if let Ok(pk_raw) =
                            catbird_mls::client::chat_wire::json_bytes(&b["signaturePublicKey"])
                        {
                            device_keys_ref
                                .lock()
                                .unwrap()
                                .insert((alice.to_owned(), dev), pk_raw);
                        }
                    }
                    return fallback.execute_http(req);
                }
                if url.contains("blue.catbird.chat.createConversation") {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    let signed_req = &body["signedRequest"];
                    let convo_id = signed_req["body"]["conversationId"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    let next_coords = &signed_req["body"]["next"];
                    let keys = device_keys_ref.lock().unwrap();
                    let rc = Wave34ReceiptSigner {
                        receipt_key: &receipt_key,
                        receipt_kid: &receipt_kid,
                        ds_did,
                    }
                    .sign_control_receipt(
                        &keys,
                        &convo_id,
                        1,
                        signed_req,
                        next_coords,
                    );
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "outcome": "created",
                            "conversationId": convo_id,
                            "coordinates": next_coords,
                            "entry": {
                                "$type": "blue.catbird.chat.defs#creationEntry",
                                "entryId": rc["entryId"],
                                "conversationId": convo_id,
                                "seq": 1,
                                "signedRequest": signed_req,
                                "sequencerReceipt": rc["receipt"],
                                "receivedAt": rc["receivedAt"],
                            }
                        }),
                    ));
                }
                if url.contains("blue.catbird.chat.getChannelArchiveToken") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "token": "mock.archive.jwt",
                            "sequencerDid": ds_did,
                            "kid": "k1",
                            "audience": "did:web:archive.catbird.blue",
                            "expiresAt": "2099-01-01T00:05:00Z"
                        }),
                    ));
                }
                if url.contains("blue.catbird.partridge.getChannelArchivePage") {
                    indexer_calls_ref.fetch_add(1, Ordering::SeqCst);
                    if indexer_503_ref.load(Ordering::SeqCst) {
                        return Ok(json_resp(
                            503,
                            serde_json::json!({
                                "error": "ServiceUnavailable",
                                "message": "archive indexer offline"
                            }),
                        ));
                    }
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "conversationId": cid,
                            "generation": 0,
                            "entries": [],
                            "hasMore": false
                        }),
                    ));
                }
                fallback.execute_http(req)
            }),
        });

        let mgr = DesktopMlsManager::new_with_live_transport_for_testing(
            tmp.path().to_path_buf(),
            tx,
            super::tests::LIVE_PDS_URL,
            super::tests::LIVE_DS_URL,
            super::tests::LIVE_DS_DID,
        );
        mgr.enable_and_enroll(alice, None).expect("enroll alice");
        mgr.open_or_get_client(alice)
            .expect("client")
            .create_group(cid, ds_did, vec![], Some("general".to_string()), None)
            .expect("seed channel conversation");

        // 1. The manager reports each history setting the core library holds.
        let client = mgr.open_or_get_client(alice).expect("client");
        for visibility in [
            ChannelHistoryVisibilityDto::RollingDays { rolling_days: 30 },
            ChannelHistoryVisibilityDto::FromJoin,
            ChannelHistoryVisibilityDto::Shared,
        ] {
            client
                .set_channel_history_visibility(cid, visibility)
                .expect("set history visibility");
            assert_eq!(
                mgr.get_channel_history_visibility(alice, cid).expect("get"),
                visibility
            );
        }

        // 2. Archive Indexer config persists and serves 1-request scrollback page
        mgr.set_channel_archive_indexer_config(
            alice,
            cid,
            Some("did:web:archive.catbird.blue".to_string()),
            Some("https://archive.catbird.blue".to_string()),
        )
        .expect("set indexer config");
        let cfg = mgr
            .get_channel_archive_indexer_config(alice, cid)
            .expect("get indexer config");
        assert_eq!(
            cfg.archive_indexer_did.as_deref(),
            Some("did:web:archive.catbird.blue")
        );
        assert_eq!(
            cfg.archive_indexer_endpoint.as_deref(),
            Some("https://archive.catbird.blue")
        );

        let page_ok = mgr
            .fetch_channel_scrollback_page(alice, cid, None, None, None, Some(25))
            .expect("1-request ArchiveIndexer scrollback");
        assert_eq!(page_ok.source, ChannelScrollbackSource::ArchiveIndexer);
        assert_eq!(indexer_calls.load(Ordering::SeqCst), 1);

        // 3. When Archive Indexer returns 503, transparently falls back to PerEraOwnerShards!
        indexer_503.store(true, Ordering::SeqCst);
        let page_fallback = mgr
            .fetch_channel_scrollback_page(alice, cid, None, None, None, Some(25))
            .expect("transparent shard fallback on 503");
        assert_eq!(
            page_fallback.source,
            ChannelScrollbackSource::PerEraOwnerShards
        );
        assert!(page_fallback.fallback_reason.is_some());

        // 4. Partridge v2 flush writes ZERO blue.catbird.partridge.mek records; keyring hooks succeed.
        let flush = mgr
            .flush_channel_archive_v2(alice, cid)
            .expect("flush archive v2");
        assert_eq!(flush.mek_records_written, 0);
        let _flushed_kr = mgr
            .flush_channel_keyring_to_mailbox(alice, cid, true)
            .expect("flush keyring");
        let _restored_kr = mgr
            .restore_channel_keyring_from_mailbox(alice, cid)
            .expect("restore keyring");
    }

    #[test]
    fn desktop_mls_wave4_od1c_enforcement_binding_errors_and_outage() {
        use base64::engine::general_purpose::STANDARD;
        use catbird_mls::chat_v2::transcript::SignedMutationKind;
        use catbird_mls::client::RedeemInviteLinkOutcomeDto;
        use catbird_mls::client::chat_wire;
        use catbird_mls::{ChannelHistoryPolicy, is_legacy_pds_spaces_unsupported};
        use std::sync::atomic::AtomicBool;
        let tmp = tempfile::tempdir().expect("tempdir");
        let alice = "did:plc:alicewfouraaaaaaaaaaaaaa";
        let group_did = "did:plc:grpwfouraaaaaaaaaaaaaaaa";
        let cid = "33333333-3333-4333-8333-333333333333";
        let space_uri = format!("at:space/{group_did}/blue.catbird.chat.channels/default");
        let ds_did = super::tests::LIVE_DS_DID;
        let ds_url = super::tests::LIVE_DS_URL;
        let receipt_key =
            p256::ecdsa::SigningKey::from_bytes(&[0x44u8; 32].into()).expect("test p256 key");
        let receipt_kid = format!("{ds_did}#mls-receipt-1");
        let device_keys: Arc<Mutex<TestDeviceKeyMap>> = Arc::new(Mutex::new(HashMap::new()));
        let device_keys_ref = Arc::clone(&device_keys);
        let next_seq = Arc::new(AtomicUsize::new(0));
        let next_seq_ref = Arc::clone(&next_seq);

        let public_read_mode = Arc::new(AtomicBool::new(false));
        let public_read_ref = Arc::clone(&public_read_mode);
        let legacy_pds_404 = Arc::new(AtomicBool::new(false));
        let legacy_pds_ref = Arc::clone(&legacy_pds_404);
        let last_transition_kind = Arc::new(Mutex::new(String::new()));
        let last_transition_ref = Arc::clone(&last_transition_kind);
        let last_join_body = Arc::new(Mutex::new(serde_json::Value::Null));
        let last_join_ref = Arc::clone(&last_join_body);

        struct ClosureTransport {
            handler: Box<
                dyn Fn(PlatformHttpRequest) -> Result<PlatformHttpResponse, MLSError> + Send + Sync,
            >,
        }
        impl PlatformTransport for ClosureTransport {
            fn execute_http(
                &self,
                request: PlatformHttpRequest,
            ) -> Result<PlatformHttpResponse, MLSError> {
                (self.handler)(request)
            }
            fn connect_realtime_stream(
                &self,
                _home_ds_endpoint: String,
                _cursor_seq: Option<i64>,
            ) -> Result<(), MLSError> {
                Ok(())
            }
            fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
                Ok(())
            }
        }
        let json_resp = |status: u16, body: serde_json::Value| PlatformHttpResponse {
            status,
            headers: vec![PlatformHttpHeader {
                name: "content-type".to_string(),
                value: "application/json".to_string(),
            }],
            body: serde_json::to_vec(&body).unwrap(),
        };

        let fallback = super::tests::FaultableLiveTransport::new(alice);
        let tx: Arc<dyn PlatformTransport> = Arc::new(ClosureTransport {
            handler: Box::new(move |req| {
                let url = req.url.as_str();
                if url.contains("/.well-known/did.json") {
                    return Ok(json_resp(
                        200,
                        wave34_ds_did_doc(&receipt_key, &receipt_kid, ds_did, ds_url),
                    ));
                }
                if url.contains("blue.catbird.chat.enrollDevice") {
                    if let Some(raw_body) = req.body.as_deref()
                        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw_body)
                    {
                        let b = &val["signedRequest"]["body"];
                        let dev = b["deviceId"].as_str().unwrap_or_default().to_owned();
                        if let Ok(pk_raw) = chat_wire::json_bytes(&b["signaturePublicKey"]) {
                            device_keys_ref
                                .lock()
                                .unwrap()
                                .insert((alice.to_owned(), dev), pk_raw);
                        }
                    }
                    return fallback.execute_http(req);
                }
                if url.contains("blue.catbird.chat.createConversation") {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    let signed_req = &body["signedRequest"];
                    let convo_id = signed_req["body"]["conversationId"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    let seq = (next_seq_ref.fetch_add(1, Ordering::SeqCst) + 1) as i64;
                    let next_coords = &signed_req["body"]["next"];
                    let keys = device_keys_ref.lock().unwrap();
                    let rc = Wave34ReceiptSigner {
                        receipt_key: &receipt_key,
                        receipt_kid: &receipt_kid,
                        ds_did,
                    }
                    .sign_control_receipt(
                        &keys,
                        &convo_id,
                        seq,
                        signed_req,
                        next_coords,
                    );
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "outcome": "created",
                            "conversationId": convo_id,
                            "coordinates": next_coords,
                            "entry": {
                                "$type": "blue.catbird.chat.defs#creationEntry",
                                "entryId": rc["entryId"],
                                "conversationId": convo_id,
                                "seq": seq,
                                "signedRequest": signed_req,
                                "sequencerReceipt": rc["receipt"],
                                "receivedAt": rc["receivedAt"],
                            }
                        }),
                    ));
                }
                if url.contains("com.atproto.server.getServiceAuth") {
                    return Ok(json_resp(
                        200,
                        serde_json::json!({ "token": "mock.service.jwt" }),
                    ));
                }
                if url.contains("com.atproto.space.getDelegationToken") {
                    if legacy_pds_ref.load(Ordering::SeqCst) {
                        return Ok(json_resp(
                            404,
                            serde_json::json!({
                                "error": "MethodNotFound",
                                "message": "com.atproto.space.getDelegationToken not found"
                            }),
                        ));
                    }
                    // Build a structurally valid 3-part `atproto-space-delegation+jwt`.
                    let hdr = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(r##"{"alg":"ES256","typ":"atproto-space-delegation+jwt","kid":"#atproto"}"##);
                    let claims = serde_json::json!({
                        "iss": alice,
                        "sub": format!("at:space/{group_did}/blue.catbird.chat.channels/default"),
                        "aud": format!("{group_did}#atproto_pds"),
                        "exp": 4_102_444_800i64,
                        "jti": "jti-test-1"
                    });
                    let pay = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(serde_json::to_vec(&claims).unwrap());
                    return Ok(json_resp(
                        200,
                        serde_json::json!({ "token": format!("{hdr}.{pay}.sig") }),
                    ));
                }
                if url.contains("blue.catbird.chat.submitTransition") {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    let signed_req = &body["signedRequest"];
                    let kind = signed_req["body"]["$type"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    *last_transition_ref.lock().unwrap() = kind;
                    if public_read_ref.load(Ordering::SeqCst) {
                        return Ok(json_resp(
                            400,
                            serde_json::json!({
                                "error": "PublicReadSpaceForbidden",
                                "message": "channel Space must not allow publicRead"
                            }),
                        ));
                    }
                    let convo_id = signed_req["body"]["prior"]["conversationId"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    let next_coords = &signed_req["body"]["next"];
                    let seq = (next_seq_ref.fetch_add(1, Ordering::SeqCst) + 1) as i64;
                    let keys = device_keys_ref.lock().unwrap();
                    let rc = Wave34ReceiptSigner {
                        receipt_key: &receipt_key,
                        receipt_kid: &receipt_kid,
                        ds_did,
                    }
                    .sign_control_receipt(
                        &keys,
                        &convo_id,
                        seq,
                        signed_req,
                        next_coords,
                    );
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "coordinates": next_coords,
                            "entry": {
                                "$type": "blue.catbird.chat.defs#setWorkspaceBindingEntry",
                                "entryId": rc["entryId"],
                                "conversationId": convo_id,
                                "seq": seq,
                                "signedRequest": signed_req,
                                "sequencerReceipt": rc["receipt"],
                                "receivedAt": rc["receivedAt"],
                            }
                        }),
                    ));
                }
                if url.contains("blue.catbird.chat.requestChannelJoin")
                    || url.contains("blue.catbird.chat.redeemInviteLink")
                {
                    let body: serde_json::Value =
                        serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
                    *last_join_ref.lock().unwrap() = body.clone();
                    let signed_req = &body["signedRequest"];
                    let req_did = signed_req["body"]["actorDid"].as_str().unwrap();
                    let req_dev = signed_req["body"]["actorDeviceId"].as_str().unwrap();
                    let keys = device_keys_ref.lock().unwrap();
                    let pk = keys
                        .get(&(req_did.to_owned(), req_dev.to_owned()))
                        .expect("requester key");
                    let (_, digest) = chat_wire::verify_signed_mutation_body_and_digest(
                        signed_req,
                        SignedMutationKind::InviteLinkRedemption,
                        pk,
                    )
                    .expect("valid redemption signature");
                    let now_rfc = "2026-12-28T00:00:00.000Z";
                    let exp_rfc = "2027-01-04T00:00:00.000Z";
                    return Ok(json_resp(
                        200,
                        serde_json::json!({
                            "outcome": "joinRequested",
                            "conversationId": cid,
                            "joinRequest": {
                                "joinRequestId": "66666666-6666-4666-8666-666666666666",
                                "conversationId": cid,
                                "requesterDid": req_did,
                                "requesterDeviceId": req_dev,
                                "recoveryRequestId": signed_req["body"]["recoveryRequestId"],
                                "keyPackageRef": { "$bytes": signed_req["body"]["keyPackageRef"] },
                                "redemptionDigest": { "$bytes": STANDARD.encode(digest) },
                                "signedRedemption": signed_req,
                                "status": "pending",
                                "requestedAt": now_rfc,
                                "expiresAt": exp_rfc,
                            }
                        }),
                    ));
                }
                fallback.execute_http(req)
            }),
        });

        let mgr = DesktopMlsManager::new_with_live_transport_for_testing(
            tmp.path().to_path_buf(),
            tx,
            super::tests::LIVE_PDS_URL,
            super::tests::LIVE_DS_URL,
            super::tests::LIVE_DS_DID,
        );
        mgr.enable_and_enroll(alice, None).expect("enroll alice");
        mgr.open_or_get_client(alice)
            .expect("client")
            .create_group(cid, ds_did, vec![], Some("general".to_string()), None)
            .expect("seed channel conversation");

        // 1. Global + per-channel OD-1C toggles persist cleanly.
        assert!(!mgr.is_od1c_enforcement_enabled(alice).unwrap());
        mgr.set_od1c_enforcement_enabled(alice, true).unwrap();
        assert!(mgr.is_od1c_enforcement_enabled(alice).unwrap());
        mgr.set_channel_od1c_enabled(alice, cid, true).unwrap();
        assert!(mgr.is_channel_od1c_enabled(alice, cid).unwrap());

        // 2. Legacy PDS detection distinguishes 404/MethodNotFound from 400 InvalidRequest.
        assert!(is_legacy_pds_spaces_unsupported(404, b"{}"));
        assert!(is_legacy_pds_spaces_unsupported(
            400,
            br#"{"error":"MethodNotFound"}"#
        ));
        assert!(!is_legacy_pds_spaces_unsupported(
            400,
            br#"{"error":"InvalidRequest"}"#
        ));
        assert!(!is_legacy_pds_spaces_unsupported(429, b"{}"));

        // 3. Legacy PDS 404 surfaces clear SpacesUnsupportedByPds message!
        legacy_pds_404.store(true, Ordering::SeqCst);
        let legacy_err = mgr
            .mint_channel_delegation_token(alice, &space_uri, group_did)
            .expect_err("legacy PDS 404 must fail with SpacesUnsupportedByPds");
        assert!(
            is_spaces_unsupported_error(&legacy_err),
            "expected SpacesUnsupportedByPds error, got: {legacy_err}"
        );
        assert!(format_channel_error_for_display(&legacy_err).contains("Spaces delegation"));
        legacy_pds_404.store(false, Ordering::SeqCst);

        // 4. setWorkspaceBinding fails closed on PublicReadSpaceForbidden, succeeds otherwise.
        let binding = WorkspaceBinding {
            group_did: group_did.to_string(),
            channel_space_uri: space_uri.clone(),
            channel_rkey: "general".to_string(),
            channel_mode: "mls".to_string(),
            history_policy: ChannelHistoryPolicy::Shared,
            post_policy: ChannelPostPolicy::AllMembers,
            predecessor_conversation_id: None,
            history_rolling_days: None,
        };
        public_read_mode.store(true, Ordering::SeqCst);
        let forbidden = mgr
            .set_workspace_binding(alice, cid, binding.clone())
            .expect_err("publicRead Space must be rejected");
        assert!(
            forbidden.contains("PublicReadSpaceForbidden"),
            "expected PublicReadSpaceForbidden, got: {forbidden}"
        );
        public_read_mode.store(false, Ordering::SeqCst);

        let bound = mgr
            .set_workspace_binding(alice, cid, binding)
            .expect("setWorkspaceBinding succeeds");
        assert_eq!(bound.conversation_id, cid);
        assert_eq!(bound.seq, 2);
        assert_eq!(bound.state_version, 1);
        assert_eq!(
            last_transition_kind.lock().unwrap().as_str(),
            "blue.catbird.chat.defs#setWorkspaceBindingBody"
        );

        // 5. Linkless OD-1C approvalRequired knock sends NO inviteSecret and returns JoinRequested!
        let join_res = mgr
            .join_channel_with_delegation(
                alice,
                JoinChannelOd1cInput {
                    group_did: group_did.to_string(),
                    host_origin: "https://groups.catbird.blue".to_string(),
                    host_did: "did:web:groups.catbird.blue".to_string(),
                    channel_space_uri: space_uri.clone(),
                    channel_rkey: "general".to_string(),
                    conversation_id: cid.to_string(),
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    approval_required: true,
                },
            )
            .expect("OD-1C approvalRequired knock");
        assert_eq!(join_res.outcome, RedeemInviteLinkOutcomeDto::JoinRequested);
        let join_body = last_join_body.lock().unwrap().clone();
        assert!(
            join_body.get("inviteSecret").is_none(),
            "OD-1C join must NOT send static inviteSecret: {join_body}"
        );
        assert!(
            join_body.get("delegationToken").is_some(),
            "OD-1C join must send delegationToken: {join_body}"
        );
        assert_eq!(
            join_body.get("approvalRequired").and_then(|v| v.as_bool()),
            Some(true)
        );

        // 6. Default Policy B outage state is inactive before any stale-allow signal.
        let outage = mgr
            .get_channel_auth_outage_state(alice, cid)
            .expect("outage state");
        assert!(!outage.active);
        assert!(
            mgr.list_active_channel_auth_outages(alice)
                .unwrap()
                .is_empty()
        );
    }
}
