use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};
use tauri_plugin_shell::ShellExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::auth::{AuthFailure, DesktopAuth, SessionSigner, SignedIn};
use crate::commands::blocking::{run_blocking_raw, with_mls_actionable};
use crate::commands::{
    log_catmos, purge_diagnostic_logs, require_authenticated_did, require_optional_session_did,
    start_kp_monitor, start_sync_loop, stop_background_tasks_and_subscriptions,
};
use crate::recovery::actionable_error;
use crate::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub granted_scopes: Vec<String>,
}

const SAVED_SESSION_CREDENTIAL_KEYS: [&str; 3] = ["session_id", "user_did", "chat_dpop_jkt"];

trait SessionCredentialStore {
    fn delete_credential(&self, service: &str, key: &str);
}

struct NativeSessionCredentialStore;

impl SessionCredentialStore for NativeSessionCredentialStore {
    fn delete_credential(&self, service: &str, key: &str) {
        if let Ok(entry) = crate::native_keyring::entry(service, key) {
            let _ = entry.delete_credential();
        }
    }
}

fn clear_saved_session_credentials_in(store: &dyn SessionCredentialStore) {
    for key in SAVED_SESSION_CREDENTIAL_KEYS {
        store.delete_credential("catmos", key);
    }
}

const CALLBACK_PAGE_SIGNED_IN: &str = r#"<!DOCTYPE html><html><body style="font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#1a1a2e;color:#e0e0e0"><div style="text-align:center"><h1>Almost there</h1><p>You can close this tab and return to Catbird Chat.</p></div></body></html>"#;
const CALLBACK_PAGE_CANCELLED: &str = r#"<!DOCTYPE html><html><body style="font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#1a1a2e;color:#e0e0e0"><div style="text-align:center"><h1>Sign-in cancelled</h1><p>You can close this tab and return to Catbird Chat.</p></div></body></html>"#;

/// What the callback listener makes of one request line's query string.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CallbackQuery {
    /// Not an answer to this sign-in: keep listening.
    Ignore,
    /// The authorization server's answer, to hand to the OAuth client.
    Answer { denied: bool },
}

/// Accepts only a callback that names this sign-in's `state`. Anything else
/// on the loopback port (another local process, a stale tab) is ignored, so
/// it cannot end the wait.
pub(crate) fn classify_callback_query(query: &str, expected_state: &str) -> CallbackQuery {
    let mut state_matches = false;
    let mut has_code = false;
    let mut has_error = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" => state_matches = value == expected_state,
            "code" => has_code = !value.is_empty(),
            "error" => has_error = !value.is_empty(),
            _ => {}
        }
    }
    if !state_matches || !(has_code || has_error) {
        return CallbackQuery::Ignore;
    }
    CallbackQuery::Answer { denied: has_error }
}

/// Waits for the browser to deliver the authorization server's answer and
/// returns its query string unchanged.
async fn wait_for_callback(listener: TcpListener, expected_state: &str) -> Result<String, String> {
    const MAX_REQUEST_SIZE: usize = 8192;

    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("Accept failed: {}", e))?;

        let mut buf = vec![0u8; MAX_REQUEST_SIZE];
        let mut total = 0;
        let complete = loop {
            if total >= MAX_REQUEST_SIZE {
                break false;
            }
            match stream.read(&mut buf[total..]).await {
                Ok(0) | Err(_) => break false,
                Ok(n) => total += n,
            }
            if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                break true;
            }
        };

        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        let answer = if complete && req.parse(&buf[..total]).is_ok() {
            req.path
                .and_then(|path| path.split_once('?'))
                .filter(|(route, _)| *route == "/callback")
                .map(|(_, query)| {
                    (
                        query.to_string(),
                        classify_callback_query(query, expected_state),
                    )
                })
        } else {
            None
        };

        let Some((query, CallbackQuery::Answer { denied })) = answer else {
            let not_found =
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(not_found.as_bytes()).await;
            let _ = stream.flush().await;
            continue;
        };

        let html = if denied {
            CALLBACK_PAGE_CANCELLED
        } else {
            CALLBACK_PAGE_SIGNED_IN
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
        return Ok(query);
    }
}

