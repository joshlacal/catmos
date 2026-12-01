//! Atomic JSON persistence for desktop UI preferences, drafts, read cursors,
//! and onboarding flags under `<data_dir>/ui-state/`.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use catbird_mls::client::{account_did_hash_hex, normalize_account_did};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

fn default_scheme() -> String {
    "system".to_string()
}

fn default_accent() -> String {
    "catbird".to_string()
}

fn default_contrast() -> String {
    "system".to_string()
}

fn default_density() -> String {
    "comfortable".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPreferences {
    #[serde(default = "default_scheme")]
    pub scheme: String,
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default = "default_contrast")]
    pub contrast: String,
    #[serde(default = "default_density")]
    pub density: String,
    #[serde(default)]
    pub pinned_by_did: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub muted_by_did: HashMap<String, Vec<String>>,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub notification_previews: bool,
    #[serde(default)]
    pub keep_in_tray: bool,
}

impl Default for DesktopPreferences {
    fn default() -> Self {
        Self {
            scheme: default_scheme(),
            accent: default_accent(),
            contrast: default_contrast(),
            density: default_density(),
            pinned_by_did: HashMap::new(),
            muted_by_did: HashMap::new(),
            notifications_enabled: true,
            notification_previews: true,
            keep_in_tray: false,
        }
    }
}

type PerDidConvoMap = HashMap<String, HashMap<String, String>>;
type OnboardingMap = HashMap<String, bool>;

pub struct PrefsStore {
    data_dir: PathBuf,
    io_lock: Mutex<()>,
}

