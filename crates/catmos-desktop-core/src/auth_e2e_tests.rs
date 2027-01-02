//! Signs the desktop auth module in against real servers: Petrel's Swift
//! example authorization server and client assertion backend, run locally.
//!
//! Opt-in, like Petrel's own end-to-end tests: set
//! `PETREL_E2E_SERVER_BIN_DIR` to the directory holding
//! `petrel-oauth-server-example` and `petrel-cab-server`. Without it the test
//! reports that it was skipped.

use std::future::{Future, ready};
use std::net::IpAddr;
use std::sync::Arc;

use catbird_mls::client::PlatformHttpRequest;
use petrel::identity::{
    DnsError, DnsResolver, HandleLookup, HandleStrategy, IdentityError, IdentityOptions,
    IdentityResolver,
};
use petrel::net::{ReqwestTransport, SharedTransport};
use petrel::oauth::{ClientAuth, OAuthConfig, OAuthIdentityAdapter};
use petrel::rt::BoxFuture;
use petrel::storage::{MemorySecretStore, SessionStore};
use petrel_core::{Did, Handle};
use petrel_e2e::{
    CAB_CLIENT_ID, CAB_REDIRECT, CabClient, DEMO_DID, DEMO_HANDLE, DEMO_SCOPE, ExampleServer,
    FakePlc, ServerBins, headless_approve,
};

use super::{DesktopAuth, SessionSigner};
use crate::mls::AccountAuth;

#[derive(Clone, Copy)]
struct NoDns;

impl DnsResolver for NoDns {
    fn txt(&self, _name: &str) -> impl Future<Output = Result<Vec<String>, DnsError>> + Send {
        ready(Err(DnsError::Lookup("no DNS in this test".into())))
    }

    fn lookup_ip(&self, _host: &str) -> impl Future<Output = Result<Vec<IpAddr>, DnsError>> + Send {
        ready(Err(DnsError::Lookup("no DNS in this test".into())))
    }
}

struct DemoHandleLookup;

impl HandleLookup for DemoHandleLookup {
    fn lookup<'a>(
        &'a self,
        handle: &'a Handle,
    ) -> BoxFuture<'a, Result<Option<Did>, IdentityError>> {
        Box::pin(async move {
            Ok((handle.as_str() == DEMO_HANDLE).then(|| DEMO_DID.parse().expect("demo DID")))
        })
    }
}

fn desktop_auth(store: SessionStore, plc: &url::Url, cab: &url::Url) -> Arc<DesktopAuth> {
    let transport: SharedTransport =
        Arc::new(ReqwestTransport::with_dns(NoDns).expect("transport"));
    let options = IdentityOptions {
        plc_directory: plc.clone(),
        handle_strategy: HandleStrategy::Custom {
            lookup: Arc::new(DemoHandleLookup),
            fallback_to_direct: false,
        },
        allow_development_identifiers: true,
        ..IdentityOptions::default()
    };
    let resolver = IdentityResolver::new(Arc::clone(&transport), NoDns, options);
    let redirect: url::Url = CAB_REDIRECT.parse().unwrap();
    let config = OAuthConfig::new(
        CAB_CLIENT_ID,
        redirect.clone(),
        DEMO_SCOPE,
        ClientAuth::Cab {
            backend_url: cab.clone(),
            client_id: CAB_CLIENT_ID.to_owned(),
        },
    )
    .expect("OAuth configuration")
    .with_loopback_development();
    Arc::new(
        DesktopAuth::assemble(
            transport,
            Arc::new(OAuthIdentityAdapter::new(resolver).with_loopback_development()),
            store,
            config,
            CAB_CLIENT_ID.to_owned(),
            redirect,
            None,
            true,
        )
        .expect("assemble desktop auth"),
    )
}

impl DesktopAuth {
    // Mark the account as active through bind_chat_session without storing any credentials.
    pub(crate) fn for_worker_test(did: &str) -> (Arc<Self>, super::SignedIn) {
        let store = SessionStore::new(Arc::new(MemorySecretStore::new()), "worker").unwrap();
        let local = "http://127.0.0.1:1".parse().unwrap();
        let signed_in = super::SignedIn {
            did: did.into(),
            handle: "fixture.test".into(),
            pds: "https://pds.catmos.test".into(),
            granted_scopes: vec![],
            approving_member_did: None,
        };
        (desktop_auth(store, &local, &local), signed_in)
    }
}