/// Opens the account's sign-in page in the browser and finishes the flow in
/// the background. The UI hears the result as `oauth-signed-in` or
/// `oauth-error`. Starting another sign-in, [`cancel_login`] or [`logout`]
/// makes this flow stale: it then stops waiting, emits nothing and never
/// activates its account, even if the browser tab is still completed.
#[tauri::command]
pub async fn start_login(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    identifier: String,
) -> Result<(), String> {
    let auth = state.auth().map_err(actionable_error)?;

    let generation = {
        let _gate = state.login_gate.lock().await;
        state.invalidate_pending_login()
    };
    let mut current = state.login_generation.subscribe();

    let bind_port = auth.fixed_callback_port().unwrap_or(0);
    let listener = bind_callback_listener(bind_port).await?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to get port: {}", e))?
        .port();

    let flow = auth
        .begin_login(&identifier, port)
        .await
        .map_err(actionable_error)?;

    #[allow(deprecated)]
    {
        if let Err(e) = app.shell().open(flow.authorize_url.as_str(), None) {
            auth.cancel_login(&flow.state).await;
            return Err(e.to_string());
        }
    }

    let app_handle = app.clone();
    tokio::spawn(async move {
        let waited = tokio::select! {
            waited = tokio::time::timeout(
                std::time::Duration::from_secs(300),
                wait_for_callback(listener, &flow.state),
            ) => waited,
            () = async { let _ = current.wait_for(|latest| *latest != generation).await; } => {
                auth.cancel_login(&flow.state).await;
                return;
            }
        };
        let is_current =
            |current: &tokio::sync::watch::Receiver<u64>| *current.borrow() == generation;
        let state = app_handle.state::<AppState>();
        // One flow at a time from here: a flow that is still current exchanges
        // its code and, if it became stale meanwhile, clears its session before
        // a replacement flow can store one for the same account.
        let _completion = state.login_completion.lock().await;
        let outcome = match waited {
            Ok(Ok(query)) if is_current(&current) => auth.finish_login(&query).await,
            Ok(Ok(_)) => {
                auth.cancel_login(&flow.state).await;
                return;
            }
            Ok(Err(e)) => {
                auth.cancel_login(&flow.state).await;
                Err(e)
            }
            Err(_) => {
                auth.cancel_login(&flow.state).await;
                Err("Login timed out".to_string())
            }
        };
        let _gate = state.login_gate.lock().await;
        if !is_current(&current) {
            // Cancelled while the authorization was being completed: drop the
            // session it just stored rather than leave it for the next launch.
            if let Ok(signed_in) = &outcome {
                if let Err(e) = auth.logout(&signed_in.did).await {
                    log_catmos!("A cancelled sign-in could not clear its session: {}", e);
                }
            }
            return;
        }
        match outcome {
            Ok(signed_in) => {
                let response = activate_session(&state, &auth, signed_in).await;
                let _ = app_handle.emit("oauth-signed-in", &response);
            }
            Err(e) => {
                log_catmos!("OAuth sign-in error: {}", e);
                let _ = app_handle.emit("oauth-error", &actionable_error(e));
            }
        }
    });

    Ok(())
}

/// Binds the loopback callback listener. A fixed port can still be held for a
/// moment by the sign-in this one replaced, which releases it as soon as it
/// sees that it is stale.
async fn bind_callback_listener(port: u16) -> Result<TcpListener, String> {
    let mut attempts = 0;
    loop {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(e) if port != 0 && e.kind() == std::io::ErrorKind::AddrInUse && attempts < 20 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => return Err(format!("Failed to bind callback server: {}", e)),
        }
    }
}

/// Abandons the pending desktop sign-in, if any. A browser tab that is still
/// completed afterwards signs no one in.
#[tauri::command]
pub async fn cancel_login(state: State<'_, AppState>) -> Result<(), String> {
    let _gate = state.login_gate.lock().await;
    state.invalidate_pending_login();
    Ok(())
}

