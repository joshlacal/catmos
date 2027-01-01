//! Unified Tauri desktop MLS + Labyrinth 1.1 manager (`Spec §6.3`, `D4`, `I8`, `I15`, `I16`, `ctl #2`).
//!
//! Wraps `catbird_mls::CatbirdMlsClient` directly on desktop with:
//! - OS Keyring key custody (`TauriKeyStore`, falling back cleanly in headless unit tests)
//! - `reqwest` HTTP transport (`TauriTransport`) preserving `Atproto-Space-Mac` and `Atproto-Space-Credential`
//! - Tauri event invalidation (`TauriChangeObserver` emitting `mls://platform-change`)
//! - Strict `ctl #2` default-off gate (`<data_dir>/mls-opt-in/<sha256(normalized_did)>.enabled`):
//!   fresh sign-ins never open SQLite databases, upload KeyPackages, or probe PDS/DS endpoints
//!   until explicit user opt-in.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use catbird_mls::blob_crypto::decrypt_blob;
use catbird_mls::client::{
    account_did_hash_hex, invite_link, normalize_account_did, parse_invite_link_url,
    CatbirdMlsClient, CatbirdMlsClientConfig, CreateInviteLinkInput, DeviceRevocationReport,
    InviteLinkInfo, InviteLinkModeDto, InviteLinkPreviewInfo, JoinRequestInfo,
    LabyrinthBackupStatus, LabyrinthRevocationOutcome, LeaveConversationOutcome,
    MailboxReadStateRecord, OtcInitiatedPairing, OtcInitiatedSession, OtcPairingCompletion,
    OtcPairingOffer, OtcPairingPollOutcome, OwnJoinRequestInfo, ParsedInviteLinkDto,
    PasskeyBundleView, PeerRepinProposalInfo, PendingOtcSessionInfo, PlatformChangeEvent,
    PlatformChangeObserver, PlatformHttpHeader, PlatformHttpRequest, PlatformHttpResponse,
    PlatformKeyStore, PlatformTransport, RedeemInviteLinkResult, RegisteredDeviceInfo,
    ResolveJoinRequestResult, UploadedConversationAttachment, WitnessCrossCheckReport,
    REQUIRED_LABYRINTH_OAUTH_SCOPES,
};
use catbird_mls::payload_types::{MLSAudioEmbed, MLSEmbedData, MLSImageEmbed, MLSMessagePayload};
use catbird_mls::MLSError;
use petrel::identity::{DidDocument, ServiceKind};
use petrel_core::{AtUri, Did, SpaceRef};
use petrel_spaces::{did_document_url, sign_credential_request_minimal, SigningKeyPair};
use tauri::{AppHandle, Emitter};

const KEYRING_SERVICE: &str = "blue.catbird.catmos.clean-slate";