#[tokio::test]
async fn restoring_a_group_session_preserves_its_approving_member() {
    let member = "did:plc:bbbbbbbbbbbbbbbbbbbbbbbb";
    let record: petrel::oauth::SessionRecord = serde_json::from_value(serde_json::json!({
        "account": {
            "did": DEMO_DID, "handle": DEMO_HANDLE, "pds": "https://pds.example.test",
            "authorization_server": {"issuer": "https://as.example.test"},
        },
        "session": {
            "did": DEMO_DID, "member": member, "scope": "atproto",
            "access_token": "fixture", "refresh_token": "fixture",
            "created_at": 1000, "expires_in": 900
        },
        "dpop_key_id": "key-fixture", "dpop_jkt": "thumbprint-fixture"
    }))
    .unwrap();
    let store = SessionStore::new(Arc::new(MemorySecretStore::new()), "desktop-group").unwrap();
    store.save_session(&record).await.unwrap();
    store.save_current_did(&record.account.did).await.unwrap();
    let local = "http://127.0.0.1:1".parse().unwrap();
    let auth = desktop_auth(store, &local, &local);
    let signed_in = auth.restore().await.unwrap().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = Arc::new(crate::mls::DesktopMlsManager::new_for_testing(
        tmp.path().to_owned(),
        true,
    ));
    let engine = crate::service::DesktopEngine::new_with_manager_for_testing(
        tmp.path().to_owned(),
        Arc::new(crate::service::SystemBrowserOpener),
        mgr.clone(),
        DEMO_DID.into(),
    );
    let personal = super::SignedIn {
        did: member.into(),
        approving_member_did: None,
        ..signed_in.clone()
    };
    mgr.set_opted_in(member, true).unwrap();
    engine.bind_chat_session(&auth, &personal).await;
    assert_eq!(mgr.transport().pds_endpoint(), personal.pds);
    assert_eq!(
        mgr.open_attempts(),
        0,
        "restoring a session must not wait for MLS sync"
    );

    engine.bind_chat_session(&auth, &signed_in).await;
    assert_eq!(mgr.transport().pds_endpoint(), "");
    assert_eq!(
        mgr.open_attempts(),
        0,
        "the group must not open its own MLS state"
    );
    let response: crate::types::AuthResponse = signed_in.into();
    assert_eq!(response.did, DEMO_DID);
    assert_eq!(response.approving_member_did.as_deref(), Some(member));
    assert!(auth.stored_session_for(member).await.unwrap().is_none());
    assert_eq!(
        auth.stored_session_for(DEMO_DID)
            .await
            .unwrap()
            .unwrap()
            .approving_member_did
            .as_deref(),
        Some(member)
    );
}