/// Binds the app to a signed-in account: the transport signs with its
/// session, and background sync starts if the account has opted in.
async fn activate_session(
    state: &AppState,
    auth: &Arc<DesktopAuth>,
    signed_in: SignedIn,
) -> AuthResponse {
    state.set_session_did(signed_in.did.clone());
    state
        .mls_manager
        .set_account_did(Some(signed_in.did.clone()));
    state.mls_manager.set_account_auth(Some((
        signed_in.pds.clone(),
        Arc::new(SessionSigner::new(Arc::clone(auth), signed_in.did.clone())),
    )));

    // ctl #2: Chat/Spaces is strictly OFF by default on fresh sign-ins.
    if state.mls_manager.is_opted_in(&signed_in.did) {
        let mgr = state.mls_manager.clone();
        let did_for_sync = signed_in.did.clone();
        let _ = run_blocking_raw(move || {
            if let Err(e) = mgr.sync(&did_for_sync) {
                log_catmos!("Initial unified MLS sync warning: {}", e);
            }
        })
        .await;
        start_kp_monitor(state, signed_in.did.clone()).await;
        start_sync_loop(state, signed_in.did.clone()).await;
    }

    if let Ok(entry) = crate::native_keyring::entry("catmos", "user_did") {
        let _ = entry.set_password(&signed_in.did);
    }

    AuthResponse {
        did: signed_in.did,
        handle: signed_in.handle,
        display_name: None,
        avatar: None,
        granted_scopes: signed_in.granted_scopes,
    }
}

fn clear_in_memory_session_state(state: &AppState) {
    state.mls_manager.set_account_did(None);
    state.mls_manager.set_account_auth(None);
    state.clear_session_auth();
}

fn sign_out_locally_with_store(state: &AppState, credential_store: &dyn SessionCredentialStore) {
    clear_in_memory_session_state(state);
    clear_saved_session_credentials_in(credential_store);
}

fn sign_out_locally(state: &AppState) {
    sign_out_locally_with_store(state, &NativeSessionCredentialStore);
}

#[tauri::command]
pub async fn try_restore_session(
    state: State<'_, AppState>,
) -> Result<Option<AuthResponse>, String> {
    // A session id from the gateway this app used to sign in through is of
    // no use to the direct client. Dropping it means one more sign-in.
    if let Ok(entry) = crate::native_keyring::entry("catmos", "session_id") {
        let _ = entry.delete_credential();
    }

    let auth = state.auth().map_err(actionable_error)?;
    match auth.restore().await {
        Ok(Some(signed_in)) => {
            log_catmos!("Restoring saved desktop session");
            let response = activate_session(&state, &auth, signed_in).await;
            log_catmos!("Desktop session restored");
            Ok(Some(response))
        }
        Ok(None) => Ok(None),
        Err(AuthFailure::SignedOut(reason)) => {
            log_catmos!(
                "Stored session is no longer usable; clearing saved login: {}",
                reason
            );
            sign_out_locally(&state);
            Ok(None)
        }
        Err(AuthFailure::Retryable(reason)) => {
            log_catmos!(
                "Stored session could not be restored yet; keeping saved login: {}",
                reason
            );
            Err(actionable_error(reason))
        }
    }
}

#[tauri::command]
pub async fn logout(state: State<'_, AppState>) -> Result<(), String> {
    {
        let _gate = state.login_gate.lock().await;
        state.invalidate_pending_login();
    }
    stop_background_tasks_and_subscriptions(&state).await;
    if let Ok(did) = require_authenticated_did(&state) {
        let mgr = state.mls_manager.clone();
        let did_for_wipe = did.clone();
        let _ = run_blocking_raw(move || {
            let _ = mgr.sign_out_and_wipe(&did_for_wipe);
        })
        .await;
        if let Ok(auth) = state.auth() {
            if let Err(e) = auth.logout(&did).await {
                log_catmos!("Sign-out could not clear the saved session: {}", e);
            }
        }
    }
    sign_out_locally(&state);
    purge_diagnostic_logs();
    Ok(())
}

#[tauri::command]
pub async fn retire_current_device(
    state: State<'_, AppState>,
    did: Option<String>,
) -> Result<(), String> {
    let target_did = require_optional_session_did(&state, did.as_deref())?;
    if !state.mls_manager.is_opted_in(&target_did) {
        return Ok(());
    }
    with_mls_actionable(&state, move |mgr| mgr.retire_current_device(&target_did)).await
}