impl PrefsStore {
    /// Creates a handle to `<data_dir>/ui-state/` without touching disk on startup
    /// (preserving the `ctl #2` default-off startup invariant).
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            io_lock: Mutex::new(()),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.data_dir.join("ui-state")
    }

    fn preferences_path(&self) -> PathBuf {
        self.state_dir().join("preferences.json")
    }

    fn drafts_path(&self) -> PathBuf {
        self.state_dir().join("drafts.json")
    }

    fn cursors_path(&self) -> PathBuf {
        self.state_dir().join("cursors.json")
    }

    fn onboarding_path(&self) -> PathBuf {
        self.state_dir().join("onboarding.json")
    }

    fn normalize_did_key(did: &str) -> String {
        normalize_account_did(did).unwrap_or_else(|_| did.trim().to_string())
    }

    fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<T>(&bytes).ok())
            .unwrap_or_default()
    }

    fn write_json_atomic<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), String> {
        let dir = self.state_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("create ui-state directory {}: {e}", dir.display()))?;
        let payload = serde_json::to_vec_pretty(value)
            .map_err(|e| format!("serialize {}: {e}", path.display()))?;
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)
            .map_err(|e| format!("create temp file in {}: {e}", dir.display()))?;
        tmp.write_all(&payload)
            .map_err(|e| format!("write temp file for {}: {e}", path.display()))?;
        tmp.as_file()
            .sync_all()
            .map_err(|e| format!("sync temp file for {}: {e}", path.display()))?;
        tmp.persist(path)
            .map_err(|e| format!("persist {}: {}", path.display(), e.error))?;
        Ok(())
    }

    pub fn load_preferences(&self) -> DesktopPreferences {
        let _guard = self.io_lock.lock().ok();
        Self::read_json_or_default(&self.preferences_path())
    }

    pub fn save_preferences(&self, prefs: &DesktopPreferences) -> Result<(), String> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| "prefs lock poisoned".to_string())?;
        self.write_json_atomic(&self.preferences_path(), prefs)
    }

    pub fn load_draft(&self, did: &str, conversation_id: &str) -> Option<String> {
        let _guard = self.io_lock.lock().ok();
        let key = Self::normalize_did_key(did);
        let map: PerDidConvoMap = Self::read_json_or_default(&self.drafts_path());
        map.get(&key)
            .and_then(|convos| convos.get(conversation_id))
            .cloned()
    }

    pub fn save_draft(
        &self,
        did: &str,
        conversation_id: &str,
        draft: Option<&str>,
    ) -> Result<(), String> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| "prefs lock poisoned".to_string())?;
        let key = Self::normalize_did_key(did);
        let path = self.drafts_path();
        let mut map: PerDidConvoMap = Self::read_json_or_default(&path);
        match draft.filter(|s| !s.is_empty()) {
            Some(text) => {
                map.entry(key)
                    .or_default()
                    .insert(conversation_id.to_string(), text.to_string());
            }
            None => {
                if let Some(convos) = map.get_mut(&key) {
                    convos.remove(conversation_id);
                    if convos.is_empty() {
                        map.remove(&key);
                    }
                }
            }
        }
        self.write_json_atomic(&path, &map)
    }

    pub fn load_cursor(&self, did: &str, conversation_id: &str) -> Option<String> {
        let _guard = self.io_lock.lock().ok();
        let key = Self::normalize_did_key(did);
        let map: PerDidConvoMap = Self::read_json_or_default(&self.cursors_path());
        map.get(&key)
            .and_then(|convos| convos.get(conversation_id))
            .cloned()
    }

    pub fn save_cursor(
        &self,
        did: &str,
        conversation_id: &str,
        cursor: &str,
    ) -> Result<(), String> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| "prefs lock poisoned".to_string())?;
        let key = Self::normalize_did_key(did);
        let path = self.cursors_path();
        let mut map: PerDidConvoMap = Self::read_json_or_default(&path);
        map.entry(key)
            .or_default()
            .insert(conversation_id.to_string(), cursor.to_string());
        self.write_json_atomic(&path, &map)
    }

    /// Returns `true` if `did` completed welcome onboarding OR already has the
    /// `<data_dir>/mls-opt-in/<sha256(normalized_did)>.enabled` opt-in marker.
    pub fn is_welcome_completed(&self, did: &str) -> bool {
        if let Ok(normalized) = normalize_account_did(did)
            && let Ok(did_hash) = account_did_hash_hex(&normalized)
            && self
                .data_dir
                .join("mls-opt-in")
                .join(format!("{did_hash}.enabled"))
                .exists()
        {
            return true;
        }
        let _guard = self.io_lock.lock().ok();
        let key = Self::normalize_did_key(did);
        let map: OnboardingMap = Self::read_json_or_default(&self.onboarding_path());
        map.get(&key).copied().unwrap_or(false)
    }

    pub fn set_welcome_completed(&self, did: &str, completed: bool) -> Result<(), String> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| "prefs lock poisoned".to_string())?;
        let key = Self::normalize_did_key(did);
        let path = self.onboarding_path();
        let mut map: OnboardingMap = Self::read_json_or_default(&path);
        if completed {
            map.insert(key, true);
        } else {
            map.remove(&key);
        }
        self.write_json_atomic(&path, &map)
    }

    pub fn clear_account_state(&self, did: &str) -> Result<(), String> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| "prefs lock poisoned".to_string())?;
        if !self.state_dir().exists() {
            return Ok(());
        }
        let key = Self::normalize_did_key(did);

        let drafts_path = self.drafts_path();
        if drafts_path.exists() {
            let mut drafts: PerDidConvoMap = Self::read_json_or_default(&drafts_path);
            if drafts.remove(&key).is_some() {
                self.write_json_atomic(&drafts_path, &drafts)?;
            }
        }

        let cursors_path = self.cursors_path();
        if cursors_path.exists() {
            let mut cursors: PerDidConvoMap = Self::read_json_or_default(&cursors_path);
            if cursors.remove(&key).is_some() {
                self.write_json_atomic(&cursors_path, &cursors)?;
            }
        }

        let onboarding_path = self.onboarding_path();
        if onboarding_path.exists() {
            let mut onboarding: OnboardingMap = Self::read_json_or_default(&onboarding_path);
            if onboarding.remove(&key).is_some() {
                self.write_json_atomic(&onboarding_path, &onboarding)?;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catbird_mls::client::account_did_hash_hex;

    #[test]
    fn prefs_store_persists_atomically_and_skips_welcome_for_opted_in_did() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = PrefsStore::new(tmp.path().to_path_buf());
        let did = "did:plc:catmosprefstest0000001";

        // ctl #2: instantiating PrefsStore must not eagerly create ui-state on disk.
        assert!(!tmp.path().join("ui-state").exists());
        assert!(!store.is_welcome_completed(did));

        let mut prefs = DesktopPreferences {
            scheme: "trueBlack".to_string(),
            accent: "aurora".to_string(),
            contrast: "more".to_string(),
            density: "compact".to_string(),
            notifications_enabled: false,
            notification_previews: false,
            keep_in_tray: true,
            ..Default::default()
        };
        prefs
            .pinned_by_did
            .insert(did.to_string(), vec!["convo-1".to_string()]);
        prefs
            .muted_by_did
            .insert(did.to_string(), vec!["convo-2".to_string()]);

        store.save_preferences(&prefs).expect("save preferences");
        store
            .save_draft(did, "convo-1", Some("draft reply text"))
            .expect("save draft");
        store
            .save_cursor(did, "convo-1", "42")
            .expect("save cursor");

        // Reload with a fresh PrefsStore instance to verify durable atomic writes.
        let reloaded = PrefsStore::new(tmp.path().to_path_buf());
        assert_eq!(reloaded.load_preferences(), prefs);
        assert_eq!(
            reloaded.load_draft(did, "convo-1").as_deref(),
            Some("draft reply text")
        );
        assert_eq!(reloaded.load_cursor(did, "convo-1").as_deref(), Some("42"));

        // Clearing draft removes it cleanly.
        reloaded
            .save_draft(did, "convo-1", None)
            .expect("clear draft");
        assert_eq!(reloaded.load_draft(did, "convo-1"), None);

        // Opt-in marker auto-skips welcome without an explicit onboarding.json entry.
        let did_hash = account_did_hash_hex(did).expect("did hash");
        let opt_in_dir = tmp.path().join("mls-opt-in");
        std::fs::create_dir_all(&opt_in_dir).expect("mkdir mls-opt-in");
        std::fs::write(opt_in_dir.join(format!("{did_hash}.enabled")), b"1")
            .expect("write opt-in marker");
        assert!(reloaded.is_welcome_completed(did));

        // Explicit onboarding completion works even when no opt-in marker exists.
        let did2 = "did:plc:catmosprefstest0000002";
        assert!(!reloaded.is_welcome_completed(did2));
        reloaded
            .set_welcome_completed(did2, true)
            .expect("mark welcome completed");
        assert!(PrefsStore::new(tmp.path().to_path_buf()).is_welcome_completed(did2));

        // Clearing account state drops drafts/cursors/onboarding for that DID.
        reloaded
            .clear_account_state(did2)
            .expect("clear account state");
        assert!(!PrefsStore::new(tmp.path().to_path_buf()).is_welcome_completed(did2));
    }
}