enum KeyStoreBackend {
    OsKeyring,
    #[cfg(test)]
    InMemory(Mutex<HashMap<String, Vec<u8>>>),
    #[cfg(test)]
    SimulatedUnavailable(&'static str),
}

pub struct TauriKeyStore {
    backend: KeyStoreBackend,
    dpop_tokens: Mutex<HashMap<String, (String, i64)>>,
}

impl TauriKeyStore {
    pub fn new_os_keyring() -> Self {
        Self {
            backend: KeyStoreBackend::OsKeyring,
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

    fn read_secret(&self, label: &str) -> Result<Option<Vec<u8>>, MLSError> {
        match &self.backend {
            KeyStoreBackend::OsKeyring => {
                let entry = crate::native_keyring::entry(KEYRING_SERVICE, label).map_err(|e| {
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
            KeyStoreBackend::InMemory(map) => {
                let guard = map
                    .lock()
                    .map_err(|_| MLSError::Internal("keystore mutex poisoned".to_string()))?;
                Ok(guard.get(label).cloned())
            }
            #[cfg(test)]
            KeyStoreBackend::SimulatedUnavailable(reason) => Err(MLSError::Internal(format!(
                "OS keyring read failed for `{label}` (refusing ephemeral fallback): {reason}"
            ))),
        }
    }

    fn write_secret(&self, label: &str, bytes: &[u8]) -> Result<(), MLSError> {
        match &self.backend {
            KeyStoreBackend::OsKeyring => {
                let entry = crate::native_keyring::entry(KEYRING_SERVICE, label).map_err(|e| {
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
            KeyStoreBackend::InMemory(map) => {
                let mut guard = map
                    .lock()
                    .map_err(|_| MLSError::Internal("keystore mutex poisoned".to_string()))?;
                guard.insert(label.to_string(), bytes.to_vec());
                Ok(())
            }
            #[cfg(test)]
            KeyStoreBackend::SimulatedUnavailable(reason) => Err(MLSError::Internal(format!(
                "OS keyring write failed for `{label}` (refusing ephemeral fallback): {reason}"
            ))),
        }
    }

    fn delete_secret(&self, label: &str) -> Result<(), MLSError> {
        match &self.backend {
            KeyStoreBackend::OsKeyring => {
                let entry = crate::native_keyring::entry(KEYRING_SERVICE, label).map_err(|e| {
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
            KeyStoreBackend::SimulatedUnavailable(reason) => Err(MLSError::Internal(format!(
                "OS keyring delete failed for `{label}`: {reason}"
            ))),
        }
    }
}

impl PlatformKeyStore for TauriKeyStore {
    fn load_or_create_db_key(&self, account_did_hash: String) -> Result<Vec<u8>, MLSError> {
        let label = format!("db-key:{account_did_hash}");
        if let Some(existing) = self.read_secret(&label)? {
            if existing.len() == 32 {
                return Ok(existing);
            }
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
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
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

/// Persistent multi-threaded Tokio runtime dedicated to `TauriTransport`'s
/// `reqwest::Client` pools.
///
/// Driving a shared `reqwest::Client` on ephemeral per-request runtimes kills
/// Hyper's background HTTP/2 / keep-alive connection drivers as soon as the
/// first request finishes, causing subsequent pooled requests to the same host
/// to fail immediately with `error sending request for url (...)`. Keeping one
/// process-global runtime avoids both dead pooled connections and Tokio's
/// drop-in-async-context panic.
fn tauri_http_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("catmos-http")
            .enable_all()
            .build()
            .expect("build persistent TauriTransport HTTP runtime")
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

pub struct TauriTransport {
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
}

impl TauriTransport {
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

        if let Ok(guard) = self.warm_send_auth.lock() {
            if let Some(existing) = guard.as_ref() {
                if existing.account_did == account_did
                    && existing.audience == audience
                    && existing.auth_ptr == auth_ptr
                    && existing.minted_at.elapsed() < std::time::Duration::from_secs(30)
                {
                    return Ok(true);
                }
            }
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
        if !supports {
            // A server without Spaces still serves public records; this account has none.
            if request.url.contains("/xrpc/com.atproto.repo.getRecord?") {
                return Ok(PlatformHttpResponse {
                    status: 400,
                    headers: Vec::new(),
                    body: b"{\"error\":\"RecordNotFound\"}".to_vec(),
                });
            }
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
                body: b"{\"uri\":\"at://did:plc:mock/blue.catbird.partridge.mailbox/self\"}"
                    .to_vec(),
            }),
            "com.atproto.space.createSpace" => Ok(PlatformHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"uri\":\"at://did:plc:mock/blue.catbird.partridge.mailbox/self\"}"
                    .to_vec(),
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
                } else if nsid == "com.atproto.space.deleteRecord" {
                    if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(
                        request.body.as_deref().unwrap_or(b"{}"),
                    ) {
                        let space = parsed["space"].as_str().unwrap_or_default().to_string();
                        let col = parsed["collection"].as_str().unwrap_or_default().to_string();
                        let rkey = parsed["rkey"].as_str().unwrap_or_default().to_string();
                        if let Ok(mut store) = self.offline_space_records.lock() {
                            store.remove(&(space, col, rkey));
                        }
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

impl PlatformTransport for TauriTransport {
    fn execute_http(&self, request: PlatformHttpRequest) -> Result<PlatformHttpResponse, MLSError> {
        #[cfg(test)]
        if let Ok(guard) = self.offline_pds_spaces_override.read() {
            if let Some(supports) = *guard {
                return self.handle_offline_xrpc(supports, &request);
            }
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
        tauri_http_runtime().spawn(async move {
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

                    if matches!(response.status, 404 | 501) {
                        if let Some(fallback_url) = home_ds_did_fallback_url {
                            if let Ok(fb_resp) = direct_client.get(&fallback_url).send().await {
                                if fb_resp.status().is_success() {
                                    if let Ok(fallback) = platform_response(fb_resp).await {
                                        let id_matches =
                                            serde_json::from_slice::<serde_json::Value>(
                                                &fallback.body,
                                            )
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
                                }
                            }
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
        if let Some((did, pds)) = resolved_pds_update {
            if let Ok(mut cache) = self.resolved_pds_cache.write() {
                cache.insert(did, pds);
            }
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
        Ok(())
    }
}

pub struct TauriChangeObserver {
    app_handle: RwLock<Option<AppHandle>>,
    cache_epoch: Arc<AtomicU64>,
}

impl Default for TauriChangeObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl TauriChangeObserver {
    pub fn new() -> Self {
        Self::with_cache_epoch(Arc::new(AtomicU64::new(0)))
    }

    pub fn with_cache_epoch(cache_epoch: Arc<AtomicU64>) -> Self {
        Self {
            app_handle: RwLock::new(None),
            cache_epoch,
        }
    }

    pub fn set_app_handle(&self, handle: AppHandle) {
        if let Ok(mut guard) = self.app_handle.write() {
            *guard = Some(handle);
        }
    }
}

impl PlatformChangeObserver for TauriChangeObserver {
    fn on_change(&self, event: PlatformChangeEvent) {
        // Invalidate the in-memory conversation summary cache before emitting the UI event
        // so listeners immediately observe fresh SQLCipher state on reload.
        self.cache_epoch.fetch_add(1, Ordering::Release);
        if let Ok(guard) = self.app_handle.read() {
            if let Some(ref app) = *guard {
                let _ = app.emit("mls://platform-change", &event);
            }
        }
    }
}

/// Short per-account cooldown after a successful remote sync so bursty startup
/// and navigation triggers coalesce without redundant network round-trips.
const DEFAULT_SYNC_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Default)]
struct AccountSyncState {
    in_flight: bool,
    last_completed_at: Option<Instant>,
    last_result: Option<Result<u32, String>>,
    generation: u64,
}

type AccountSyncSlot = Arc<(Mutex<AccountSyncState>, Condvar)>;

struct SyncFlightGuard {
    slot: AccountSyncSlot,
    completed: bool,
}

impl Drop for SyncFlightGuard {
    fn drop(&mut self) {
        if !self.completed {
            if let Ok(mut state) = self.slot.0.lock() {
                state.in_flight = false;
                state.generation = state.generation.wrapping_add(1);
                state.last_result = Some(Err("sync aborted".to_string()));
                self.slot.1.notify_all();
            }
        }
    }
}

/// Cached projection of a conversation row, its members, group metadata, and latest message.
#[derive(Debug, Clone)]
pub struct ConversationSummary {
    pub conversation_id: String,
    pub group_id: Vec<u8>,
    pub title: Option<String>,
    pub unread_count: u32,
    pub members: Vec<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub has_meta: bool,
    pub last_message_plaintext_json: Option<String>,
    pub last_message_created_at_ms: Option<i64>,
    pub last_message_seq: Option<u64>,
}

type SummaryCacheMap = HashMap<(String, u32), (u64, Vec<ConversationSummary>)>;

#[cfg(test)]
type LiveTestTransportOverride = (Arc<dyn PlatformTransport>, String, String, String);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LabyrinthArchiveRestoreSummary {
    pub conversations_discovered: u32,
    pub conversations_restored: u32,
    pub messages_restored: u32,
    pub errors: Vec<String>,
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

pub struct TauriMlsManager {
    data_dir: PathBuf,
    keystore: Arc<TauriKeyStore>,
    transport: Arc<TauriTransport>,
    observer: Arc<TauriChangeObserver>,
    active_session_did: RwLock<Option<String>>,
    clients: Mutex<HashMap<String, Arc<CatbirdMlsClient>>>,
    read_state_watermarks: Mutex<HashMap<(String, String), MailboxReadStateRecord>>,
    sync_states: Mutex<HashMap<String, AccountSyncSlot>>,
    sync_cooldown: Duration,
    summary_cache_epoch: Arc<AtomicU64>,
    summary_cache: Mutex<SummaryCacheMap>,
    #[cfg(test)]
    enforce_session_did_binding: bool,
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
                if status.eq_ignore_ascii_case("active")
                    && (role.eq_ignore_ascii_case("admin") || role.eq_ignore_ascii_case("owner"))
                {
                    return MemberRole::Admin;
                }
                return MemberRole::Member;
            }
        }
    }
    for key in ["admin_dids", "admins"] {
        if let Some(arr) = parsed.get(key).and_then(|v| v.as_array()) {
            if arr.iter().any(|v| {
                v.as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case(normalized_self_did))
            }) {
                return MemberRole::Admin;
            }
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
        let normalized_role = if status.eq_ignore_ascii_case("active")
            && (role.eq_ignore_ascii_case("admin") || role.eq_ignore_ascii_case("owner"))
        {
            "admin"
        } else {
            "member"
        };
        out.insert(did.trim().to_ascii_lowercase(), normalized_role.to_string());
    }
    out
}

pub(crate) fn derive_member_statuses_from_verified_roster_json(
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
        let normalized_status = if status.eq_ignore_ascii_case("pending") {
            "pending"
        } else {
            "active"
        };
        out.insert(
            did.trim().to_ascii_lowercase(),
            normalized_status.to_string(),
        );
    }
    out
}

pub(crate) fn validate_desktop_role_transition_request(
    conversation_kind: Option<&str>,
    stored_roster: Option<&serde_json::Value>,
    actor_did: &str,
    target_did: &str,
    target_role: &str,
) -> Result<(), String> {
    if !matches!(target_role, "admin" | "member") {
        return Err(format!(
            "InvalidRole: unsupported participant role `{target_role}`"
        ));
    }
    if conversation_kind == Some("direct") {
        return Err(
            "DirectParticipantMutationForbidden: role changes are only allowed in group conversations"
                .to_string(),
        );
    }
    let roster_obj = stored_roster
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            "RosterUnverified: verified conversation roster is not yet available".to_string()
        })?;
    let actor_is_active_admin = roster_obj.get(actor_did).is_some_and(|row| {
        row["status"].as_str() == Some("active") && row["role"].as_str() == Some("admin")
    });
    if !actor_is_active_admin {
        return Err("Forbidden: only an active group admin can change member roles".to_string());
    }
    let target_row = roster_obj
        .get(target_did)
        .ok_or_else(|| format!("NotParticipant: {target_did} is not a member of this group"))?;
    if target_row["status"].as_str() != Some("active") {
        return Err(
            "PendingParticipantRoleChangeForbidden: pending group participants cannot have their role changed until active"
                .to_string(),
        );
    }
    if target_role == "member" && target_row["role"].as_str() == Some("admin") {
        let active_admin_count = roster_obj
            .values()
            .filter(|row| {
                row["status"].as_str() == Some("active") && row["role"].as_str() == Some("admin")
            })
            .count();
        if active_admin_count <= 1 {
            return Err("LastAdminRequired: cannot demote the last active admin".to_string());
        }
    }
    Ok(())
}

impl TauriMlsManager {
    pub fn new(data_dir: PathBuf) -> Self {
        #[cfg(test)]
        let transport = Arc::new(TauriTransport::new(None));
        #[cfg(not(test))]
        let transport = Arc::new(TauriTransport::new());
        let summary_cache_epoch = Arc::new(AtomicU64::new(0));
        let observer = Arc::new(TauriChangeObserver::with_cache_epoch(Arc::clone(
            &summary_cache_epoch,
        )));
        Self {
            data_dir,
            keystore: Arc::new(TauriKeyStore::new_os_keyring()),
            transport,
            observer,
            active_session_did: RwLock::new(None),
            clients: Mutex::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            sync_states: Mutex::new(HashMap::new()),
            sync_cooldown: DEFAULT_SYNC_COOLDOWN,
            summary_cache_epoch,
            summary_cache: Mutex::new(HashMap::new()),
            #[cfg(test)]
            enforce_session_did_binding: true,
            #[cfg(test)]
            live_test_transport: None,
        }
    }

    #[cfg(test)]
    pub fn new_for_testing(data_dir: PathBuf, pds_supports_spaces: bool) -> Self {
        let summary_cache_epoch = Arc::new(AtomicU64::new(0));
        let observer = Arc::new(TauriChangeObserver::with_cache_epoch(Arc::clone(
            &summary_cache_epoch,
        )));
        Self {
            data_dir,
            keystore: Arc::new(TauriKeyStore::new_in_memory()),
            transport: Arc::new(TauriTransport::new(Some(pds_supports_spaces))),
            observer,
            active_session_did: RwLock::new(None),
            clients: Mutex::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            sync_states: Mutex::new(HashMap::new()),
            sync_cooldown: DEFAULT_SYNC_COOLDOWN,
            summary_cache_epoch,
            summary_cache: Mutex::new(HashMap::new()),
            enforce_session_did_binding: false,
            live_test_transport: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_session_did_binding(mut self) -> Self {
        self.enforce_session_did_binding = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn cached_client_count(&self) -> usize {
        self.clients.lock().map(|guard| guard.len()).unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn new_with_live_transport_for_testing(
        data_dir: PathBuf,
        transport: Arc<dyn PlatformTransport>,
        pds_endpoint: impl Into<String>,
        home_ds_endpoint: impl Into<String>,
        home_ds_did: impl Into<String>,
    ) -> Self {
        let summary_cache_epoch = Arc::new(AtomicU64::new(0));
        let observer = Arc::new(TauriChangeObserver::with_cache_epoch(Arc::clone(
            &summary_cache_epoch,
        )));
        Self {
            data_dir,
            keystore: Arc::new(TauriKeyStore::new_in_memory()),
            transport: Arc::new(TauriTransport::new(None)),
            observer,
            active_session_did: RwLock::new(None),
            clients: Mutex::new(HashMap::new()),
            read_state_watermarks: Mutex::new(HashMap::new()),
            sync_states: Mutex::new(HashMap::new()),
            sync_cooldown: DEFAULT_SYNC_COOLDOWN,
            summary_cache_epoch,
            summary_cache: Mutex::new(HashMap::new()),
            enforce_session_did_binding: false,
            live_test_transport: Some((
                catbird_mls::client::traits::in_memory_public_reads(transport),
                pds_endpoint.into(),
                home_ds_endpoint.into(),
                home_ds_did.into(),
            )),
        }
    }

    pub fn attach_app_handle(&self, handle: AppHandle) {
        self.observer.set_app_handle(handle);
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
                if let Ok(mut clients) = self.clients.lock() {
                    clients.clear();
                }
                if let Ok(mut wm) = self.read_state_watermarks.lock() {
                    wm.clear();
                }
                if let Ok(mut states) = self.sync_states.lock() {
                    states.clear();
                }
                self.invalidate_conversation_summary_cache();
                if let Ok(mut cache) = self.summary_cache.lock() {
                    cache.clear();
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
        let normalized = did.and_then(|d| {
            let bare = d.split('#').next().unwrap_or(&d);
            normalize_account_did(bare).ok()
        });
        if let Ok(mut guard) = self.active_session_did.write() {
            *guard = normalized.clone();
        }
        self.transport.set_account_did(normalized);
    }

    fn verify_active_session_did(&self, normalized_did: &str) -> Result<(), String> {
        #[cfg(test)]
        if !self.enforce_session_did_binding {
            return Ok(());
        }
        let active = self
            .active_session_did
            .read()
            .map_err(|_| "MLS session state lock poisoned".to_string())?
            .clone();
        match active {
            None => Err("Not authenticated".to_string()),
            Some(session_did) if session_did != normalized_did => Err(
                "Unauthorized: requested account DID does not match the active session".to_string(),
            ),
            Some(_) => Ok(()),
        }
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
        if let Ok(existing) = std::fs::read_to_string(&path) {
            if let Some(valid) = uuid::Uuid::parse_str(existing.trim())
                .ok()
                .filter(|u| u.get_version_num() == 4)
            {
                return Ok(valid.hyphenated().to_string());
            }
        }
        let dev_id = uuid::Uuid::new_v4().hyphenated().to_string();
        std::fs::write(&path, dev_id.as_bytes()).map_err(|e| e.to_string())?;
        Ok(dev_id)
    }

    pub fn open_or_get_client(&self, did: &str) -> Result<Arc<CatbirdMlsClient>, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        self.verify_active_session_did(&normalized)?;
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

        #[cfg(test)]
        if let Some((ref live_tx, ref pds_url, ref ds_url, ref ds_did)) = self.live_test_transport {
            let live_cfg = CatbirdMlsClientConfig {
                storage_root: self.data_dir.to_string_lossy().to_string(),
                account_did: normalized,
                device_id,
                home_ds_did: ds_did.clone(),
                home_ds_endpoint: ds_url.clone(),
                pds_endpoint: pds_url.clone(),
            };
            let observer: Arc<dyn PlatformChangeObserver> =
                Arc::clone(&self.observer) as Arc<dyn PlatformChangeObserver>;
            let client = CatbirdMlsClient::open(
                live_cfg,
                Arc::clone(&self.keystore) as Arc<dyn PlatformKeyStore>,
                Arc::clone(live_tx),
                Some(observer),
            )
            .map_err(|e| e.to_string())?;
            guard.insert(did_hash, Arc::clone(&client));
            return Ok(client);
        }
        let cfg = CatbirdMlsClientConfig {
            storage_root: self.data_dir.to_string_lossy().to_string(),
            account_did: normalized,
            device_id,
            home_ds_did,
            home_ds_endpoint,
            pds_endpoint,
        };
        let observer: Arc<dyn PlatformChangeObserver> =
            Arc::clone(&self.observer) as Arc<dyn PlatformChangeObserver>;
        // Unit tests drive Space-only flows over the offline test transport, so they open
        // catbird-mls's explicit offline archive harness; every other build opens the live client.
        #[cfg(test)]
        let open = CatbirdMlsClient::open_offline_archive_for_test;
        #[cfg(not(test))]
        let open = CatbirdMlsClient::open;
        let transport = Arc::clone(&self.transport) as Arc<dyn PlatformTransport>;
        // Public reads, such as the Spaces check, otherwise leave the offline test transport.
        #[cfg(test)]
        let transport = catbird_mls::client::traits::in_memory_public_reads(transport);
        let client = open(
            cfg,
            Arc::clone(&self.keystore) as Arc<dyn PlatformKeyStore>,
            transport,
            Some(observer),
        )
        .map_err(|e| e.to_string())?;

        guard.insert(did_hash, Arc::clone(&client));
        Ok(client)
    }

    pub fn enable_and_enroll(
        &self,
        did: &str,
        granted_scopes: Option<Vec<String>>,
    ) -> Result<LabyrinthBackupStatus, String> {
        let scopes = granted_scopes.unwrap_or_else(|| {
            REQUIRED_LABYRINTH_OAUTH_SCOPES
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        });
        let was_opted_in = self.is_opted_in(did);
        let client = self.open_or_get_client(did)?;
        if let Err(err) = client.enroll_device(&scopes) {
            if !was_opted_in {
                let _ = self.set_opted_in(did, false);
            }
            return Err(err.to_string());
        }
        self.set_opted_in(did, true)?;
        client.labyrinth_status().map_err(|e| e.to_string())
    }

    #[cfg(test)]
    pub fn enable_and_enroll_for_test(
        &self,
        did: &str,
        pds_supports_spaces: Option<bool>,
        granted_scopes: Option<Vec<String>>,
    ) -> Result<LabyrinthBackupStatus, String> {
        if self.live_test_transport.is_none() {
            if let Some(supports) = pds_supports_spaces {
                self.transport
                    .set_offline_pds_spaces_override(Some(supports));
            }
        }
        self.enable_and_enroll(did, granted_scopes)
    }

    pub fn status(&self, did: &str) -> Result<Option<LabyrinthBackupStatus>, String> {
        if !self.is_opted_in(did) {
            return Ok(None);
        }
        let client = self.open_or_get_client(did)?;
        client
            .labyrinth_status()
            .map(Some)
            .map_err(|e| e.to_string())
    }

    pub fn setup_recovery_code(&self, did: &str) -> Result<String, String> {
        let client = self.open_or_get_client(did)?;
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
        if let Ok(mut states) = self.sync_states.lock() {
            states.remove(&did_hash);
        }
        self.invalidate_conversation_summary_cache();
        if let Ok(mut cache) = self.summary_cache.lock() {
            cache.retain(|(cached_did_hash, _), _| cached_did_hash != &did_hash);
        }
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

    pub fn transport(&self) -> Arc<TauriTransport> {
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

    fn sync_slot_for_did(&self, did: &str) -> Result<AccountSyncSlot, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let mut states = self
            .sync_states
            .lock()
            .map_err(|_| "MLS sync state map mutex poisoned".to_string())?;
        Ok(Arc::clone(states.entry(did_hash).or_insert_with(|| {
            Arc::new((Mutex::new(AccountSyncState::default()), Condvar::new()))
        })))
    }

    fn run_single_flight_sync<F>(&self, did: &str, work: F) -> Result<u32, String>
    where
        F: FnOnce() -> Result<u32, String>,
    {
        let slot = self.sync_slot_for_did(did)?;
        {
            let mut state = slot
                .0
                .lock()
                .map_err(|_| "MLS sync state mutex poisoned".to_string())?;
            if state.in_flight {
                let target_gen = state.generation;
                while state.in_flight && state.generation == target_gen {
                    state = slot
                        .1
                        .wait(state)
                        .map_err(|_| "MLS sync state mutex poisoned".to_string())?;
                }
                return state.last_result.clone().unwrap_or(Ok(0));
            }
            if state
                .last_completed_at
                .is_some_and(|completed| completed.elapsed() < self.sync_cooldown)
            {
                return Ok(0);
            }
            state.in_flight = true;
        }

        let mut guard = SyncFlightGuard {
            slot: Arc::clone(&slot),
            completed: false,
        };
        let result = work();
        if matches!(result, Ok(applied) if applied > 0) {
            self.invalidate_conversation_summary_cache();
        }
        {
            let mut state = slot
                .0
                .lock()
                .map_err(|_| "MLS sync state mutex poisoned".to_string())?;
            state.in_flight = false;
            state.generation = state.generation.wrapping_add(1);
            if result.is_ok() {
                state.last_completed_at = Some(Instant::now());
            }
            state.last_result = Some(result.clone());
            guard.completed = true;
            slot.1.notify_all();
        }
        result
    }

    pub fn sync(&self, did: &str) -> Result<u32, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        self.verify_active_session_did(&normalized)?;
        self.run_single_flight_sync(&normalized, || {
            let client = self.open_or_get_client(&normalized)?;
            if self.refresh_pending_device_approval_if_needed(&client) {
                return Ok(0);
            }
            let applied = client.sync().map_err(|e| e.to_string())?;
            let _ = client.fulfill_pending_group_leaves();
            Ok(applied)
        })
    }

    pub fn invalidate_conversation_summary_cache(&self) {
        self.summary_cache_epoch.fetch_add(1, Ordering::Release);
    }

    pub fn current_device_id(&self, did: &str) -> Result<Option<String>, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        self.verify_active_session_did(&normalized)?;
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
        }) {
            if let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
                for entry in entries {
                    let Some(dev_id) = entry.get("device_id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if let Some(arr) = entry.get("signature_public_key").and_then(|v| v.as_array())
                    {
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
        } else if let Err(err) = client.sync() {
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
        for cid in candidates {
            match client.restore_conversation_from_owner_mailbox(&cid) {
                Ok(restored) => {
                    if restored > 0 {
                        summary.conversations_restored =
                            summary.conversations_restored.saturating_add(1);
                        summary.messages_restored =
                            summary.messages_restored.saturating_add(restored);
                    }
                }
                Err(err) => {
                    summary.errors.push(format!("{cid}: {err}"));
                }
            }
        }

        Ok(summary)
    }

    pub fn leave_conversation(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<LeaveConversationOutcome, String> {
        let client = self.open_or_get_client(did)?;
        if let Ok(requests) = client.list_requests(None) {
            if let Some(pending) = requests
                .into_iter()
                .find(|r| r.request_id == conversation_id || r.conversation_id == conversation_id)
            {
                client
                    .decline_direct_request(&pending.request_id)
                    .map_err(|e| e.to_string())?;
                self.invalidate_conversation_summary_cache();
                return Ok(LeaveConversationOutcome {
                    left_immediately: true,
                    leave_request_id: None,
                    rearchived_messages: 0,
                });
            }
        }
        let outcome = client
            .leave_conversation(conversation_id)
            .map_err(|e| e.to_string())?;
        self.invalidate_conversation_summary_cache();
        Ok(outcome)
    }

    pub fn upload_conversation_attachment(
        &self,
        did: &str,
        conversation_id: &str,
        plaintext: Vec<u8>,
        mime_type: String,
    ) -> Result<UploadedConversationAttachment, String> {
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
        if let Some(sz) = declared_size.filter(|s| *s > 0) {
            if sz > (MAX_ATTACHMENT_BYTES + AEAD_OVERHEAD_BYTES) as u64 {
                return Err(format!(
                    "attachment declared size ({sz} bytes) exceeds maximum allowed ({MAX_ATTACHMENT_BYTES} bytes)"
                ));
            }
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
        if let Some(sz) = declared_size.filter(|s| *s > 0) {
            if blob_resp.body.len() as u64 > sz.saturating_add(AEAD_OVERHEAD_BYTES as u64) {
                return Err(format!(
                    "attachment ciphertext ({} bytes) exceeds declared size ({sz} bytes)",
                    blob_resp.body.len()
                ));
            }
        }

        let plaintext = decrypt_blob(&blob_resp.body, key, iv, expected_sha256_hex)
            .map_err(|e| format!("decrypt Space attachment failed: {e}"))?;
        if plaintext.len() > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "decrypted attachment ({} bytes) exceeds maximum allowed ({MAX_ATTACHMENT_BYTES} bytes)",
                plaintext.len()
            ));
        }
        if let Some(sz) = declared_size.filter(|s| *s > 0) {
            if plaintext.len() as u64 > sz {
                return Err(format!(
                    "decrypted attachment ({} bytes) exceeds declared size ({sz} bytes)",
                    plaintext.len()
                ));
            }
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
        reply: Option<serde_json::Value>,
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
        let mut payload_value =
            serde_json::to_value(&payload).map_err(|e| format!("serialize image payload: {e}"))?;
        if let Some(reply_value) = reply.filter(|v| v.is_object()) {
            if let Some(obj) = payload_value.as_object_mut() {
                obj.insert("reply".to_string(), reply_value);
            }
        }
        let payload_json = serde_json::to_string(&payload_value)
            .map_err(|e| format!("serialize image payload: {e}"))?;
        self.send_message(did, conversation_id, &payload_json)
    }

    pub fn send_typing(
        &self,
        did: &str,
        conversation_id: &str,
        is_typing: bool,
    ) -> Result<(), String> {
        #[cfg(catbird_mls_publish_typing)]
        {
            let client = self.open_or_get_client(did)?;
            client
                .publish_typing(conversation_id, is_typing)
                .map_err(|e| e.to_string())
        }
        #[cfg(not(catbird_mls_publish_typing))]
        {
            let _ = (did, conversation_id, is_typing);
            Err(
                "Typing is unavailable: catbird-mls build does not include publish_typing"
                    .to_string(),
            )
        }
    }

    pub fn send_voice_message(
        &self,
        did: &str,
        conversation_id: &str,
        audio_data: Vec<u8>,
        duration_ms: u64,
        waveform: Vec<f32>,
        content_type: String,
    ) -> Result<catbird_mls::storage::MessageRow, String> {
        let uploaded =
            self.upload_conversation_attachment(did, conversation_id, audio_data, content_type)?;
        let embed = MLSEmbedData::audio(MLSAudioEmbed {
            blob_id: uploaded.locator,
            key: uploaded.symmetric_key,
            iv: uploaded.iv,
            sha256: hex::encode(&uploaded.ciphertext_sha256),
            content_type: uploaded.mime_type,
            size: uploaded.ciphertext_size,
            duration_ms: duration_ms.max(1),
            waveform,
            transcript: None,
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

    pub fn advance_read_state(
        &self,
        did: &str,
        conversation_id: &str,
        candidate_seq: u64,
    ) -> Result<MailboxReadStateRecord, String> {
        let normalized = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
        let wm_key = (normalized, conversation_id.to_owned());
        if let Ok(wm) = self.read_state_watermarks.lock() {
            if let Some(cached) = wm.get(&wm_key) {
                if candidate_seq <= cached.read_through_seq {
                    return Ok(cached.clone());
                }
            }
        }
        let client = self.open_or_get_client(did)?;
        let out = client
            .advance_read_state(conversation_id, candidate_seq)
            .map_err(|e| e.to_string())?;
        if let Ok(mut wm) = self.read_state_watermarks.lock() {
            wm.insert(wm_key, out.clone());
        }
        self.invalidate_conversation_summary_cache();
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

    pub fn replenish_key_packages(&self, did: &str, count: u32) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        client
            .replenish_key_packages(count)
            .map_err(|e| e.to_string())
    }

    pub fn flush_labyrinth_queue(&self, did: &str) -> Result<u32, String> {
        let client = self.open_or_get_client(did)?;
        client.flush_labyrinth_queue().map_err(|e| e.to_string())
    }

    /// Lists conversation rows without fetching per-conversation members,
    /// metadata, or preview messages. Used by desktop search so names are
    /// resolved lazily only for conversations that produce a hit.
    pub fn list_conversations_lean(
        &self,
        did: &str,
        limit: u32,
    ) -> Result<Vec<catbird_mls::storage::ConversationRow>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_conversations(None, limit)
            .map_err(|e| e.to_string())
    }

    /// Lightweight listing of conversation IDs (single SQLCipher query without N+1 member,
    /// metadata, or message lookups).
    pub fn list_conversation_ids(&self, did: &str, limit: u32) -> Result<Vec<String>, String> {
        let rows = self.list_conversations_lean(did, limit)?;
        Ok(rows.into_iter().map(|row| row.conversation_id).collect())
    }

    /// Resolves a conversation's display name lazily (summary cache -> metadata
    /// title -> row title -> member DIDs -> sender DIDs from already-loaded
    /// messages -> conversation_id). Intended to be called only when a
    /// conversation has at least one search hit.
    pub fn resolve_conversation_name(
        &self,
        did: &str,
        row: &catbird_mls::storage::ConversationRow,
        fallback_msgs: &[catbird_mls::storage::MessageRow],
    ) -> String {
        if let Ok(normalized) = normalize_account_did(did) {
            if let Ok(did_hash) = account_did_hash_hex(&normalized) {
                let epoch = self.summary_cache_epoch.load(Ordering::Acquire);
                if let Ok(cache) = self.summary_cache.lock() {
                    for ((cached_did, _), (cached_epoch, summaries)) in cache.iter() {
                        if cached_did == &did_hash && *cached_epoch == epoch {
                            if let Some(summary) = summaries
                                .iter()
                                .find(|s| s.conversation_id == row.conversation_id)
                            {
                                return summary
                                    .meta_title
                                    .clone()
                                    .filter(|t| !t.trim().is_empty())
                                    .or_else(|| {
                                        summary.title.clone().filter(|t| !t.trim().is_empty())
                                    })
                                    .unwrap_or_else(|| {
                                        if summary.members.is_empty() {
                                            summary.conversation_id.clone()
                                        } else {
                                            summary.members.join(", ")
                                        }
                                    });
                            }
                        }
                    }
                }
            }
        }
        if let Ok(client) = self.open_or_get_client(did) {
            if let Some(title) = client
                .get_group_metadata(&row.conversation_id)
                .ok()
                .flatten()
                .and_then(|m| m.title)
                .filter(|t| !t.trim().is_empty())
            {
                return title;
            }
            if let Some(title) = row.title.as_deref().filter(|t| !t.trim().is_empty()) {
                return title.to_string();
            }
            let mut members = client
                .list_members(&row.conversation_id)
                .unwrap_or_default();
            if members.is_empty() && !fallback_msgs.is_empty() {
                let mut seen = BTreeSet::new();
                for msg in fallback_msgs.iter().take(50) {
                    let sender = msg.sender_did.trim();
                    if !sender.is_empty() && seen.insert(sender.to_owned()) {
                        members.push(sender.to_owned());
                    }
                }
                let self_did = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
                if !self_did.is_empty() && seen.insert(self_did.clone()) {
                    members.push(self_did);
                }
            }
            if !members.is_empty() {
                return members.join(", ");
            }
        } else if let Some(title) = row.title.as_deref().filter(|t| !t.trim().is_empty()) {
            return title.to_string();
        }
        row.conversation_id.clone()
    }

    /// Cached conversation summaries invalidated automatically by `TauriChangeObserver` events.
    pub fn list_conversation_summaries(
        &self,
        did: &str,
        limit: u32,
    ) -> Result<Vec<ConversationSummary>, String> {
        let normalized = normalize_account_did(did).map_err(|e| e.to_string())?;
        self.verify_active_session_did(&normalized)?;
        let did_hash = account_did_hash_hex(&normalized).map_err(|e| e.to_string())?;
        let cache_key = (did_hash, limit);
        let epoch_before = self.summary_cache_epoch.load(Ordering::Acquire);

        if let Ok(cache) = self.summary_cache.lock() {
            if let Some((cached_epoch, summaries)) = cache.get(&cache_key) {
                if *cached_epoch == epoch_before {
                    return Ok(summaries.clone());
                }
            }
        }

        let detailed = self.list_conversations_detailed(did, limit)?;
        let summaries: Vec<ConversationSummary> = detailed
            .into_iter()
            .map(|(row, members, meta, last_msg)| {
                let (last_message_plaintext_json, last_message_created_at_ms, last_message_seq) =
                    match last_msg {
                        Some(m) => (
                            Some(m.plaintext_json),
                            Some(m.created_at_ms),
                            Some(m.seq.max(0) as u64),
                        ),
                        None => (None, None, None),
                    };
                ConversationSummary {
                    conversation_id: row.conversation_id,
                    group_id: row.group_id,
                    title: row.title,
                    unread_count: row.unread_count.max(0) as u32,
                    members,
                    meta_title: meta.as_ref().and_then(|m| m.title.clone()),
                    meta_description: meta.as_ref().and_then(|m| m.description.clone()),
                    has_meta: meta.is_some(),
                    last_message_plaintext_json,
                    last_message_created_at_ms,
                    last_message_seq,
                }
            })
            .collect();

        let epoch_after = self.summary_cache_epoch.load(Ordering::Acquire);
        if epoch_after == epoch_before {
            if let Ok(mut cache) = self.summary_cache.lock() {
                cache.insert(cache_key, (epoch_before, summaries.clone()));
            }
        }
        Ok(summaries)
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
        )>,
        String,
    > {
        let client = self.open_or_get_client(did)?;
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
            let deleted_ids = Self::load_local_deleted_message_ids(&client, &row.conversation_id);
            let recent_msgs = client
                .list_messages(
                    &row.conversation_id,
                    None,
                    if members.is_empty() { 50 } else { 1 },
                )
                .unwrap_or_default();
            if members.is_empty() && !recent_msgs.is_empty() {
                let mut seen = BTreeSet::new();
                for msg in &recent_msgs {
                    let sender = msg.sender_did.trim();
                    if !sender.is_empty() && seen.insert(sender.to_owned()) {
                        members.push(sender.to_owned());
                    }
                }
                let self_did = normalize_account_did(did).unwrap_or_else(|_| did.to_owned());
                if !self_did.is_empty() && seen.insert(self_did.clone()) {
                    members.push(self_did);
                }
            }
            let last_msg = if deleted_ids.is_empty() {
                let newest = recent_msgs.into_iter().max_by_key(|m| m.seq);
                match newest {
                    Some(msg) if !Self::is_silent_control_row(&msg) => Some(msg),
                    Some(_) => {
                        Self::find_last_visible_message(&client, &row.conversation_id, &deleted_ids)
                    }
                    None => None,
                }
            } else {
                Self::find_last_visible_message(&client, &row.conversation_id, &deleted_ids)
            };
            out.push((row, members, meta, last_msg));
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
        self.invalidate_conversation_summary_cache();
        Ok((row, members, meta))
    }

    pub fn send_message(
        &self,
        did: &str,
        conversation_id: &str,
        content: &str,
    ) -> Result<catbird_mls::storage::MessageRow, String> {
        let client = self.open_or_get_client(did)?;
        let message_id = uuid::Uuid::new_v4().hyphenated().to_string();
        let row = client
            .send_message(conversation_id, &message_id, content)
            .map_err(|e| e.to_string())?;
        // Replenish the 1-slot pre-warmed `sendMessage` service-auth token (`WP-4`) and flush
        // queued Labyrinth archive records asynchronously off the send IPC critical path.
        let transport_for_warm = self.transport.clone();
        tauri_http_runtime().spawn(async move {
            let _ = transport_for_warm.warm_send_service_auth_async().await;
        });
        std::thread::spawn(move || {
            let _ = client.flush_labyrinth_queue();
        });
        self.invalidate_conversation_summary_cache();
        Ok(row)
    }

    pub async fn warm_send_service_auth(&self, did: &str) -> Result<bool, String> {
        if !self.is_opted_in(did) {
            return Ok(false);
        }
        let transport = self.transport.clone();
        tauri_http_runtime()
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
        if limit == 0 {
            return Ok(Vec::new());
        }
        let deleted_ids = Self::load_local_deleted_message_ids(&client, conversation_id);
        if deleted_ids.is_empty() {
            return client
                .list_messages(conversation_id, before_seq, limit)
                .map_err(|e| e.to_string());
        }

        let target = limit as usize;
        let mut visible: Vec<catbird_mls::storage::MessageRow> = Vec::with_capacity(target);
        let mut cursor = before_seq;
        loop {
            let remaining = target - visible.len();
            if remaining == 0 {
                break;
            }
            let batch_limit = (remaining as u32).max(limit.min(50));
            let mut page = client
                .list_messages(conversation_id, cursor, batch_limit)
                .map_err(|e| e.to_string())?;
            if page.is_empty() {
                break;
            }
            let page_len = page.len();
            let earliest_seq = page.iter().map(|row| row.seq).min();
            // Ensure deterministic newest-first refill order before truncating at `target`.
            page.sort_by(|a, b| {
                b.seq
                    .cmp(&a.seq)
                    .then_with(|| b.message_id.cmp(&a.message_id))
            });
            for row in page {
                if !deleted_ids.contains(&Self::canonical_local_message_id(&row.message_id)) {
                    visible.push(row);
                    if visible.len() >= target {
                        break;
                    }
                }
            }
            if visible.len() >= target || page_len < batch_limit as usize {
                break;
            }
            let Some(next_cursor) = earliest_seq else {
                break;
            };
            if let Some(prev_cursor) = cursor {
                if next_cursor >= prev_cursor {
                    break;
                }
            }
            cursor = Some(next_cursor);
        }
        Ok(visible)
    }

    fn is_silent_control_row(row: &catbird_mls::storage::MessageRow) -> bool {
        matches!(
            crate::chat_payload::parse_chat_payload(&row.plaintext_json),
            crate::chat_payload::ParsedChatPayload::Control(control) if control.content.is_empty()
        )
    }

    fn canonical_local_message_id(message_id: &str) -> String {
        let trimmed = message_id.trim();
        uuid::Uuid::parse_str(trimmed)
            .map(|u| u.hyphenated().to_string())
            .unwrap_or_else(|_| trimmed.to_ascii_lowercase())
    }

    fn local_deleted_message_prefix(conversation_id: &str) -> String {
        format!(
            "local_deleted_message:{}:",
            conversation_id.trim().to_ascii_lowercase()
        )
    }

    fn load_local_deleted_message_ids(
        client: &catbird_mls::CatbirdMlsClient,
        conversation_id: &str,
    ) -> std::collections::HashSet<String> {
        let prefix = Self::local_deleted_message_prefix(conversation_id);
        let deleted_keys = client
            .db()
            .read_tx(|tx| tx.list_account_meta_prefix(&prefix))
            .unwrap_or_default();
        deleted_keys
            .into_iter()
            .filter_map(|(key, _)| {
                key.strip_prefix(&prefix)
                    .map(Self::canonical_local_message_id)
            })
            .collect()
    }

    fn find_last_visible_message(
        client: &catbird_mls::CatbirdMlsClient,
        conversation_id: &str,
        deleted_ids: &std::collections::HashSet<String>,
    ) -> Option<catbird_mls::storage::MessageRow> {
        use crate::chat_payload::{
            encode_user_text_payload_json, matches_mutation_target_parts, parse_chat_payload,
            EditRef, ParsedChatPayload, TombstoneRef,
        };

        let mut before_seq: Option<i64> = None;
        let page_size: u32 = 50;
        let mut pending_tombstones: Vec<(u64, String, TombstoneRef)> = Vec::new();
        let mut pending_edits: Vec<(String, u64, String, EditRef)> = Vec::new();

        loop {
            let mut page = client
                .list_messages(conversation_id, before_seq, page_size)
                .unwrap_or_default();
            if page.is_empty() {
                return None;
            }
            let page_len = page.len();
            let earliest_seq = page.iter().map(|row| row.seq).min()?;
            page.sort_by(|a, b| {
                b.seq
                    .cmp(&a.seq)
                    .then_with(|| b.message_id.cmp(&a.message_id))
            });

            for mut row in page {
                match parse_chat_payload(&row.plaintext_json) {
                    ParsedChatPayload::Control(control) => {
                        if let Some(tombstone) = control.tombstone {
                            pending_tombstones.push((
                                row.seq.max(0) as u64,
                                row.sender_did.clone(),
                                tombstone,
                            ));
                            continue;
                        }
                        if let Some(edit) = control.edit {
                            pending_edits.push((
                                row.message_id.clone(),
                                row.seq.max(0) as u64,
                                row.sender_did.clone(),
                                edit,
                            ));
                            continue;
                        }
                        if control.content.is_empty() {
                            continue;
                        }
                        if deleted_ids.contains(&Self::canonical_local_message_id(&row.message_id))
                        {
                            continue;
                        }
                        return Some(row);
                    }
                    ParsedChatPayload::ContentJson(_) | ParsedChatPayload::PlainText => {
                        if deleted_ids.contains(&Self::canonical_local_message_id(&row.message_id))
                        {
                            continue;
                        }
                        let row_id_lower = row.message_id.to_ascii_lowercase();
                        let row_seq = row.seq.max(0) as u64;
                        let is_tombstoned =
                            pending_tombstones
                                .iter()
                                .any(|(t_seq, t_sender, tombstone)| {
                                    tombstone.message_id == row_id_lower
                                        && matches_mutation_target_parts(
                                            *t_seq,
                                            t_sender,
                                            row_seq,
                                            &row.sender_did,
                                            tombstone.target_seq,
                                        )
                                });
                        if is_tombstoned {
                            row.plaintext_json =
                                encode_user_text_payload_json("This message was deleted");
                            return Some(row);
                        }
                        let winning_edit = pending_edits
                            .iter()
                            .filter(|(_, e_seq, e_sender, edit)| {
                                edit.message_id == row_id_lower
                                    && matches_mutation_target_parts(
                                        *e_seq,
                                        e_sender,
                                        row_seq,
                                        &row.sender_did,
                                        edit.target_seq,
                                    )
                            })
                            .max_by(|(a_id, a_seq, _, _), (b_id, b_seq, _, _)| {
                                a_seq.cmp(b_seq).then_with(|| a_id.cmp(b_id))
                            });
                        if let Some((_, _, _, edit)) = winning_edit {
                            row.plaintext_json =
                                encode_user_text_payload_json(&edit.replacement_text);
                        }
                        return Some(row);
                    }
                }
            }

            if page_len < page_size as usize {
                return None;
            }
            if let Some(prev) = before_seq {
                if earliest_seq >= prev {
                    return None;
                }
            }
            before_seq = Some(earliest_seq);
        }
    }

    pub fn resolve_mutation_target(
        &self,
        did: &str,
        conversation_id: &str,
        target_message_id: &str,
        target_seq: Option<u64>,
    ) -> Result<(String, u64), String> {
        let target_uuid = crate::chat_payload::parse_target_message_uuid(target_message_id)?;
        let canonical_target_id = target_uuid.hyphenated().to_string();
        if let Some(seq) = target_seq {
            crate::chat_payload::validate_target_seq(Some(seq))?;
        }
        let trimmed_cid = conversation_id.trim();
        let trimmed_mid = target_message_id.trim();
        let client = self.open_or_get_client(did)?;
        let target_row = client
            .db()
            .read_tx(|tx| {
                let row = tx.get_conversation_message(trimmed_cid, &canonical_target_id)?;
                if row.is_some() || trimmed_mid == canonical_target_id {
                    Ok(row)
                } else {
                    tx.get_conversation_message(trimmed_cid, trimmed_mid)
                }
            })
            .map_err(|e| e.to_string())?;
        let resolved_seq = crate::chat_payload::validate_resolved_mutation_target(
            trimmed_cid,
            &canonical_target_id,
            target_seq,
            target_row
                .as_ref()
                .map(|r| (r.conversation_id.as_str(), r.plaintext_json.as_str(), r.seq)),
        )?;
        Ok((canonical_target_id, resolved_seq))
    }

    pub fn delete_local_message(
        &self,
        did: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<(), String> {
        let trimmed_cid = conversation_id.trim();
        let trimmed_mid = message_id.trim();
        if trimmed_cid.is_empty() || trimmed_mid.is_empty() {
            return Err("conversationId and messageId must not be empty".to_string());
        }
        let client = self.open_or_get_client(did)?;
        let key = format!(
            "{}{}",
            Self::local_deleted_message_prefix(trimmed_cid),
            Self::canonical_local_message_id(trimmed_mid)
        );
        let now_ms = chrono::Utc::now().timestamp_millis();
        client
            .db()
            .write_tx(|tx| tx.put_account_meta(&key, "1", now_ms))
            .map_err(|e| e.to_string())?;
        self.invalidate_conversation_summary_cache();
        Ok(())
    }

    pub fn list_members(&self, did: &str, conversation_id: &str) -> Result<Vec<String>, String> {
        let client = self.open_or_get_client(did)?;
        client
            .list_members(conversation_id)
            .map_err(|e| e.to_string())
    }

    fn load_verified_roster_raw(
        client: &catbird_mls::CatbirdMlsClient,
        conversation_id: &str,
    ) -> Option<String> {
        let trimmed = conversation_id.trim();
        let canonical = uuid::Uuid::parse_str(trimmed)
            .map(|u| u.hyphenated().to_string())
            .unwrap_or_else(|_| trimmed.to_string());
        client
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
            .flatten()
    }

    fn load_verified_roster_roles(
        client: &catbird_mls::CatbirdMlsClient,
        conversation_id: &str,
    ) -> HashMap<String, String> {
        Self::load_verified_roster_raw(client, conversation_id)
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

    pub fn list_members_with_roles_and_status(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<Vec<(String, String, String)>, String> {
        let members = self.list_members(did, conversation_id)?;
        let client = self.open_or_get_client(did)?;
        let raw_roster = Self::load_verified_roster_raw(&client, conversation_id);
        let roles = raw_roster
            .as_deref()
            .map(derive_member_roles_from_verified_roster_json)
            .unwrap_or_default();
        let statuses = raw_roster
            .as_deref()
            .map(derive_member_statuses_from_verified_roster_json)
            .unwrap_or_default();
        Ok(members
            .into_iter()
            .map(|member_did| {
                let key = member_did.trim().to_ascii_lowercase();
                let role = roles
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| "member".to_string());
                let status = statuses
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| "active".to_string());
                (member_did, role, status)
            })
            .collect())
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
        let normalized_self = normalize_account_did(did).map_err(|e| e.to_string())?;
        let verified_roles = Self::load_verified_roster_roles(&client, conversation_id);
        let caller_role =
            if let Some(role) = verified_roles.get(&normalized_self.trim().to_ascii_lowercase()) {
                if role == "admin" {
                    catbird_mls::groups::lifecycle::MemberRole::Admin
                } else {
                    catbird_mls::groups::lifecycle::MemberRole::Member
                }
            } else {
                match client.get_group_metadata(conversation_id) {
                    Ok(Some(meta_row)) => derive_caller_member_role_from_metadata_json(
                        &meta_row.metadata_json,
                        &normalized_self,
                    ),
                    _ => catbird_mls::groups::lifecycle::MemberRole::Member,
                }
            };
        client
            .remove_group_member(caller_role, conversation_id, target_did)
            .map_err(|e| e.to_string())
    }

    pub fn promote_member(
        &self,
        did: &str,
        conversation_id: &str,
        target_did: &str,
    ) -> Result<(), String> {
        self.change_participant_role(did, conversation_id, target_did, "admin")
    }

    pub fn demote_member(
        &self,
        did: &str,
        conversation_id: &str,
        target_did: &str,
    ) -> Result<(), String> {
        self.change_participant_role(did, conversation_id, target_did, "member")
    }

    /// Sign and submit a `#policyTransitionBody` (`CATBIRD-CHAT-POLICY\0`) carrying
    /// `#changeParticipantRole`, retrying on `StaleCoordinates` and updating local coordinates
    /// and verified roster via `catbird_mls::client::chat_wire::apply_roster_effects`.
    fn change_participant_role(
        &self,
        did: &str,
        conversation_id: &str,
        target_did: &str,
        target_role: &str,
    ) -> Result<(), String> {
        const MAX_ATTEMPTS: usize = 3;

        let convo_uuid = uuid::Uuid::parse_str(conversation_id.trim())
            .ok()
            .filter(|u| u.get_version_num() == 4)
            .ok_or_else(|| "conversationId must be a UUIDv4".to_string())?;
        let canonical_cid = convo_uuid.hyphenated().to_string();
        let trimmed_target = target_did.trim();
        if trimmed_target.is_empty() {
            return Err("targetDid must not be empty".to_string());
        }
        let normalized_self = normalize_account_did(did).map_err(|e| e.to_string())?;
        let normalized_target = normalize_account_did(trimmed_target).map_err(|e| e.to_string())?;
        let did_hash = account_did_hash_hex(&normalized_self).map_err(|e| e.to_string())?;
        let device_id = self.load_or_create_device_id(&did_hash)?;
        let client = self.open_or_get_client(did)?;
        let ds_base = self
            .transport
            .home_ds_endpoint
            .read()
            .map(|g| g.trim_end_matches('/').to_string())
            .unwrap_or_else(|_| "https://chat.catbird.blue".to_string());

        for attempt in 0..MAX_ATTEMPTS {
            let (kind_meta, roster_opt, coords_json, signer_json, auth_gen, is_closed) = client
                .db()
                .read_tx(|tx| {
                    tx.get_conversation(&canonical_cid)?
                        .ok_or_else(|| MLSError::group_not_found(&canonical_cid))?;
                    let kind =
                        tx.get_account_meta(&format!("conversation_kind:{canonical_cid}"))?;
                    let roster_key =
                        catbird_mls::client::chat_wire::conversation_roster_key(&canonical_cid);
                    let roster_raw = tx.get_account_meta(&roster_key)?;
                    let roster_val = roster_raw
                        .as_deref()
                        .map(serde_json::from_str::<serde_json::Value>)
                        .transpose()
                        .map_err(|e| MLSError::Internal(format!("parse stored roster: {e}")))?;
                    let coords =
                        tx.get_account_meta(&format!("conversation_coords:{canonical_cid}"))?;
                    let signer = tx.get_account_meta("enrolled_signer_json")?;
                    let auth_gen = tx
                        .get_account_meta("auth_generation")?
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(1)
                        .max(1);
                    let closed = tx
                        .get_account_meta(&format!("conversation_closed:{canonical_cid}"))?
                        .is_some();
                    Ok((kind, roster_val, coords, signer, auth_gen, closed))
                })
                .map_err(|e| e.to_string())?;

            if is_closed {
                return Err("conversation is closed".to_string());
            }

            validate_desktop_role_transition_request(
                kind_meta.as_deref(),
                roster_opt.as_ref(),
                &normalized_self,
                &normalized_target,
                target_role,
            )?;
            catbird_mls::client::chat_wire::require_active_admin(
                roster_opt.as_ref(),
                &normalized_self,
                &canonical_cid,
            )
            .map_err(|e| e.to_string())?;

            let signer_raw =
                signer_json.ok_or_else(|| "MLS device signer is not enrolled".to_string())?;
            let signer_val: serde_json::Value = serde_json::from_str(&signer_raw)
                .map_err(|e| format!("parse enrolled signer JSON: {e}"))?;
            let public_key_bytes: Vec<u8> = signer_val
                .get("public")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .ok_or_else(|| "enrolled signer missing public key bytes".to_string())?;
            let key_id = catbird_mls::canonical_transport::derive_key_id(&public_key_bytes);

            let prior_raw_str = coords_json.ok_or_else(|| {
                "conversation coordinates are not synced yet; try again after sync".to_string()
            })?;
            let prior_parsed: serde_json::Value = serde_json::from_str(&prior_raw_str)
                .map_err(|e| format!("parse conversation coordinates: {e}"))?;
            let prior = catbird_mls::client::chat_wire::canonicalize_wire_coordinate(
                &prior_parsed,
                Some(&canonical_cid),
            )
            .map_err(|e| e.to_string())?;
            let prior_sv = prior["stateVersion"]
                .as_i64()
                .ok_or_else(|| "conversation coordinates missing stateVersion".to_string())?;
            let next_sv = prior_sv
                .checked_add(1)
                .ok_or_else(|| "stateVersion overflow".to_string())?;
            let mut next = prior.clone();
            next["stateVersion"] = serde_json::json!(next_sv);

            let transition_id = uuid::Uuid::new_v4().hyphenated().to_string();
            let policy_body = serde_json::json!({
                "$type": "blue.catbird.chat.defs#policyTransitionBody",
                "signatureDomain": "CATBIRD-CHAT-POLICY\0",
                "transitionId": transition_id,
                "idempotencyKey": transition_id,
                "actorDid": normalized_self,
                "actorDeviceId": device_id,
                "keyId": key_id,
                "authGeneration": auth_gen,
                "prior": prior,
                "next": next,
                "participantChanges": [{
                    "$type": "blue.catbird.chat.defs#changeParticipantRole",
                    "userDid": normalized_target,
                    "role": target_role,
                }],
                "signedAt": catbird_mls::client::chat_wire::now_rfc3339_millis(),
            });

            let signer = serde_json::from_str(&signer_raw)
                .map_err(|e| format!("deserialize enrolled signer: {e}"))?;
            let prepared = catbird_mls::client::chat_wire::sign_clean_chat_mutation(
                &normalized_self,
                &device_id,
                Some(auth_gen),
                catbird_mls::canonical_transport::CanonicalOperation::SubmitTransition,
                &policy_body,
                &signer,
            )
            .map_err(|e| e.to_string())?;

            let resp = client
                .transport_handle()
                .execute_http(PlatformHttpRequest {
                    method: "POST".to_string(),
                    url: format!("{ds_base}{}", prepared.path),
                    headers: vec![PlatformHttpHeader {
                        name: "Content-Type".to_string(),
                        value: "application/json".to_string(),
                    }],
                    body: prepared.body,
                })
                .map_err(|e| e.to_string())?;

            if resp.status >= 400 {
                let err_val = serde_json::from_slice::<serde_json::Value>(&resp.body).ok();
                let err_code = err_val
                    .as_ref()
                    .and_then(|v| v.get("error"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if err_code == "StaleCoordinates" && attempt + 1 < MAX_ATTEMPTS {
                    let _ = client.sync();
                    continue;
                }
                let err_msg = err_val
                    .as_ref()
                    .and_then(|v| v.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !err_code.is_empty() && !err_msg.is_empty() {
                    return Err(format!("{err_code}: {err_msg}"));
                }
                if !err_code.is_empty() {
                    return Err(err_code.to_string());
                }
                return Err(format!(
                    "change participant role failed with HTTP {}",
                    resp.status
                ));
            }

            let resp_val: serde_json::Value = serde_json::from_slice(&resp.body)
                .map_err(|e| format!("parse role policy response: {e}"))?;
            let new_seq = resp_val
                .pointer("/entry/seq")
                .or_else(|| resp_val.pointer("/result/entry/seq"))
                .and_then(serde_json::Value::as_i64)
                .unwrap_or_default();
            let coords_str = serde_json::to_string(&next)
                .map_err(|e| format!("serialize updated coordinates: {e}"))?;
            let now_ms = chrono::Utc::now().timestamp_millis();
            let roster_key =
                catbird_mls::client::chat_wire::conversation_roster_key(&canonical_cid);

            let needs_gap_sync = client
                .db()
                .write_tx(|tx| {
                    let Some(mut convo) = tx.get_conversation(&canonical_cid)? else {
                        return Ok(false);
                    };
                    if new_seq != convo.last_seq.saturating_add(1) {
                        return Ok(new_seq > convo.last_seq);
                    }
                    convo.last_seq = new_seq;
                    convo.updated_at_ms = now_ms;
                    tx.upsert_conversation(&convo)?;
                    tx.put_account_meta(
                        &format!("conversation_coords:{canonical_cid}"),
                        &coords_str,
                        now_ms,
                    )?;
                    if let Some(stored) = tx.get_account_meta(&roster_key)? {
                        let mut roster: serde_json::Value = serde_json::from_str(&stored)
                            .map_err(|e| MLSError::Internal(format!("parse stored roster: {e}")))?;
                        catbird_mls::client::chat_wire::apply_roster_effects(
                            &mut roster,
                            catbird_mls::chat_v2::transcript::SignedMutationKind::PolicyTransition,
                            &policy_body,
                        );
                        tx.put_account_meta(&roster_key, &roster.to_string(), now_ms)?;
                    }
                    Ok(false)
                })
                .map_err(|e| e.to_string())?;

            if needs_gap_sync {
                let _ = client.sync();
            }
            return Ok(());
        }

        Err("StaleCoordinates: group state changed while updating member role".to_string())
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

    pub fn update_group_metadata(
        &self,
        did: &str,
        conversation_id: &str,
        title: String,
        description: String,
    ) -> Result<catbird_mls::storage::GroupMetadataRow, String> {
        let client = self.open_or_get_client(did)?;
        let out = client
            .update_group_metadata(conversation_id, title, description, None)
            .map_err(|e| e.to_string())?;
        self.invalidate_conversation_summary_cache();
        Ok(out)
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
            .map_err(|e| e.to_string())?;
        self.invalidate_conversation_summary_cache();
        Ok(())
    }

    pub fn decline_direct_request(&self, did: &str, request_id: &str) -> Result<(), String> {
        let client = self.open_or_get_client(did)?;
        client
            .decline_direct_request(request_id)
            .map_err(|e| e.to_string())?;
        self.invalidate_conversation_summary_cache();
        Ok(())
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
        if let Some(account_did) = did {
            if self.is_opted_in(account_did) {
                if let Ok(client) = self.open_or_get_client(account_did) {
                    return client
                        .preview_invite_link(raw_url_or_fragment)
                        .map_err(|e| e.to_string());
                }
            }
        }
        Self::preview_invite_link_public(&self.transport, raw_url_or_fragment)
    }

    fn preview_invite_link_public(
        transport: &TauriTransport,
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
        let (status, bytes) = tauri_http_runtime().block_on(async move {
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

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_archive_auth;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    const LIVE_PDS_URL: &str = "https://pds.catmos.test";
    const LIVE_DS_URL: &str = "https://ds.catmos.test";
    const LIVE_DS_DID: &str = "did:web:ds.catmos.test";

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
        let transport = TauriTransport::new(None);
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
        let transport = TauriTransport::new(None);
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
        let transport = TauriTransport::new(None);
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
        let transport = TauriTransport::new(None);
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

        let transport = TauriTransport::new(None);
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
    }

    struct FaultableLiveTransport {
        did: String,
        archive_auth: Arc<native_archive_auth::NativeArchiveAuthFixture>,
        state: Mutex<LiveMockState>,
        delete_fault: AtomicBool,
    }

    impl FaultableLiveTransport {
        fn new(did: &str) -> Arc<Self> {
            Arc::new(Self {
                did: did.to_string(),
                archive_auth: Arc::new(native_archive_auth::NativeArchiveAuthFixture::new(
                    did,
                    Arc::new(|| chrono::Utc::now().timestamp_millis()),
                )),
                state: Mutex::new(LiveMockState::default()),
                delete_fault: AtomicBool::new(false),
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
                        let keys = st.chat_keys.entry(self.did.clone()).or_default();
                        if !keys.iter().any(|(_, existing)| existing == &pk) {
                            keys.push((dev.clone(), pk.clone()));
                        }
                        Self::ok_json(serde_json::json!({
                            "device": {
                                "deviceId": dev,
                                "keyId": key_id,
                                "signaturePublicKey": pk,
                                "authGeneration": 1,
                                "status": "active",
                                "createdAt": "2026-11-14T00:00:00.000Z",
                                "updatedAt": "2026-11-14T00:00:00.000Z",
                                "availablePackageCount": 2,
                                "reservedPackageCount": 0,
                            }
                        }))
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
                    "blue.catbird.partridge.getChatDeviceKeys" => {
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
        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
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
        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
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
        assert!(!tmp
            .path()
            .join("catbird-mls")
            .join(format!("{did_hash}.db"))
            .exists());
    }

    #[test]
    fn spaces_gate_blocks_enrollment_when_pds_lacks_spaces_i15() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), false);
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
        let mgr = TauriMlsManager::new_with_live_transport_for_testing(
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
    fn read_state_roundtrip_via_space() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosreadstateaaaaaaaaa";
        let live_tx = FaultableLiveTransport::new(did);
        let mgr = TauriMlsManager::new_with_live_transport_for_testing(
            tmp.path().to_path_buf(),
            Arc::clone(&live_tx) as Arc<dyn PlatformTransport>,
            LIVE_PDS_URL,
            LIVE_DS_URL,
            LIVE_DS_DID,
        );

        mgr.enable_and_enroll(did, None)
            .expect("enroll should succeed");

        let convo_id = "01900000-0000-7000-8000-0000000000aa";
        assert!(mgr
            .get_read_state(did, convo_id)
            .expect("initial get")
            .is_none());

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
    fn tauri_keystore_fails_closed_when_os_keyring_unavailable() {
        let store = TauriKeyStore::new_simulated_unavailable("Secret Service locked");
        let err = store
            .load_or_create_db_key("a".repeat(64))
            .expect_err("locked OS keyring must fail closed without RAM fallback");
        assert!(err.to_string().contains("refusing ephemeral fallback"));
        assert!(store
            .store_signature_keypair("key-1".to_string(), vec![1u8; 32])
            .is_err());
        assert!(store.load_signature_keypair("key-1".to_string()).is_err());
        assert!(store.delete_account_keys("a".repeat(64)).is_err());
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
    fn tauri_transport_reuses_pooled_keepalive_connections_across_sequential_calls() {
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

        let transport = TauriTransport::new(None);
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
    fn tauri_transport_warm_send_service_auth_is_single_use_and_respects_opt_in_and_invalidation() {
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
        let mgr = TauriMlsManager::new(tmp.path().to_path_buf());
        let opt_out_calls = Arc::new(AtomicUsize::new(0));
        mgr.set_account_did(Some("did:plc:alicewarmtest00000000001".to_string()));
        mgr.set_account_auth(Some((
            "https://pds.example.test".to_string(),
            Arc::new(CountingAuth {
                calls: opt_out_calls.clone(),
            }),
        )));
        let opted_out_res = tauri_http_runtime()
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
        let transport = TauriTransport::new(None);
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
        assert!(tauri_http_runtime()
            .block_on(transport.warm_send_service_auth_async())
            .unwrap());
        assert!(tauri_http_runtime()
            .block_on(transport.warm_send_service_auth_async())
            .unwrap());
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
        assert!(tauri_http_runtime()
            .block_on(transport.warm_send_service_auth_async())
            .unwrap());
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
    use catbird_mls::{PlatformChangeEvent, PlatformChangeObserver};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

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
        let mgr = super::TauriMlsManager::new(tmp.path().to_path_buf());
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
        let mgr = super::TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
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

    #[test]
    fn single_flight_sync_coalesces_concurrent_callers_and_enforces_cooldown() {
        use std::sync::atomic::AtomicUsize;

        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = Arc::new(super::TauriMlsManager::new_for_testing(
            tmp.path().to_path_buf(),
            true,
        ));
        let did = "did:plc:singleflightsync000001";
        let executions = Arc::new(AtomicUsize::new(0));
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));

        let mgr_a = Arc::clone(&mgr);
        let exec_a = Arc::clone(&executions);
        let started_a = Arc::clone(&started);
        let release_a = Arc::clone(&release);
        let t1 = std::thread::spawn(move || {
            mgr_a.run_single_flight_sync(did, move || {
                exec_a.fetch_add(1, Ordering::SeqCst);
                {
                    let mut s = started_a.0.lock().unwrap();
                    *s = true;
                    started_a.1.notify_all();
                }
                let mut r = release_a.0.lock().unwrap();
                while !*r {
                    r = release_a.1.wait(r).unwrap();
                }
                Ok(7)
            })
        });

        {
            let mut s = started.0.lock().unwrap();
            while !*s {
                s = started.1.wait(s).unwrap();
            }
        }

        let mgr_b = Arc::clone(&mgr);
        let exec_b = Arc::clone(&executions);
        let t2 = std::thread::spawn(move || {
            mgr_b.run_single_flight_sync(did, move || {
                exec_b.fetch_add(1, Ordering::SeqCst);
                Ok(99)
            })
        });

        // Give waiter thread a moment to enter the condvar wait before releasing the leader.
        std::thread::sleep(Duration::from_millis(25));
        {
            let mut r = release.0.lock().unwrap();
            *r = true;
            release.1.notify_all();
        }

        assert_eq!(t1.join().unwrap(), Ok(7));
        assert_eq!(t2.join().unwrap(), Ok(7));
        assert_eq!(
            executions.load(Ordering::SeqCst),
            1,
            "concurrent sync calls for the same DID must share one remote sync"
        );

        // Immediate follow-up call within cooldown returns Ok(0) without executing work.
        let exec_c = Arc::clone(&executions);
        let cooldown_res = mgr.run_single_flight_sync(did, move || {
            exec_c.fetch_add(1, Ordering::SeqCst);
            Ok(42)
        });
        assert_eq!(cooldown_res, Ok(0));
        assert_eq!(executions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn change_observer_invalidates_conversation_summary_cache_epoch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = super::TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let before = mgr.summary_cache_epoch.load(Ordering::Acquire);
        mgr.observer
            .on_change(PlatformChangeEvent::ConversationsUpdated);
        let after = mgr.summary_cache_epoch.load(Ordering::Acquire);
        assert!(
            after > before,
            "TauriChangeObserver::on_change must bump summary_cache_epoch"
        );
    }

    #[test]
    fn desktop_role_transition_validation_blocks_direct_pending_non_admin_and_last_admin() {
        let roster = serde_json::json!({
            "did:plc:alice": { "role": "admin", "status": "active" },
            "did:plc:bob": { "role": "member", "status": "active" },
            "did:plc:carol": { "role": "member", "status": "pending" },
        });

        // Direct conversations cannot change participant roles.
        let direct_err = super::validate_desktop_role_transition_request(
            Some("direct"),
            Some(&roster),
            "did:plc:alice",
            "did:plc:bob",
            "admin",
        )
        .expect_err("direct conversation must reject role transition");
        assert!(direct_err.contains("DirectParticipantMutationForbidden"));

        // Non-admin caller cannot promote.
        let non_admin_err = super::validate_desktop_role_transition_request(
            Some("group"),
            Some(&roster),
            "did:plc:bob",
            "did:plc:alice",
            "member",
        )
        .expect_err("non-admin caller must be rejected");
        assert!(non_admin_err.contains("Forbidden"));

        // Pending target cannot be promoted.
        let pending_err = super::validate_desktop_role_transition_request(
            Some("group"),
            Some(&roster),
            "did:plc:alice",
            "did:plc:carol",
            "admin",
        )
        .expect_err("pending target must be rejected");
        assert!(pending_err.contains("PendingParticipantRoleChangeForbidden"));

        // Demoting the sole active admin is blocked.
        let last_admin_err = super::validate_desktop_role_transition_request(
            Some("group"),
            Some(&roster),
            "did:plc:alice",
            "did:plc:alice",
            "member",
        )
        .expect_err("demoting last active admin must be rejected");
        assert!(last_admin_err.contains("LastAdminRequired"));

        // Promoting an active member succeeds validation.
        super::validate_desktop_role_transition_request(
            Some("group"),
            Some(&roster),
            "did:plc:alice",
            "did:plc:bob",
            "admin",
        )
        .expect("active admin promoting active member should validate");
    }
}

#[cfg(test)]
mod session_did_binding_tests {
    use super::*;

    #[test]
    fn open_or_get_client_enforces_active_session_did_and_preserves_transport_identity() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true)
            .with_session_did_binding();
        let alice_mixed = "did:web:Alice.Example";
        let alice_norm = "did:web:alice.example";
        let bob = "did:plc:catmossessionbob00000001";

        // No active session -> rejected before opening client or mutating transport.
        let unauth = mgr
            .open_or_get_client(alice_mixed)
            .err()
            .expect("unauthenticated open_or_get_client must fail");
        assert!(
            unauth.contains("Not authenticated"),
            "unexpected error: {unauth}"
        );
        assert!(mgr.clients.lock().unwrap().is_empty());
        assert_eq!(mgr.transport.account_did.read().unwrap().as_deref(), None);

        // Activate Alice's session -> normalized DID stored in manager and transport.
        mgr.set_account_did(Some(alice_mixed.to_string()));
        assert_eq!(
            mgr.active_session_did.read().unwrap().as_deref(),
            Some(alice_norm)
        );
        assert_eq!(
            mgr.transport.account_did.read().unwrap().as_deref(),
            Some(alice_norm)
        );

        // Cross-account request -> rejected without opening DB or overwriting transport DID.
        let cross = mgr
            .open_or_get_client(bob)
            .err()
            .expect("non-session DID must be rejected");
        assert!(cross.contains("Unauthorized"), "unexpected error: {cross}");
        assert!(mgr.clients.lock().unwrap().is_empty());
        assert_eq!(
            mgr.transport.account_did.read().unwrap().as_deref(),
            Some(alice_norm)
        );

        // Active session DID (even with different did:web host casing) -> succeeds.
        mgr.open_or_get_client("did:web:ALICE.EXAMPLE")
            .expect("active session DID must succeed");
        assert_eq!(mgr.clients.lock().unwrap().len(), 1);
        assert_eq!(
            mgr.transport.account_did.read().unwrap().as_deref(),
            Some(alice_norm)
        );

        // Sign-out clears cached clients, active_session_did, and transport DID.
        mgr.set_account_did(None);
        mgr.set_account_auth(None);
        assert!(mgr.clients.lock().unwrap().is_empty());
        assert!(mgr.read_state_watermarks.lock().unwrap().is_empty());
        assert_eq!(mgr.active_session_did.read().unwrap().as_deref(), None);
        assert_eq!(mgr.transport.account_did.read().unwrap().as_deref(), None);

        let after_signout = mgr
            .open_or_get_client(alice_norm)
            .err()
            .expect("signed-out open_or_get_client must fail");
        assert!(
            after_signout.contains("Not authenticated"),
            "unexpected error: {after_signout}"
        );
    }

    #[test]
    fn session_bound_manager_rejects_cross_account_labyrinth_partridge_and_lifecycle_calls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true)
            .with_session_did_binding();
        let alice = "did:plc:catmossessionalice000001";
        let bob = "did:plc:catmossessionbob00000002";

        mgr.set_account_did(Some(alice.to_string()));
        mgr.enable_and_enroll(alice, None)
            .expect("alice enroll succeeds");

        // Mark Bob opted-in on disk to simulate another local account on the same device.
        mgr.set_opted_in(bob, true).expect("mark bob opted in");

        // Labyrinth, backfill, Partridge, and lifecycle calls targeting Bob must all fail.
        assert!(mgr.status(bob).is_err());
        assert!(mgr.current_device_id(bob).is_err());
        assert!(mgr.list_devices(bob).is_err());
        assert!(mgr.list_read_states(bob).is_err());
        assert!(mgr.restore_archived_conversations(bob).is_err());
        assert!(mgr.list_pending_otc(bob).is_err());
        assert!(mgr
            .set_witness_endpoint(bob, Some("https://evil.example".to_string()))
            .is_err());
        assert!(mgr.retire_current_device(bob).is_err());
        assert!(mgr.delete_account_data(bob).is_err());

        // Only Alice's client was ever opened, and transport identity stayed bound to Alice.
        assert_eq!(mgr.clients.lock().unwrap().len(), 1);
        assert_eq!(
            mgr.transport.account_did.read().unwrap().as_deref(),
            Some(alice)
        );

        // Active session calls for Alice pass authorization and execute for the signed-in account.
        assert!(mgr.status(alice).expect("alice status").is_some());
        assert!(mgr
            .current_device_id(alice)
            .expect("alice device id")
            .is_some());
        assert!(!mgr
            .setup_recovery_code(alice)
            .expect("alice recovery code")
            .is_empty());
        assert!(mgr.list_pending_otc(alice).is_ok());
        assert!(mgr.set_witness_endpoint(alice, None).is_ok());
        for (name, res) in [
            ("list_devices", mgr.list_devices(alice).map(|_| ())),
            ("list_read_states", mgr.list_read_states(alice).map(|_| ())),
        ] {
            if let Err(err) = res {
                assert!(
                    !err.contains("Unauthorized") && !err.contains("Not authenticated"),
                    "active session {name} must not fail authorization: {err}"
                );
            }
        }
    }

    #[test]
    fn local_delete_filters_previews_invalidates_cache_persists_across_reload_and_is_group_scoped()
    {
        let tmp = tempfile::tempdir().expect("tempdir");
        let alice = "did:plc:catmoslocaldelalice00001";
        let convo_a = "11111111-1111-4111-8111-111111111111";
        let convo_b = "22222222-2222-4222-8222-222222222222";
        let msg_a1 = "aaaaaaaa-1111-4111-8111-111111111111";
        let msg_a2 = "aaaaaaaa-2222-4222-8222-222222222222";
        let msg_a3 = "aaaaaaaa-3333-4333-8333-333333333333";
        let msg_b1 = "bbbbbbbb-1111-4111-8111-111111111111";

        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        mgr.set_account_did(Some(alice.to_string()));
        let client = mgr.open_or_get_client(alice).expect("open client");

        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&catbird_mls::storage::ConversationRow {
                    conversation_id: convo_a.to_string(),
                    group_id: vec![1, 2, 3, 4],
                    generation: 0,
                    epoch: 1,
                    last_seq: 3,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Group A".to_string()),
                    unread_count: 0,
                    updated_at_ms: 3_000,
                })?;
                tx.upsert_conversation(&catbird_mls::storage::ConversationRow {
                    conversation_id: convo_b.to_string(),
                    group_id: vec![5, 6, 7, 8],
                    generation: 0,
                    epoch: 1,
                    last_seq: 1,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Group B".to_string()),
                    unread_count: 0,
                    updated_at_ms: 1_500,
                })?;
                tx.insert_message(&catbird_mls::storage::MessageRow {
                    message_id: msg_a1.to_string(),
                    conversation_id: convo_a.to_string(),
                    group_id: vec![1, 2, 3, 4],
                    epoch: 1,
                    seq: 1,
                    sender_did: alice.to_string(),
                    sender_device_id: "dev-1".to_string(),
                    plaintext_json: r#"{"version":1,"messageType":"text","text":"first in A"}"#
                        .to_string(),
                    created_at_ms: 1_000,
                    is_own: true,
                })?;
                tx.insert_message(&catbird_mls::storage::MessageRow {
                    message_id: msg_a2.to_string(),
                    conversation_id: convo_a.to_string(),
                    group_id: vec![1, 2, 3, 4],
                    epoch: 1,
                    seq: 2,
                    sender_did: alice.to_string(),
                    sender_device_id: "dev-1".to_string(),
                    plaintext_json: r#"{"version":1,"messageType":"text","text":"second in A"}"#
                        .to_string(),
                    created_at_ms: 2_000,
                    is_own: true,
                })?;
                tx.insert_message(&catbird_mls::storage::MessageRow {
                    message_id: msg_a3.to_string(),
                    conversation_id: convo_a.to_string(),
                    group_id: vec![1, 2, 3, 4],
                    epoch: 1,
                    seq: 3,
                    sender_did: alice.to_string(),
                    sender_device_id: "dev-1".to_string(),
                    plaintext_json: r#"{"version":1,"messageType":"text","text":"latest in A"}"#
                        .to_string(),
                    created_at_ms: 3_000,
                    is_own: true,
                })?;
                tx.insert_message(&catbird_mls::storage::MessageRow {
                    message_id: msg_b1.to_string(),
                    conversation_id: convo_b.to_string(),
                    group_id: vec![5, 6, 7, 8],
                    epoch: 1,
                    seq: 1,
                    sender_did: alice.to_string(),
                    sender_device_id: "dev-1".to_string(),
                    plaintext_json: r#"{"version":1,"messageType":"text","text":"only in B"}"#
                        .to_string(),
                    created_at_ms: 1_500,
                    is_own: true,
                })?;
                Ok(())
            })
            .expect("seed conversations and messages");

        // Prime the conversation summary cache with the initial previews.
        let initial_summaries = mgr
            .list_conversation_summaries(alice, 50)
            .expect("initial summaries");
        let summary_a = initial_summaries
            .iter()
            .find(|s| s.conversation_id == convo_a)
            .expect("summary for group A");
        assert!(summary_a
            .last_message_plaintext_json
            .as_deref()
            .unwrap_or("")
            .contains("latest in A"));
        assert_eq!(summary_a.last_message_seq, Some(3));

        // Cross-group local deletion attempt: targeting msg_a3 under convo_b must NOT affect convo_a.
        mgr.delete_local_message(alice, convo_b, msg_a3)
            .expect("cross-group marker write");
        let msgs_a_after_cross = mgr
            .list_messages(alice, convo_a, None, 50)
            .expect("list_messages A after cross-group delete");
        assert_eq!(msgs_a_after_cross.len(), 3);
        let summaries_after_cross = mgr
            .list_conversation_summaries(alice, 50)
            .expect("summaries after cross-group delete");
        assert!(summaries_after_cross
            .iter()
            .find(|s| s.conversation_id == convo_a)
            .and_then(|s| s.last_message_plaintext_json.as_deref())
            .unwrap_or("")
            .contains("latest in A"));

        // Delete the latest message in Group A (using uppercase UUID to prove canonical matching).
        let epoch_before_delete = mgr.summary_cache_epoch.load(Ordering::Acquire);
        mgr.delete_local_message(alice, convo_a, &msg_a3.to_ascii_uppercase())
            .expect("delete latest in A");
        assert!(
            mgr.summary_cache_epoch.load(Ordering::Acquire) > epoch_before_delete,
            "delete_local_message must invalidate the conversation summary cache"
        );

        // Cached summaries and detailed previews must immediately skip msg_a3 and fall back to
        // msg_a2 (the newest remaining visible message, NOT msg_a1).
        let summaries_after = mgr
            .list_conversation_summaries(alice, 50)
            .expect("summaries after local delete");
        let summary_a_after = summaries_after
            .iter()
            .find(|s| s.conversation_id == convo_a)
            .expect("summary A after delete");
        assert!(summary_a_after
            .last_message_plaintext_json
            .as_deref()
            .unwrap_or("")
            .contains("second in A"));
        assert_eq!(summary_a_after.last_message_seq, Some(2));

        let detailed_after = mgr
            .list_conversations_detailed(alice, 50)
            .expect("detailed after local delete");
        let detailed_a_last = detailed_after
            .iter()
            .find(|(row, _, _, _)| row.conversation_id == convo_a)
            .and_then(|(_, _, _, last)| last.as_ref())
            .expect("detailed A last message");
        assert_eq!(detailed_a_last.message_id, msg_a2);

        // Full reload with a fresh manager instance against the same DB directory must preserve
        // both thread filtering and preview filtering, while leaving Group B untouched.
        let keystore = Arc::clone(&mgr.keystore);
        drop(client);
        drop(mgr);
        let mut reloaded = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        reloaded.keystore = keystore;
        reloaded.set_account_did(Some(alice.to_string()));
        let reloaded_msgs_a = reloaded
            .list_messages(alice, convo_a, None, 50)
            .expect("reloaded list_messages A");
        assert_eq!(reloaded_msgs_a.len(), 2);
        assert!(reloaded_msgs_a.iter().all(|m| m.message_id != msg_a3));
        assert_eq!(reloaded_msgs_a.iter().map(|m| m.seq).max(), Some(2));

        let reloaded_summaries = reloaded
            .list_conversation_summaries(alice, 50)
            .expect("reloaded summaries");
        let reloaded_a = reloaded_summaries
            .iter()
            .find(|s| s.conversation_id == convo_a)
            .expect("reloaded summary A");
        assert!(reloaded_a
            .last_message_plaintext_json
            .as_deref()
            .unwrap_or("")
            .contains("second in A"));
        assert_eq!(reloaded_a.last_message_seq, Some(2));
        let reloaded_b = reloaded_summaries
            .iter()
            .find(|s| s.conversation_id == convo_b)
            .expect("reloaded summary B");
        assert!(reloaded_b
            .last_message_plaintext_json
            .as_deref()
            .unwrap_or("")
            .contains("only in B"));

        // Deleting the remaining messages in Group A leaves its preview empty (`None`).
        reloaded
            .delete_local_message(alice, convo_a, msg_a2)
            .expect("delete second message in A");
        reloaded
            .delete_local_message(alice, convo_a, msg_a1)
            .expect("delete first message in A");
        let empty_preview_summaries = reloaded
            .list_conversation_summaries(alice, 50)
            .expect("summaries after deleting all messages in A");
        let empty_a = empty_preview_summaries
            .iter()
            .find(|s| s.conversation_id == convo_a)
            .expect("summary A when all messages locally deleted");
        assert_eq!(empty_a.last_message_plaintext_json, None);
        assert_eq!(empty_a.last_message_seq, None);
    }

    #[test]
    fn list_messages_refills_past_local_deletions_for_70_messages_and_keeps_preview_visible() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true);
        let alice = "did:plc:catmosrefillalicexxxxxxx";
        let convo_id = "c1111111-1111-4111-8111-111111111111";
        mgr.set_account_did(Some(alice.to_string()));
        let client = mgr.open_or_get_client(alice).expect("open client");

        let msg_ids: Vec<String> = (1..=70)
            .map(|seq| format!("00000000-0000-4000-8000-{seq:012}"))
            .collect();

        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&catbird_mls::storage::ConversationRow {
                    conversation_id: convo_id.to_string(),
                    group_id: vec![0x42; 16],
                    generation: 0,
                    epoch: 1,
                    last_seq: 70,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Refill Room".to_string()),
                    unread_count: 0,
                    updated_at_ms: 70_000,
                })?;
                for (idx, mid) in msg_ids.iter().enumerate() {
                    let seq = (idx + 1) as i64;
                    tx.insert_message(&catbird_mls::storage::MessageRow {
                        message_id: mid.clone(),
                        conversation_id: convo_id.to_string(),
                        group_id: vec![0x42; 16],
                        epoch: 1,
                        seq,
                        sender_did: alice.to_string(),
                        sender_device_id: "dev-1".to_string(),
                        plaintext_json: crate::chat_payload::encode_user_text_payload_json(
                            &format!("message #{seq}"),
                        ),
                        created_at_ms: seq * 1_000,
                        is_own: true,
                    })?;
                }
                Ok(())
            })
            .expect("seed 70 messages");

        // Locally delete message #54 (inside the latest 50 rows: 21..=70).
        let deleted_mid = &msg_ids[53];
        mgr.delete_local_message(alice, convo_id, deleted_mid)
            .expect("delete message #54 locally");

        // Page 1 must refill to a full 50 visible rows (70..=55, 53..=20) so `hasMore` stays true.
        let page1 = mgr
            .list_messages(alice, convo_id, None, 50)
            .expect("page 1 after local delete");
        assert_eq!(page1.len(), 50);
        assert!(page1.iter().all(|m| m.message_id != *deleted_mid));
        assert_eq!(page1.iter().map(|m| m.seq).max(), Some(70));
        assert_eq!(page1.iter().map(|m| m.seq).min(), Some(20));

        // Page 2 using before_seq=20 must reach the remaining 19 older messages (19..=1).
        let page2 = mgr
            .list_messages(alice, convo_id, Some(20), 50)
            .expect("page 2 after refill");
        assert_eq!(page2.len(), 19);
        assert_eq!(page2.iter().map(|m| m.seq).max(), Some(19));
        assert_eq!(page2.iter().map(|m| m.seq).min(), Some(1));

        // Deleting seq 70 locally + editing seq 69 at seq 71 must keep preview on edited seq 69.
        mgr.delete_local_message(alice, convo_id, &msg_ids[69])
            .expect("delete message #70 locally");
        let edit_json = crate::chat_payload::canonical_edit_payload_json(
            &msg_ids[68],
            Some(69),
            "edited message #69",
        )
        .expect("canonical edit");
        client
            .db()
            .write_tx(|tx| {
                tx.insert_message(&catbird_mls::storage::MessageRow {
                    message_id: "00000000-0000-4000-8000-000000000071".to_string(),
                    conversation_id: convo_id.to_string(),
                    group_id: vec![0x42; 16],
                    epoch: 1,
                    seq: 71,
                    sender_did: alice.to_string(),
                    sender_device_id: "dev-1".to_string(),
                    plaintext_json: edit_json,
                    created_at_ms: 71_000,
                    is_own: true,
                })?;
                Ok(())
            })
            .expect("insert edit control at seq 71");
        mgr.invalidate_conversation_summary_cache();

        let summaries = mgr
            .list_conversation_summaries(alice, 50)
            .expect("summaries after local delete + edit");
        let summary = summaries
            .iter()
            .find(|s| s.conversation_id == convo_id)
            .expect("summary for refill room");
        assert!(summary
            .last_message_plaintext_json
            .as_deref()
            .unwrap_or("")
            .contains("edited message #69"));
        assert_eq!(summary.last_message_seq, Some(69));
    }
}