/// Fail-closed account deletion (`D-3`): executes remote Space/PDS/DS deletion FIRST.
/// If any remote delete fails, returns `Err` BEFORE tearing down background tasks,
/// session credentials, OS keyring entries, or local encrypted SQLite state.
#[tauri::command]
pub async fn delete_account_data(
    state: State<'_, AppState>,
    did: Option<String>,
) -> Result<(), String> {
    let target_did = require_optional_session_did(&state, did.as_deref())?;
    if state.mls_manager.is_opted_in(&target_did) {
        let did_for_delete = target_did.clone();
        with_mls_actionable(&state, move |mgr| mgr.delete_account_data(&did_for_delete)).await?;
    }

    stop_background_tasks_and_subscriptions(&state).await;
    if let Ok(auth) = state.auth() {
        if let Err(e) = auth.logout(&target_did).await {
            log_catmos!("Account deletion could not clear the saved session: {}", e);
        }
    }
    sign_out_locally(&state);
    purge_diagnostic_logs();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{classify_callback_query, wait_for_callback, CallbackQuery};

    #[test]
    fn callback_listener_accepts_only_this_sign_ins_state() {
        let state = "49152.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert_eq!(
            classify_callback_query(
                &format!("code=abc&state={state}&iss=https%3A%2F%2Fas"),
                state
            ),
            CallbackQuery::Answer { denied: false }
        );
        assert_eq!(
            classify_callback_query(&format!("error=access_denied&state={state}"), state),
            CallbackQuery::Answer { denied: true }
        );
        assert_eq!(
            classify_callback_query("code=abc&state=49152.someone-elses", state),
            CallbackQuery::Ignore
        );
        assert_eq!(
            classify_callback_query(&format!("state={state}"), state),
            CallbackQuery::Ignore
        );
        assert_eq!(
            classify_callback_query("code=abc", state),
            CallbackQuery::Ignore
        );
    }

    #[tokio::test]
    async fn callback_listener_ignores_strangers_and_returns_the_query_unchanged() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        let state = "49152.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let waiting = tokio::spawn(async move { wait_for_callback(listener, state).await });

        async fn get(addr: std::net::SocketAddr, path: &str) -> String {
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).await.unwrap();
            response
        }

        assert!(get(addr, "/favicon.ico").await.starts_with("HTTP/1.1 404"));
        assert!(get(addr, "/callback?code=forged&state=1.forged")
            .await
            .starts_with("HTTP/1.1 404"));
        let query = format!("code=real&state={state}&iss=https%3A%2F%2Fas.example");
        assert!(get(addr, &format!("/callback?{query}"))
            .await
            .starts_with("HTTP/1.1 200"));
        assert_eq!(waiting.await.unwrap(), Ok(query));
    }
}

#[cfg(test)]
mod login_flow_tests {
    use super::bind_callback_listener;

    #[tokio::test]
    async fn a_fixed_callback_port_is_rebound_once_the_stale_flow_releases_it() {
        let held = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = held.local_addr().unwrap().port();
        let release = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            drop(held);
        });
        let rebound = bind_callback_listener(port).await.unwrap();
        assert_eq!(rebound.local_addr().unwrap().port(), port);
        release.await.unwrap();
    }

    #[tokio::test]
    async fn a_stale_flow_sees_its_generation_end() {
        let (generation, _) = tokio::sync::watch::channel(0u64);
        let started = *generation.borrow();
        let mut current = generation.subscribe();
        generation.send_modify(|g| *g += 1);
        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            current.wait_for(|latest| *latest != started),
        )
        .await;
        assert!(matches!(ended, Ok(Ok(_))));
    }
}