#[tokio::test]
async fn desktop_sign_in_through_a_client_assertion_backend() {
    let Some(bins) = ServerBins::from_env() else {
        return;
    };
    let registration = CabClient::generate();
    let issuer = ExampleServer::spawn(&bins, &[registration.metadata()])
        .await
        .expect("start the Swift authorization server");
    // The backend demands a DPoP nonce, so every assertion takes the retry.
    let cab = registration
        .spawn(&bins, issuer.origin(), true, &[])
        .await
        .expect("start the Swift client assertion backend");
    let plc = FakePlc::start(DEMO_DID, issuer.origin())
        .await
        .expect("start the PLC stand-in");

    let store =
        SessionStore::new(Arc::new(MemorySecretStore::new()), "catmos-desktop-e2e").unwrap();
    let auth = desktop_auth(store.clone(), plc.origin(), cab.origin());
    assert!(auth.restore().await.unwrap().is_none());

    // Sign in. The listener port rides in `state`, as the hosted callback
    // page expects, and the listener accepts only that state.
    let flow = auth.begin_login(DEMO_HANDLE, 49152).await.unwrap();
    assert!(flow.state.starts_with("49152."));
    let callback = headless_approve(issuer.origin(), &flow.authorize_url)
        .await
        .expect("approve the sign-in on the Swift server");
    let query = callback.query().expect("callback query").to_owned();
    assert_eq!(
        crate::service::classify_callback_query(&query, &flow.state),
        crate::service::CallbackQuery::Answer { denied: false }
    );
    let signed_in = auth.finish_login(&query).await.unwrap();
    assert_eq!(signed_in.did, DEMO_DID);
    assert_eq!(signed_in.approving_member_did, None);
    assert_eq!(signed_in.handle, DEMO_HANDLE);
    assert_eq!(
        signed_in.pds,
        issuer.origin().as_str().trim_end_matches('/')
    );
    assert_eq!(signed_in.granted_scopes, ["atproto", "transition:generic"]);
    // A callback cannot be replayed.
    assert!(auth.finish_login(&query).await.is_err());

    // The MLS transport's signer reaches the account's server with the
    // DPoP-bound session and hands back what the server said.
    let signer = SessionSigner::new(Arc::clone(&auth), signed_in.did.clone());
    let get = |nsid: &str| PlatformHttpRequest {
        method: "GET".into(),
        url: format!("{}/xrpc/{nsid}", signed_in.pds),
        headers: vec![],
        body: None,
    };
    let response = signer
        .pds_exchange(&get("com.atproto.server.getSession"))
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["did"], DEMO_DID);
    // An error from the server arrives with its status, not as a failure.
    let missing = signer
        .pds_exchange(&get("com.example.notImplemented"))
        .await
        .unwrap();
    assert!(missing.status >= 400, "status {}", missing.status);

    // After a restart the stored session is found without the network.
    let restarted = desktop_auth(store, plc.origin(), cab.origin());
    let restored = restarted.restore().await.unwrap().expect("stored session");
    assert_eq!(restored.did, DEMO_DID);
    let after_restart = SessionSigner::new(Arc::clone(&restarted), restored.did.clone())
        .pds_exchange(&get("com.atproto.server.getSession"))
        .await
        .unwrap();
    assert_eq!(after_restart.status, 200);

    // Signing out revokes the grant and forgets the account.
    restarted.logout(DEMO_DID).await.unwrap();
    assert!(restarted.restore().await.unwrap().is_none());
    assert!(restarted.pds_client(DEMO_DID).is_err());
}

#[tokio::test]
async fn binding_an_unenrolled_account_stops_the_previous_workers() {
    let previous = "did:plc:bbbbbbbbbbbbbbbbbbbbbbbb";
    let next = "did:plc:cccccccccccccccccccccccc";
    let tmp = tempfile::tempdir().unwrap();
    let manager = Arc::new(crate::DesktopMlsManager::new_for_testing(
        tmp.path().to_owned(),
        true,
    ));
    manager.set_opted_in(previous, true).unwrap();
    assert!(!manager.is_opted_in(next));
    let engine = crate::DesktopEngine::new_with_manager_for_testing(
        tmp.path().to_owned(),
        Arc::new(crate::SystemBrowserOpener),
        manager.clone(),
        previous.into(),
    );
    let (auth, previous_session) = DesktopAuth::for_worker_test(previous);
    engine.bind_chat_session(&auth, &previous_session).await;
    let old_backup = engine
        .kp_monitor
        .lock()
        .await
        .as_ref()
        .unwrap()
        .abort_handle();
    let old_sync = engine
        .sync_loop
        .lock()
        .await
        .as_ref()
        .unwrap()
        .abort_handle();
    assert!(!old_backup.is_finished());
    assert!(!old_sync.is_finished());

    // Before either initial timer, the new account has no local chat opt-in.
    // A subsequent login must not leave the old account's timers running.
    let next_session = super::SignedIn {
        did: next.into(),
        handle: "next.test".into(),
        ..previous_session
    };
    engine.bind_chat_session(&auth, &next_session).await;
    assert_eq!(engine.current_did().as_deref(), Some(next));
    let backup = engine.kp_monitor.lock().await.as_ref().map(|t| t.id());
    let sync = engine.sync_loop.lock().await.as_ref().map(|t| t.id());
    let backup_active = backup == Some(old_backup.id()) && !old_backup.is_finished();
    let sync_active = sync == Some(old_sync.id()) && !old_sync.is_finished();
    let opens = manager.open_attempts();
    println!("workers retained_backup={backup_active} retained_sync={sync_active} opens={opens}");
    // Stop any retained work before asserting, even if this regression fires.
    for slot in [&engine.kp_monitor, &engine.sync_loop] {
        if let Some(task) = slot.lock().await.take() {
            task.abort();
            let _ = task.await;
        }
    }
    assert_eq!(opens, 0);
    assert!(
        backup.is_none() && sync.is_none(),
        "previous account workers still installed"
    );
    tokio::task::yield_now().await;
    assert!(old_backup.is_finished() && old_sync.is_finished());
}
