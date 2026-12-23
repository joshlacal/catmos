//! Bluesky profile cache keyed by normalized DID.

use std::collections::{HashMap, HashSet};

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::ProfileView;
use gpui::{App, Context};

use super::AppStores;
use crate::runtime;

fn normalize_key(did: &str) -> String {
    normalize_account_did(did).unwrap_or_else(|_| did.trim().to_string())
}

/// Reactive GPUI store caching resolved Bluesky profiles.
#[derive(Debug, Default)]
pub struct ProfileStore {
    pub by_did: HashMap<String, ProfileView>,
    pending: HashSet<String>,
}

impl ProfileStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&mut self, profile: ProfileView, cx: &mut Context<Self>) {
        let key = normalize_key(&profile.did);
        self.pending.remove(&key);
        self.by_did.insert(key, profile);
        cx.notify();
    }

    pub fn upsert_many(&mut self, profiles: Vec<ProfileView>, cx: &mut Context<Self>) {
        if profiles.is_empty() {
            return;
        }
        for profile in profiles {
            let key = normalize_key(&profile.did);
            self.pending.remove(&key);
            self.by_did.insert(key, profile);
        }
        cx.notify();
    }

    pub fn get(&self, did: &str) -> Option<&ProfileView> {
        let key = normalize_key(did);
        self.by_did.get(&key)
    }

    pub fn display_label(&self, did: &str) -> String {
        if let Some(profile) = self.get(did) {
            if let Some(name) = profile
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return name.to_string();
            }
            if !profile.handle.trim().is_empty() {
                return format!("@{}", profile.handle.trim());
            }
        }
        did.to_string()
    }

    pub fn claim_missing(&mut self, dids: Vec<String>) -> Vec<String> {
        let mut to_fetch = Vec::new();
        for did in dids {
            let key = normalize_key(&did);
            if key.is_empty() || self.by_did.contains_key(&key) || self.pending.contains(&key) {
                continue;
            }
            self.pending.insert(key.clone());
            to_fetch.push(key);
        }
        to_fetch
    }

    pub fn release_pending(&mut self, dids: &[String]) {
        for did in dids {
            self.pending.remove(did);
        }
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.by_did.clear();
        self.pending.clear();
        cx.notify();
    }
}

/// Resolves any uncached DIDs through `DesktopEngine::get_profiles`.
pub fn fetch_profiles_if_missing(dids: Vec<String>, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let missing = stores
        .profiles
        .update(cx, |store, _| store.claim_missing(dids));
    if missing.is_empty() {
        return;
    }

    let engine = stores.engine.clone();
    let profiles_entity = stores.profiles.clone();
    let requested = missing.clone();
    let task = runtime::spawn(cx, async move { engine.get_profiles(missing).await });

    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok(Ok(profiles)) => {
                profiles_entity.update(cx, |store, cx| {
                    store.release_pending(&requested);
                    store.upsert_many(profiles, cx);
                });
            }
            _ => {
                profiles_entity.update(cx, |store, _| store.release_pending(&requested));
            }
        });
    })
    .detach();
}