#[cfg(test)]
mod session_did_binding_tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::{sign_out_locally_with_store, SessionCredentialStore};
    use crate::commands::{require_optional_session_did, require_session_did};
    use crate::mls::TauriMlsManager;
    use crate::AppState;

    struct DisposableSessionCredentialStore {
        entries: RefCell<HashMap<(String, String), String>>,
        deleted: RefCell<Vec<(String, String)>>,
    }

    impl DisposableSessionCredentialStore {
        fn with_entries(entries: &[(&str, &str, &str)]) -> Self {
            let map = entries
                .iter()
                .map(|(service, key, value)| {
                    (
                        ((*service).to_string(), (*key).to_string()),
                        (*value).to_string(),
                    )
                })
                .collect();
            Self {
                entries: RefCell::new(map),
                deleted: RefCell::new(Vec::new()),
            }
        }

        fn contains(&self, service: &str, key: &str) -> bool {
            self.entries
                .borrow()
                .contains_key(&(service.to_string(), key.to_string()))
        }

        fn deleted_keys(&self) -> Vec<(String, String)> {
            self.deleted.borrow().clone()
        }
    }

    impl SessionCredentialStore for DisposableSessionCredentialStore {
        fn delete_credential(&self, service: &str, key: &str) {
            let entry_key = (service.to_string(), key.to_string());
            self.entries.borrow_mut().remove(&entry_key);
            self.deleted.borrow_mut().push(entry_key);
        }
    }

    #[test]
    fn require_session_did_rejects_unauthenticated_and_mismatched_dids_without_keyring_fallback() {
        let native_calls_before = crate::native_keyring::call_count();
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = Arc::new(
            TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true)
                .with_session_did_binding(),
        );
        let state = AppState::new_for_testing(tmp.path().to_path_buf(), mgr);

        let alice_mixed = "did:web:Alice.Example";
        let alice_norm = "did:web:alice.example";
        let bob = "did:plc:catmoscmdbob000000000001";

        // No active in-memory session -> must reject without falling back to OS keyring.
        assert_eq!(
            require_session_did(&state, alice_mixed).unwrap_err(),
            "Not authenticated"
        );
        assert_eq!(
            require_optional_session_did(&state, None).unwrap_err(),
            "Not authenticated"
        );
        assert_eq!(
            require_optional_session_did(&state, Some(alice_mixed)).unwrap_err(),
            "Not authenticated"
        );

        // Activate Alice's session.
        state.set_session_did(alice_mixed.to_string());

        // Matching DID (including did:web case normalization) succeeds.
        assert_eq!(
            require_session_did(&state, "did:web:ALICE.EXAMPLE").unwrap(),
            alice_norm
        );
        assert_eq!(
            require_optional_session_did(&state, None).unwrap(),
            alice_norm
        );
        assert_eq!(
            require_optional_session_did(&state, Some("   ")).unwrap(),
            alice_norm
        );
        assert_eq!(
            require_optional_session_did(&state, Some("did:web:ALICE.EXAMPLE")).unwrap(),
            alice_norm
        );

        // Mismatched or blank/invalid DIDs are rejected.
        let mismatch = require_session_did(&state, bob).unwrap_err();
        assert!(mismatch.contains("Unauthorized"), "unexpected: {mismatch}");
        assert!(require_session_did(&state, "   ").is_err());

        let opt_mismatch = require_optional_session_did(&state, Some(bob)).unwrap_err();
        assert!(
            opt_mismatch.contains("Unauthorized"),
            "unexpected: {opt_mismatch}"
        );
        assert_eq!(
            crate::native_keyring::call_count(),
            native_calls_before,
            "session DID checks must not touch the native credential store"
        );
    }

    #[test]
    fn sign_out_locally_clears_session_did_and_cached_mls_clients() {
        let native_calls_before = crate::native_keyring::call_count();
        let tmp = tempfile::tempdir().expect("tempdir");
        let mgr = Arc::new(
            TauriMlsManager::new_for_testing(tmp.path().to_path_buf(), true)
                .with_session_did_binding(),
        );
        let state = AppState::new_for_testing(tmp.path().to_path_buf(), Arc::clone(&mgr));
        let alice = "did:plc:catmossignoutalice000001";
        let store = DisposableSessionCredentialStore::with_entries(&[
            ("catmos", "session_id", "sess-1"),
            ("catmos", "user_did", alice),
            ("catmos", "chat_dpop_jkt", "jkt-1"),
            ("catmos", "unrelated_key", "keep-me"),
        ]);

        state.set_session_did(alice.to_string());
        mgr.set_account_did(Some(alice.to_string()));
        mgr.open_or_get_client(alice)
            .expect("open active session client");
        assert_eq!(mgr.cached_client_count(), 1);

        sign_out_locally_with_store(&state, &store);

        assert_eq!(state.current_did(), None);
        assert_eq!(mgr.cached_client_count(), 0);
        assert_eq!(
            require_session_did(&state, alice).unwrap_err(),
            "Not authenticated"
        );
        let err = mgr
            .open_or_get_client(alice)
            .err()
            .expect("signed-out manager must reject open_or_get_client");
        assert!(err.contains("Not authenticated"), "unexpected: {err}");
        assert!(!store.contains("catmos", "session_id"));
        assert!(!store.contains("catmos", "user_did"));
        assert!(!store.contains("catmos", "chat_dpop_jkt"));
        assert!(store.contains("catmos", "unrelated_key"));
        assert_eq!(
            store.deleted_keys(),
            vec![
                ("catmos".to_string(), "session_id".to_string()),
                ("catmos".to_string(), "user_did".to_string()),
                ("catmos".to_string(), "chat_dpop_jkt".to_string()),
            ]
        );
        assert_eq!(
            crate::native_keyring::call_count(),
            native_calls_before,
            "unit test must not touch the native credential store"
        );
    }
}
