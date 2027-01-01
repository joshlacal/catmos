//! Encrypted Backup & Devices panel (`BackupSettingsView`).
//!
//! Covers:
//! - Labyrinth backup status summary (including `archive_established`, `recovery_generation`,
//!   `epoch_seq`, protection state, and directory publication health)
//! - History sync (`labyrinth_sync_backfill`) and verification/re-indexing
//!   (`labyrinth_verify_and_reindex_history`)
//! - Generate / rotate 40-char recovery code with 10×4 group display, Copy, and Save `.txt`
//!   via `cx.prompt_for_new_path`, plus restore with recovery code
//! - Link a Device (start OTC + display formatted 6-digit code & Session ID + complete OTC +
//!   approve a new device via Session ID & 6-digit code)
//! - Your Devices list with approve-pending and revoke guarded by multi-device self-revoke check
//! - Delete Encrypted Data with inline confirmation.

use std::path::PathBuf;

use catbird_mls::client::{LabyrinthBackupStatus, RegisteredDeviceInfo};
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};
use rand::RngExt;

use crate::assets::{CatmosIcon, catmos_icon};
use crate::runtime;
use crate::state::conversations::refresh_conversations;
use crate::state::enrollment::refresh_chat_enrollment;
use crate::state::ui::{ActiveModal, SettingsTab, ToastKind};
use crate::state::workspaces::effective_mls_did;
use crate::state::{AppStores, reset_account_stores};
use crate::theme::CatbirdTheme;
use crate::views::panels::{
    ConditionalStyleExt, modal_backdrop_color, mono_font_family, render_icon_close_button,
    truncate_middle, with_alpha,
};
use crate::views::welcome::WelcomeFlow;

fn device_icon(device: &RegisteredDeviceInfo) -> CatmosIcon {
    let hay = format!(
        "{} {}",
        device.device_name.as_deref().unwrap_or(""),
        device.device_id
    )
    .to_ascii_lowercase();
    if hay.contains("iphone")
        || hay.contains("ipad")
        || hay.contains("android")
        || hay.contains("phone")
        || hay.contains("mobile")
        || hay.contains("pixel")
        || hay.contains("galaxy")
    {
        CatmosIcon::Smartphone
    } else {
        CatmosIcon::Monitor
    }
}

/// Error surfaced when an account attempts to revoke the currently running device from itself.
pub const SELF_REVOKE_GUARD_MESSAGE: &str =
    "Cannot revoke this device from itself; sign out to retire this device instead.";

/// Pure multi-device self-revoke guard matching `assertCanRevokeLabyrinthDevice` in `labyrinth-ui.ts`.
pub fn can_revoke_device(
    target_device_id: &str,
    current_device_id: Option<&str>,
    is_current_flag: bool,
) -> Result<(), &'static str> {
    let target = target_device_id.trim();
    if target.is_empty() {
        return Err("Target device identifier is required for revocation.");
    }
    if is_current_flag {
        return Err(SELF_REVOKE_GUARD_MESSAGE);
    }
    if let Some(current) = current_device_id.map(str::trim).filter(|s| !s.is_empty())
        && target.eq_ignore_ascii_case(current)
    {
        return Err(SELF_REVOKE_GUARD_MESSAGE);
    }
    Ok(())
}

/// Formats a 40-character recovery code into 10 groups of 4 characters (`XXXX XXXX ...`).
pub fn format_recovery_code_10x4(raw: &str) -> Vec<String> {
    WelcomeFlow::group_recovery_code(raw)
}

fn active_device_label(count: usize) -> String {
    match count {
        1 => "1 active device".to_owned(),
        _ => format!("{count} active devices"),
    }
}

fn random_six_digit_code() -> String {
    let n: u32 = rand::rng().random_range(0..1_000_000);
    format!("{n:06}")
}

#[derive(Debug, Clone)]
struct StartedOtcOffer {
    code: String,
    formatted_code: String,
    session_id_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackupConfirm {
    RotateRecoveryCode,
    RevokeDevice { device_id: String, label: String },
    DeleteEncryptedData,
}

/// Full Encrypted Backup & Devices modal/view.
pub struct BackupSettingsView {
    auto_load: bool,
    focus_handle: FocusHandle,
    active_did: Option<String>,
    status: Option<LabyrinthBackupStatus>,
    current_device_id: Option<String>,
    devices: Vec<RegisteredDeviceInfo>,
    device_pending_approval: bool,
    loading: bool,
    busy: bool,
    busy_label: Option<String>,
    status_banner: Option<String>,
    error_banner: Option<String>,

    // Recovery code generation & restore
    generated_recovery_code: Option<String>,
    recovery_action_status: Option<String>,
    restore_code_input: Entity<InputState>,

    // Verify & reindex history
    reindex_convo_input: Entity<InputState>,

    // Link a Device (OTC pairing)
    started_otc: Option<StartedOtcOffer>,
    otc_complete_input: Entity<InputState>,
    otc_approve_session_input: Entity<InputState>,
    otc_approve_code_input: Entity<InputState>,

    // Inline confirmations
    pending_confirm: Option<BackupConfirm>,

    _subscriptions: Vec<Subscription>,
}

impl Focusable for BackupSettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BackupSettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_auto_load(window, cx, true)
    }

    pub fn new_with_auto_load(
        window: &mut Window,
        cx: &mut Context<Self>,
        auto_load: bool,
    ) -> Self {
        let restore_code_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Enter 40-character recovery code…"));
        let reindex_convo_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Conversation ID to verify & re-index")
        });
        let otc_complete_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("6-digit link code (123 456)"));
        let otc_approve_session_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("New device Session ID (hex)"));
        let otc_approve_code_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("6-digit code"));

        let stores = AppStores::global(cx).clone();
        let initial_did = effective_mls_did(cx);
        if let Some(selected_cid) = stores.conversations.read(cx).selected_id.clone() {
            reindex_convo_input.update(cx, |s, cx| s.set_value(&selected_cid, window, cx));
        }

        let auth_sub = cx.observe(&stores.auth, |this, _, cx| this.sync_chat_actor(cx));
        let workspace_sub = cx.observe(&stores.workspaces, |this, _, cx| this.sync_chat_actor(cx));
        let enrollment_sub = cx.observe(&stores.enrollment, |_, _, cx| cx.notify());
        let restore_sub = cx.subscribe_in(
            &restore_code_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_restore_recovery_code(cx);
                }
            },
        );
        let reindex_sub = cx.subscribe_in(
            &reindex_convo_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_verify_and_reindex(cx);
                }
            },
        );
        let otc_approve_sub = cx.subscribe_in(
            &otc_approve_code_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_approve_new_device_otc(cx);
                }
            },
        );

        let mut view = Self {
            auto_load,
            focus_handle: cx.focus_handle(),
            active_did: initial_did.clone(),
            status: stores
                .enrollment
                .read(cx)
                .current
                .status
                .clone()
                .filter(|_| {
                    initial_did.as_deref() == Some(stores.enrollment.read(cx).current.did.as_str())
                }),
            current_device_id: None,
            devices: Vec::new(),
            device_pending_approval: false,
            loading: false,
            busy: false,
            busy_label: None,
            status_banner: None,
            error_banner: None,
            generated_recovery_code: None,
            recovery_action_status: None,
            restore_code_input,
            reindex_convo_input,
            started_otc: None,
            otc_complete_input,
            otc_approve_session_input,
            otc_approve_code_input,
            pending_confirm: None,
            _subscriptions: vec![
                auth_sub,
                workspace_sub,
                enrollment_sub,
                restore_sub,
                reindex_sub,
                otc_approve_sub,
            ],
        };

        if auto_load && initial_did.is_some() {
            view.refresh_state(cx);
        }
        view
    }

    fn sync_chat_actor(&mut self, cx: &mut Context<Self>) {
        let next = effective_mls_did(cx);
        if self.active_did == next {
            return;
        }
        self.active_did = next;
        self.generated_recovery_code = None;
        self.started_otc = None;
        self.pending_confirm = None;
        self.status = None;
        self.current_device_id = None;
        self.devices.clear();
        self.device_pending_approval = false;
        self.loading = false;
        self.busy = false;
        self.busy_label = None;
        self.status_banner = None;
        self.error_banner = None;
        self.recovery_action_status = None;
        if self.auto_load && !crate::demo::DemoMode::is_active(cx) {
            self.refresh_state(cx);
        }
        cx.notify();
    }

    pub fn status(&self) -> Option<&LabyrinthBackupStatus> {
        self.status.as_ref()
    }

    pub fn devices(&self) -> &[RegisteredDeviceInfo] {
        &self.devices
    }

    pub fn generated_recovery_code(&self) -> Option<&str> {
        self.generated_recovery_code.as_deref()
    }

    pub fn error_banner(&self) -> Option<&str> {
        self.error_banner.as_deref()
    }

    pub fn status_banner(&self) -> Option<&str> {
        self.status_banner.as_deref()
    }

    /// Seeds backup status, current device ID, and registered devices directly in headless tests.
    pub fn set_state_for_test(
        &mut self,
        status: Option<LabyrinthBackupStatus>,
        current_device_id: Option<String>,
        mut devices: Vec<RegisteredDeviceInfo>,
        cx: &mut Context<Self>,
    ) {
        Self::sort_devices(&mut devices, current_device_id.as_deref());
        self.status = status;
        self.current_device_id = current_device_id;
        self.devices = devices;
        self.loading = false;
        cx.notify();
    }

    /// Seeds a generated 40-char recovery code directly in headless tests.
    pub fn set_generated_recovery_code_for_test(&mut self, code: String, cx: &mut Context<Self>) {
        self.generated_recovery_code = Some(code);
        self.recovery_action_status = None;
        cx.notify();
    }

    fn sort_devices(devices: &mut [RegisteredDeviceInfo], current_id: Option<&str>) {
        devices.sort_by(|a, b| {
            let a_cur = a.is_current_device
                || current_id.is_some_and(|cur| a.device_id.eq_ignore_ascii_case(cur));
            let b_cur = b.is_current_device
                || current_id.is_some_and(|cur| b.device_id.eq_ignore_ascii_case(cur));
            b_cur
                .cmp(&a_cur)
                .then_with(|| {
                    let a_pend = a.status == "pending_approval";
                    let b_pend = b.status == "pending_approval";
                    b_pend.cmp(&a_pend)
                })
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
    }

    fn is_device_current(&self, device: &RegisteredDeviceInfo) -> bool {
        can_revoke_device(
            &device.device_id,
            self.current_device_id.as_deref(),
            device.is_current_device,
        )
        .is_err()
    }

    /// Refreshes Labyrinth backup status, current device ID, pending state, and device inventory.
    pub fn refresh_state(&mut self, cx: &mut Context<Self>) {
        let Some(did) = self.active_did.clone() else {
            self.status = None;
            self.current_device_id = None;
            self.devices.clear();
            self.device_pending_approval = false;
            return;
        };
        self.loading = true;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            let status = engine.labyrinth_status(did_for_task.clone()).await?;
            let current_device = engine
                .labyrinth_current_device_id(did_for_task.clone())
                .await
                .unwrap_or(None);
            let pending = engine
                .labyrinth_is_device_pending_approval(did_for_task.clone())
                .await
                .unwrap_or(false);
            let devices = engine
                .labyrinth_list_devices(did_for_task)
                .await
                .unwrap_or_default();
            Ok::<_, String>((status, current_device, pending, devices))
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did.as_deref() != Some(did.as_str()) {
                    return;
                }
                view.loading = false;
                match outcome {
                    Ok(Ok((status, current_id, pending, mut devices))) => {
                        Self::sort_devices(&mut devices, current_id.as_deref());
                        view.status = status;
                        view.current_device_id = current_id;
                        view.device_pending_approval = pending;
                        view.devices = devices;
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not load encrypted backup status.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Backup status refresh failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sync_backfill_now(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        self.busy = true;
        self.busy_label = Some("Syncing encrypted history…".to_string());
        self.error_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_sync_backfill(did_for_task).await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(next_status)) => {
                        if let Some(st) = next_status {
                            view.status = Some(st);
                        }
                        view.status_banner = Some("Encrypted history synced.".to_string());
                        refresh_conversations(cx);
                        refresh_chat_enrollment(did, cx);
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not sync encrypted history.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Sync failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_verify_and_reindex(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        let convo_id = self.reindex_convo_input.read(cx).value().trim().to_string();
        if convo_id.is_empty() {
            self.error_banner = Some("Enter a conversation ID to verify and re-index.".to_string());
            cx.notify();
            return;
        }

        self.busy = true;
        self.busy_label = Some("Verifying and re-indexing archived history…".to_string());
        self.error_banner = None;
        self.status_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .labyrinth_verify_and_reindex_history(did_for_task, convo_id)
                .await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(count)) => {
                        let msg = format!("Verified and re-indexed {count} archived message(s).");
                        view.status_banner = Some(msg.clone());
                        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                            ui.push_toast(msg, ToastKind::Success, cx);
                        });
                        refresh_conversations(cx);
                        view.refresh_state(cx);
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not verify and re-index history.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Re-index failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn request_generate_or_rotate_recovery_code(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let enrollment = AppStores::global(cx).enrollment.read(cx).current.clone();
        if let Some(blocked) = WelcomeFlow::backup_creation_blocked_message(&enrollment) {
            self.error_banner = Some(blocked.to_string());
            cx.notify();
            return;
        }
        if self.device_pending_approval {
            self.error_banner = Some(
                "Approve or unlock this device first before creating a new recovery code."
                    .to_string(),
            );
            cx.notify();
            return;
        }

        let already_protected = self
            .status
            .as_ref()
            .is_some_and(|s| s.has_recovery_code || s.has_passkey_prf);
        if already_protected {
            self.pending_confirm = Some(BackupConfirm::RotateRecoveryCode);
            cx.notify();
        } else {
            self.execute_generate_recovery_code(cx);
        }
    }

    fn execute_generate_recovery_code(&mut self, cx: &mut Context<Self>) {
        let Some(did) = self.active_did.clone() else {
            return;
        };
        self.busy = true;
        self.busy_label = Some("Generating 40-character recovery code…".to_string());
        self.error_banner = None;
        self.recovery_action_status = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_setup_recovery_code(did_for_task).await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                view.pending_confirm = None;
                match outcome {
                    Ok(Ok(code)) if !code.trim().is_empty() => {
                        view.generated_recovery_code = Some(code);
                        view.status_banner = Some(
                            "Recovery code ready. Copy or save it to a password manager now."
                                .to_string(),
                        );
                        refresh_chat_enrollment(did, cx);
                        view.refresh_state(cx);
                    }
                    Ok(Ok(_)) => {
                        view.error_banner =
                            Some("Could not create a recovery code. Try again.".to_string());
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not create a recovery code.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Recovery code generation failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn copy_recovery_code(&mut self, cx: &mut Context<Self>) {
        let Some(code) = self.generated_recovery_code.as_deref() else {
            return;
        };
        let formatted = WelcomeFlow::format_recovery_code(code);
        cx.write_to_clipboard(ClipboardItem::new_string(formatted));
        self.recovery_action_status = Some("Recovery code copied to clipboard.".to_string());
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            ui.push_toast("Recovery code copied.", ToastKind::Success, cx);
        });
        cx.notify();
    }

    pub fn save_recovery_code_txt(&mut self, cx: &mut Context<Self>) {
        let Some(code) = self.generated_recovery_code.clone() else {
            return;
        };
        let handle = AppStores::global(cx)
            .auth
            .read(cx)
            .user
            .as_ref()
            .map(|u| u.handle.clone())
            .unwrap_or_else(|| "account".to_string());
        let suggested = WelcomeFlow::recovery_file_name(&handle);
        let content = WelcomeFlow::recovery_file_text(&code, &handle);
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));

        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let status = match rx.await {
                Ok(Ok(Some(path))) => match std::fs::write(&path, content.as_bytes()) {
                    Ok(()) => format!("Saved recovery code to {}.", path.display()),
                    Err(err) => format!("Could not save file ({err}). Use Copy instead."),
                },
                Ok(Ok(None)) => "Save cancelled.".to_string(),
                Ok(Err(err)) => format!("Could not open save dialog ({err}). Use Copy instead."),
                Err(_) => "Save dialog closed.".to_string(),
            };
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.recovery_action_status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_restore_recovery_code(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        let cleaned = WelcomeFlow::clean_recovery_code(&self.restore_code_input.read(cx).value());
        if cleaned.is_empty() {
            self.error_banner = Some("Enter your recovery code to restore.".to_string());
            cx.notify();
            return;
        }

        self.busy = true;
        self.busy_label = Some("Restoring encrypted history from recovery code…".to_string());
        self.error_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .labyrinth_restore_recovery_code(did_for_task, cleaned)
                .await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(status)) => {
                        view.status = Some(status);
                        view.status_banner =
                            Some("Backup restored. Your history is syncing.".to_string());
                        refresh_chat_enrollment(did, cx);
                        refresh_conversations(cx);
                        view.refresh_state(cx);
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not restore with that recovery code.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Restore failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn start_otc_pairing(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        let pending_approval = self.device_pending_approval;
        self.busy = true;
        self.busy_label = Some("Starting device link session…".to_string());
        self.error_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let code = random_six_digit_code();
        let task = runtime::spawn(cx, async move {
            match engine.labyrinth_start_otc(did.clone(), code.clone()).await {
                Ok(started) => Ok(StartedOtcOffer {
                    formatted_code: WelcomeFlow::format_pairing_code(&code),
                    code,
                    session_id_hex: started.session_id_hex,
                }),
                Err(live_err) => {
                    if pending_approval {
                        return Err(live_err);
                    }
                    let offer = engine.labyrinth_initiate_otc(did).await?;
                    Ok(StartedOtcOffer {
                        code: offer.six_digit_code,
                        formatted_code: offer.formatted_code,
                        session_id_hex: String::new(),
                    })
                }
            }
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor { return; }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(offer)) => {
                        view.started_otc = Some(offer);
                        view.status_banner = Some(
                            "Link code ready. Enter the Session ID and 6-digit code on your other device, then click Finish linking."
                                .to_string(),
                        );
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not start device linking.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Device link failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_complete_otc(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        let typed = self.otc_complete_input.read(cx).value().trim().to_string();
        let code: String = if !typed.is_empty() {
            typed.chars().filter(|c| c.is_ascii_digit()).collect()
        } else if let Some(offer) = &self.started_otc {
            offer.code.clone()
        } else {
            String::new()
        };
        if code.len() != 6 {
            self.error_banner =
                Some("Enter the 6-digit pairing code to finish linking.".to_string());
            cx.notify();
            return;
        }

        self.busy = true;
        self.busy_label = Some("Finishing device link…".to_string());
        self.error_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_complete_otc(did_for_task, code).await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(_)) => {
                        view.started_otc = None;
                        view.status_banner = Some("Device linked and history syncing.".to_string());
                        refresh_chat_enrollment(did, cx);
                        refresh_conversations(cx);
                        view.refresh_state(cx);
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not complete device linking.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Complete OTC failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_approve_new_device_otc(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        let session_id = self
            .otc_approve_session_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let code: String = self
            .otc_approve_code_input
            .read(cx)
            .value()
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        if session_id.is_empty() || code.len() != 6 {
            self.error_banner =
                Some("Enter both the new device's Session ID and 6-digit code.".to_string());
            cx.notify();
            return;
        }

        self.busy = true;
        self.busy_label = Some("Approving new device…".to_string());
        self.error_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .labyrinth_respond_otc(did, session_id, Some(code))
                .await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(())) => {
                        view.status_banner =
                            Some("Approval sent. Finish linking on the new device.".to_string());
                        view.refresh_state(cx);
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not approve that device.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Approve device failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn approve_pending_device(&mut self, device_id: String, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(did) = self.active_did.clone() else {
            return;
        };
        self.busy = true;
        self.busy_label = Some("Approving pending device…".to_string());
        self.error_banner = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_approve_device(did, device_id).await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor {
                    return;
                }
                view.busy = false;
                view.busy_label = None;
                match outcome {
                    Ok(Ok(status)) => {
                        view.status = Some(status);
                        view.status_banner = Some("Sibling device approved.".to_string());
                        view.refresh_state(cx);
                    }
                    Ok(Err(err)) => {
                        view.error_banner = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Could not approve sibling device.",
                        ));
                    }
                    Err(e) => {
                        view.error_banner = Some(format!("Device approval failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Requests revocation of `device_id`, enforcing the multi-device self-revoke guard.
    pub fn request_revoke_device(&mut self, device_id: &str, cx: &mut Context<Self>) -> bool {
        let matched = self
            .devices
            .iter()
            .find(|d| d.device_id.eq_ignore_ascii_case(device_id.trim()));
        let is_current_flag = matched.is_some_and(|d| d.is_current_device);

        if let Err(reason) = can_revoke_device(
            device_id,
            self.current_device_id.as_deref(),
            is_current_flag,
        ) {
            self.error_banner = Some(reason.to_string());
            self.pending_confirm = None;
            cx.notify();
            return false;
        }

        let label = matched
            .and_then(|d| d.device_name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| device_id.trim().to_string());
        self.error_banner = None;
        self.pending_confirm = Some(BackupConfirm::RevokeDevice {
            device_id: device_id.trim().to_string(),
            label,
        });
        cx.notify();
        true
    }

    fn can_delete_for_current_account(&mut self, cx: &mut Context<Self>) -> bool {
        let user = AppStores::global(cx).auth.read(cx).user.as_ref();
        if user.is_some_and(|u| {
            u.approving_member_did.is_none() && Some(u.did.as_str()) == self.active_did.as_deref()
        }) {
            return true;
        }
        self.pending_confirm = None;
        self.error_banner = Some(
            "Sign in directly to your personal account to delete its encrypted data.".to_string(),
        );
        cx.notify();
        false
    }

    pub fn request_delete_encrypted_data(&mut self, cx: &mut Context<Self>) {
        if !self.can_delete_for_current_account(cx) {
            return;
        }
        self.error_banner = None;
        self.pending_confirm = Some(BackupConfirm::DeleteEncryptedData);
        cx.notify();
    }

    pub fn cancel_confirm(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.pending_confirm = None;
        cx.notify();
    }

    pub fn execute_confirm(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(confirm) = self.pending_confirm.clone() else {
            return;
        };
        match confirm {
            BackupConfirm::RotateRecoveryCode => {
                self.execute_generate_recovery_code(cx);
            }
            BackupConfirm::RevokeDevice { device_id, .. } => {
                let is_current_flag = self
                    .devices
                    .iter()
                    .find(|d| d.device_id.eq_ignore_ascii_case(&device_id))
                    .is_some_and(|d| d.is_current_device);
                if let Err(reason) = can_revoke_device(
                    &device_id,
                    self.current_device_id.as_deref(),
                    is_current_flag,
                ) {
                    self.error_banner = Some(reason.to_string());
                    self.pending_confirm = None;
                    cx.notify();
                    return;
                }
                let Some(did) = self.active_did.clone() else {
                    return;
                };
                self.busy = true;
                self.busy_label = Some("Revoking device and rotating backup keys…".to_string());
                self.error_banner = None;
                cx.notify();

                let engine = AppStores::global(cx).engine.clone();
                let did_for_task = did.clone();
                let task = runtime::spawn(cx, async move {
                    engine
                        .labyrinth_revoke_device_live(did_for_task, device_id)
                        .await
                });

                let actor = self.active_did.clone();
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        if view.active_did != actor { return; }
                        view.busy = false;
                        view.busy_label = None;
                        view.pending_confirm = None;
                        match outcome {
                            Ok(Ok(report)) => {
                                if let Some(new_code) = report.rekeyed_recovery_code {
                                    view.generated_recovery_code = Some(new_code);
                                }
                                view.status_banner = Some(if report.labyrinth_rotated {
                                    format!(
                                        "Device revoked and backup keys rotated (recovery generation #{}).",
                                        report.recovery_generation
                                    )
                                } else {
                                    "Device revoked.".to_string()
                                });
                                refresh_chat_enrollment(did, cx);
                                view.refresh_state(cx);
                            }
                            Ok(Err(err)) => {
                                view.error_banner = Some(WelcomeFlow::plain_backup_message(
                                    &err,
                                    "Could not revoke that device.",
                                ));
                            }
                            Err(e) => {
                                view.error_banner = Some(format!("Revoke failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            BackupConfirm::DeleteEncryptedData => {
                if !self.can_delete_for_current_account(cx) {
                    return;
                }
                let did = self.active_did.clone();
                self.busy = true;
                self.busy_label = Some("Deleting encrypted account data…".to_string());
                self.error_banner = None;
                cx.notify();

                let engine = AppStores::global(cx).engine.clone();
                let task = runtime::spawn(cx, async move { engine.delete_account_data(did).await });

                let actor = self.active_did.clone();
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        if view.active_did != actor {
                            return;
                        }
                        view.busy = false;
                        view.busy_label = None;
                        match outcome {
                            Ok(Ok(())) => {
                                view.pending_confirm = None;
                                view.status = None;
                                view.devices.clear();
                                reset_account_stores(cx);
                            }
                            Ok(Err(err)) => {
                                view.error_banner = Some(err);
                            }
                            Err(e) => {
                                view.error_banner = Some(format!("Delete failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub fn back_to_settings(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            ui.open_modal(ActiveModal::Settings(SettingsTab::Account), cx)
        });
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        AppStores::global(cx)
            .ui
            .clone()
            .update(cx, |ui, cx| ui.close_modal(cx));
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            cx.stop_propagation();
            self.close(cx);
        }
    }

    fn render_confirm_banner(
        &self,
        confirm: &BackupConfirm,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        let (title, body, action_label, danger) = match confirm {
            BackupConfirm::RotateRecoveryCode => (
                "Replace your existing recovery code?".to_string(),
                "Generating a new 40-character recovery code replaces the previous code. Save the new one right away."
                    .to_string(),
                "Generate new code",
                false,
            ),
            BackupConfirm::RevokeDevice { label, .. } => (
                format!("Revoke {label}?"),
                "This device will lose access to new encrypted backups and your backup keys will rotate."
                    .to_string(),
                "Revoke device",
                true,
            ),
            BackupConfirm::DeleteEncryptedData => (
                "Delete all encrypted data?".to_string(),
                "Permanently erases your encrypted chats, backup archive, and device keys, then signs you out. This cannot be undone."
                    .to_string(),
                "Delete encrypted data",
                true,
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .p(theme.space_4())
            .rounded_xl()
            .bg(if danger {
                c.danger_bg
            } else {
                theme.floating_pill_bg()
            })
            .border_1()
            .border_color(if danger {
                with_alpha(c.danger, 0.35)
            } else {
                hairline
            })
            .shadow(theme.floating_shadow())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .child(catmos_icon(
                        if danger {
                            CatmosIcon::AlertTriangle
                        } else {
                            CatmosIcon::Key
                        },
                        16.0,
                        if danger { c.danger } else { c.accent_text },
                    ))
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .id("backup-confirm-cancel")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_h(min_h)
                            .rounded(theme.radius_sm())
                            .bg(theme.frosted_card_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.cancel_confirm(cx);
                            }))
                            .child("Cancel"),
                    )
                    .child(
                        div()
                            .id("backup-confirm-execute")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_h(min_h)
                            .rounded(theme.radius_sm())
                            .bg(if danger { c.danger } else { c.accent })
                            .text_color(c.on_accent)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.execute_confirm(cx);
                            }))
                            .child(if self.busy {
                                "Working…"
                            } else {
                                action_label
                            }),
                    ),
            )
    }
}

impl Render for BackupSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();
        let mono_font = mono_font_family(cx);

        let mut scroll = div()
            .id("backup-settings-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p(theme.space_5())
            .gap(theme.space_4());

        if let Some(label) = self.busy_label.clone() {
            scroll = scroll.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(active_glass)
                    .text_color(c.accent_text)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::MEDIUM)
                    .child(catmos_icon(CatmosIcon::RefreshCw, 14.0, c.accent_text))
                    .child(label),
            );
        }

        if let Some(msg) = self.status_banner.clone() {
            scroll = scroll.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(with_alpha(c.encryption_shield, 0.14))
                    .text_color(c.encryption_shield)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::MEDIUM)
                    .child(catmos_icon(CatmosIcon::Check, 14.0, c.encryption_shield))
                    .child(msg),
            );
        }

        if let Some(err) = self.error_banner.clone() {
            scroll = scroll.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(c.danger_bg)
                    .border_1()
                    .border_color(with_alpha(c.danger, 0.28))
                    .text_color(c.danger)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                    .child(err),
            );
        }

        if let Some(confirm) = self.pending_confirm.clone() {
            scroll = scroll.child(self.render_confirm_banner(&confirm, cx));
        }

        // 1. Labyrinth Backup Status Summary + Verify & Reindex History
        let backup_enabled = self.status.as_ref().is_some_and(|s| s.backup_enabled);
        let mut status_card = div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .p(theme.space_4())
            .rounded_xl()
            .bg(theme.floating_pill_bg())
            .border_1()
            .border_color(hairline)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(30.0))
                                    .h(px(30.0))
                                    .rounded(theme.radius_sm())
                                    .bg(if backup_enabled {
                                        with_alpha(c.encryption_shield, 0.14)
                                    } else {
                                        hover_bg
                                    })
                                    .child(catmos_icon(
                                        CatmosIcon::ShieldCheck,
                                        16.0,
                                        if backup_enabled {
                                            c.encryption_shield
                                        } else {
                                            c.text_secondary
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_title())
                                    .font_weight(FontWeight::BOLD)
                                    .child("Backup status"),
                            )
                            .when(self.status.is_some(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(4.0))
                                        .px(theme.space_2())
                                        .py(px(2.0))
                                        .rounded(theme.radius_pill())
                                        .bg(if backup_enabled {
                                            with_alpha(c.encryption_shield, 0.14)
                                        } else {
                                            hover_bg
                                        })
                                        .text_color(if backup_enabled {
                                            c.encryption_shield
                                        } else {
                                            c.text_secondary
                                        })
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(catmos_icon(
                                            CatmosIcon::ShieldCheck,
                                            12.0,
                                            if backup_enabled {
                                                c.encryption_shield
                                            } else {
                                                c.text_secondary
                                            },
                                        ))
                                        .child(if backup_enabled { "Active" } else { "Disabled" }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("backup-sync-now")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(theme.frosted_card_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.sync_backfill_now(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.accent_text))
                            .child("Sync now"),
                    ),
            );

        if self.loading && self.status.is_none() {
            status_card = status_card.child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("Checking encrypted backup status…"),
            );
        } else if let Some(st) = self.status.as_ref() {
            let protected_label = if st.has_recovery_code && st.has_passkey_prf {
                "Protected (Recovery code + Passkey)"
            } else if st.has_recovery_code {
                "Protected (Recovery code)"
            } else if st.has_passkey_prf {
                "Protected (Passkey)"
            } else {
                "Not protected yet — generate a recovery code below"
            };
            let archive_label = if st.archive_established {
                "Established on ATProto Spaces"
            } else {
                "Pending server archive"
            };
            let gen_label = if st.recovery_generation > 0 {
                format!("Recovery generation #{}", st.recovery_generation)
            } else {
                "No recovery generation yet".to_string()
            };

            status_card = status_card
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .text_size(theme.font_size_caption())
                        .child(
                            div()
                                .text_color(c.text_primary)
                                .child(format!("Archive: {archive_label}")),
                        )
                        .child(
                            div()
                                .text_color(c.text_primary)
                                .child(format!("Protection: {protected_label}")),
                        )
                        .child(
                            div()
                                .text_color(c.text_secondary)
                                .child(format!(
                                    "{gen_label} · Epoch #{} · {}",
                                    st.epoch_seq,
                                    active_device_label(st.active_device_ids.len())
                                )),
                        )
                        .when(!st.mailbox_space_uri.is_empty(), |el| {
                            el.child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_color(c.text_secondary)
                                    .child(format!(
                                        "Space: {}",
                                        truncate_middle(&st.mailbox_space_uri, 28, 16)
                                    )),
                            )
                        }),
                )
                .when(st.recovery_needs_attention, |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .p(theme.space_2())
                            .rounded(theme.radius_sm())
                            .bg(with_alpha(c.warning, 0.14))
                            .border_1()
                            .border_color(with_alpha(c.warning, 0.35))
                            .text_size(theme.font_size_caption())
                            .text_color(c.warning)
                            .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.warning))
                            .child("A key rotation minted a replacement recovery code. Save or rotate your code below."),
                    )
                })
                .when(st.directory_publication_stalled, |el| {
                    let detail = st
                        .directory_publication_error
                        .as_deref()
                        .unwrap_or("Retry sync to finish publishing device directory.");
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .p(theme.space_2())
                            .rounded(theme.radius_sm())
                            .bg(with_alpha(c.warning, 0.14))
                            .border_1()
                            .border_color(with_alpha(c.warning, 0.35))
                            .text_size(theme.font_size_caption())
                            .text_color(c.warning)
                            .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.warning))
                            .child(format!("Directory sync stalled: {detail}")),
                    )
                });
        } else {
            status_card = status_card.child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("No encrypted backup status loaded for this account yet."),
            );
        }

        // Verify and re-index history form
        status_card = status_card.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.space_2())
                .pt(theme.space_3())
                .border_t_1()
                .border_color(hairline)
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_secondary)
                        .child("Verify & re-index archived history"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(theme.space_2())
                        .child(
                            div()
                                .flex_1()
                                .min_h(min_h)
                                .child(Input::new(&self.reindex_convo_input).h(min_h)),
                        )
                        .child(
                            div()
                                .id("backup-verify-reindex")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .px(theme.space_3())
                                .rounded(theme.radius_sm())
                                .bg(theme.frosted_card_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.submit_verify_and_reindex(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.text_secondary))
                                .child("Verify & re-index"),
                        ),
                ),
        );
        scroll = scroll.child(status_card);

        // 2. Recovery Code (Generate / Rotate 40-char 10x4 + Copy + Save .txt + Restore)
        let has_code = self.status.as_ref().is_some_and(|s| s.has_recovery_code);
        let mut recovery_card = div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .p(theme.space_4())
            .rounded_xl()
            .bg(theme.floating_pill_bg())
            .border_1()
            .border_color(hairline)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(30.0))
                            .h(px(30.0))
                            .rounded(theme.radius_sm())
                            .bg(active_glass)
                            .child(catmos_icon(CatmosIcon::Key, 15.0, c.accent_text)),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_title())
                            .font_weight(FontWeight::BOLD)
                            .child("Recovery code"),
                    ),
            )
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("Keep a 40-character recovery code in your password manager to unlock your backup on new devices."),
            )
            .child(
                div()
                    .id("backup-generate-recovery-code")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .w_full()
                    .min_h(min_h)
                    .px(theme.space_4())
                    .rounded(theme.radius_md())
                    .bg(theme.bubble_outgoing_gradient())
                    .shadow(theme.floating_shadow())
                    .text_color(c.on_accent)
                    .text_size(theme.font_size_body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.accent_hover))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.request_generate_or_rotate_recovery_code(cx);
                    }))
                    .child(catmos_icon(CatmosIcon::Key, 15.0, c.on_accent))
                    .child(if has_code {
                        "Rotate recovery code"
                    } else {
                        "Generate recovery code"
                    }),
            );

        if let Some(code) = self.generated_recovery_code.as_deref() {
            let groups = format_recovery_code_10x4(code);
            recovery_card = recovery_card
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(theme.space_2())
                        .p(theme.space_3())
                        .rounded_xl()
                        .bg(theme.frosted_card_bg())
                        .border_1()
                        .border_color(hairline)
                        .children(groups.into_iter().map(|group| {
                            div()
                                .px(theme.space_2())
                                .py(theme.space_1())
                                .rounded(theme.radius_xs())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .font_family(mono_font.clone())
                                .text_size(theme.font_size_body())
                                .font_weight(FontWeight::BOLD)
                                .text_color(c.text_primary)
                                .child(group)
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(theme.space_2())
                        .child(
                            div()
                                .id("backup-copy-recovery-code")
                                .flex_1()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .rounded(theme.radius_sm())
                                .bg(theme.frosted_card_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.copy_recovery_code(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Copy, 14.0, c.accent_text))
                                .child("Copy code"),
                        )
                        .child(
                            div()
                                .id("backup-save-recovery-code")
                                .flex_1()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .rounded(theme.radius_sm())
                                .bg(theme.frosted_card_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.save_recovery_code_txt(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Download, 14.0, c.accent_text))
                                .child("Save .txt"),
                        ),
                )
                .when_some(self.recovery_action_status.clone(), |el, st| {
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(theme.font_size_caption())
                            .text_color(c.encryption_shield)
                            .child(catmos_icon(CatmosIcon::Check, 13.0, c.encryption_shield))
                            .child(st),
                    )
                });
        }

        // Restore with recovery code input
        recovery_card = recovery_card.child(
            div()
                .flex()
                .flex_row()
                .gap(theme.space_2())
                .pt(theme.space_3())
                .border_t_1()
                .border_color(hairline)
                .child(
                    div()
                        .flex_1()
                        .min_h(min_h)
                        .child(Input::new(&self.restore_code_input).h(min_h)),
                )
                .child(
                    div()
                        .id("backup-restore-recovery-code")
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_h(min_h)
                        .px(theme.space_3())
                        .rounded(theme.radius_sm())
                        .bg(theme.frosted_card_bg())
                        .border_1()
                        .border_color(hairline)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.submit_restore_recovery_code(cx);
                        }))
                        .child("Restore"),
                ),
        );
        scroll = scroll.child(recovery_card);

        // 3. Link a Device (Start OTC + 6-digit code display + Approve new device)
        let mut otc_card = div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .p(theme.space_4())
            .rounded_xl()
            .bg(theme.floating_pill_bg())
            .border_1()
            .border_color(hairline)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(30.0))
                                    .h(px(30.0))
                                    .rounded(theme.radius_sm())
                                    .bg(active_glass)
                                    .child(catmos_icon(
                                        CatmosIcon::Smartphone,
                                        15.0,
                                        c.accent_text,
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_title())
                                    .font_weight(FontWeight::BOLD)
                                    .child("Link a device"),
                            ),
                    )
                    .child(
                        div()
                            .id("backup-start-otc")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(theme.frosted_card_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.start_otc_pairing(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::Smartphone, 14.0, c.accent_text))
                            .child("Start link code"),
                    ),
            );

        if let Some(offer) = self.started_otc.clone() {
            let sid = offer.session_id_hex.clone();
            otc_card = otc_card.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_4())
                    .rounded_xl()
                    .bg(active_glass)
                    .border_1()
                    .border_color(with_alpha(c.accent, 0.25))
                    .child(
                        div()
                            .font_family(mono_font.clone())
                            .text_size(theme.font_size_display())
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(c.accent_text)
                            .child(offer.formatted_code),
                    )
                    .when(!sid.is_empty(), |el| {
                        let copy_sid = sid.clone();
                        el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .w_full()
                                .gap(theme.space_2())
                                .pt(theme.space_2())
                                .border_t_1()
                                .border_color(hairline)
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.text_secondary)
                                        .child(format!(
                                            "Session ID: {}",
                                            truncate_middle(&sid, 12, 8)
                                        )),
                                )
                                .child(
                                    div()
                                        .id("backup-copy-otc-session")
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(4.0))
                                        .min_h(min_h)
                                        .px(theme.space_3())
                                        .rounded(theme.radius_sm())
                                        .bg(theme.frosted_card_bg())
                                        .border_1()
                                        .border_color(hairline)
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_sid.clone(),
                                            ));
                                            this.status_banner =
                                                Some("Session ID copied.".to_string());
                                            cx.notify();
                                        }))
                                        .child(catmos_icon(CatmosIcon::Copy, 13.0, c.accent_text))
                                        .child("Copy ID"),
                                ),
                        )
                    }),
            );
        }

        // Complete OTC on new device
        otc_card = otc_card
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .flex_1()
                            .min_h(min_h)
                            .child(Input::new(&self.otc_complete_input).h(min_h)),
                    )
                    .child(
                        div()
                            .id("backup-complete-otc")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(c.accent)
                            .shadow(theme.floating_shadow())
                            .text_color(c.on_accent)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.accent_hover))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.submit_complete_otc(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::Check, 14.0, c.on_accent))
                            .child("Finish linking"),
                    ),
            )
            // Approve a new device via Session ID + 6-digit code
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .pt(theme.space_3())
                    .border_t_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Approve a new device (Session ID + 6-digit code)"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .flex_1()
                                    .min_h(min_h)
                                    .child(Input::new(&self.otc_approve_session_input).h(min_h)),
                            )
                            .child(
                                div()
                                    .w(px(140.0))
                                    .min_h(min_h)
                                    .child(Input::new(&self.otc_approve_code_input).h(min_h)),
                            )
                            .child(
                                div()
                                    .id("backup-approve-otc")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .px(theme.space_3())
                                    .rounded(theme.radius_sm())
                                    .bg(theme.frosted_card_bg())
                                    .border_1()
                                    .border_color(hairline)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.submit_approve_new_device_otc(cx);
                                    }))
                                    .child("Approve"),
                            ),
                    ),
            );
        scroll = scroll.child(otc_card);

        // 4. Your Devices list with self-revoke guard
        let mut devices_card = div()
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(theme.floating_pill_bg())
            .border_1()
            .border_color(hairline)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_4())
                    .py(theme.space_3())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(30.0))
                            .h(px(30.0))
                            .rounded(theme.radius_sm())
                            .bg(active_glass)
                            .child(catmos_icon(CatmosIcon::Monitor, 15.0, c.accent_text)),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_title())
                            .font_weight(FontWeight::BOLD)
                            .child(format!("Your devices ({})", self.devices.len())),
                    ),
            );

        if self.devices.is_empty() {
            devices_card = devices_card.child(
                div()
                    .px(theme.space_4())
                    .pb(theme.space_4())
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("No registered devices found."),
            );
        } else {
            devices_card =
                devices_card.children(self.devices.iter().enumerate().map(|(idx, device)| {
                    let is_current = self.is_device_current(device);
                    let is_pending = device.status == "pending_approval";
                    let label = device
                        .device_name
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| {
                            if is_current {
                                "This device".to_string()
                            } else {
                                "Another device".to_string()
                            }
                        });
                    let device_id_for_approve = device.device_id.clone();
                    let device_id_for_revoke = device.device_id.clone();

                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_3())
                        .px(theme.space_4())
                        .py(theme.space_3())
                        .border_t_1()
                        .border_color(hairline)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(theme.space_3())
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(36.0))
                                        .h(px(36.0))
                                        .flex_shrink_0()
                                        .rounded(theme.radius_md())
                                        .bg(if is_current { active_glass } else { hover_bg })
                                        .child(catmos_icon(
                                            device_icon(device),
                                            17.0,
                                            if is_current {
                                                c.accent_text
                                            } else {
                                                c.text_secondary
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(theme.space_fine())
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .text_size(theme.font_size_body())
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(c.text_primary)
                                                        .child(label),
                                                )
                                                .when(is_current, |el| {
                                                    el.child(
                                                        div()
                                                            .px(theme.space_2())
                                                            .py(px(2.0))
                                                            .rounded(theme.radius_pill())
                                                            .bg(active_glass)
                                                            .text_color(c.accent_text)
                                                            .text_size(theme.font_size_caption())
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .child("This device"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .px(theme.space_2())
                                                        .py(px(2.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(if is_pending {
                                                            with_alpha(c.warning, 0.14)
                                                        } else {
                                                            with_alpha(c.encryption_shield, 0.12)
                                                        })
                                                        .text_color(if is_pending {
                                                            c.warning
                                                        } else {
                                                            c.encryption_shield
                                                        })
                                                        .text_size(theme.font_size_caption())
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(device.status.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono_font.clone())
                                                .text_size(theme.font_size_caption())
                                                .text_color(c.text_secondary)
                                                .child(device.device_id.clone()),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(theme.space_2())
                                .when(!is_current && is_pending, |el| {
                                    el.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "backup-device-approve-{idx}"
                                            )))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(5.0))
                                            .min_h(min_h)
                                            .px(theme.space_3())
                                            .rounded(theme.radius_sm())
                                            .bg(c.accent)
                                            .text_color(c.on_accent)
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                this.approve_pending_device(
                                                    device_id_for_approve.clone(),
                                                    cx,
                                                );
                                            }))
                                            .child(catmos_icon(
                                                CatmosIcon::Check,
                                                13.0,
                                                c.on_accent,
                                            ))
                                            .child("Approve"),
                                    )
                                })
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "backup-device-revoke-{idx}"
                                        )))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(5.0))
                                        .min_h(min_h)
                                        .px(theme.space_3())
                                        .rounded(theme.radius_sm())
                                        .bg(if is_current {
                                            theme.frosted_card_bg()
                                        } else {
                                            c.danger_bg
                                        })
                                        .border_1()
                                        .border_color(if is_current {
                                            hairline
                                        } else {
                                            with_alpha(c.danger, 0.28)
                                        })
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_current {
                                            c.text_secondary
                                        } else {
                                            c.danger
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.request_revoke_device(&device_id_for_revoke, cx);
                                        }))
                                        .when(!is_current, |el| {
                                            el.child(catmos_icon(CatmosIcon::Trash, 13.0, c.danger))
                                        })
                                        .child(if is_current { "This device" } else { "Revoke" }),
                                ),
                        )
                }));
        }
        scroll = scroll.child(devices_card);

        // 5. Delete Encrypted Data
        scroll = scroll.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.space_3())
                .p(theme.space_4())
                .rounded_xl()
                .bg(c.danger_bg)
                .border_1()
                .border_color(with_alpha(c.danger, 0.28))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_2())
                        .child(catmos_icon(CatmosIcon::AlertTriangle, 17.0, c.danger))
                        .child(
                            div()
                                .text_size(theme.font_size_title())
                                .font_weight(FontWeight::BOLD)
                                .text_color(c.danger)
                                .child("Delete encrypted data"),
                        ),
                )
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child("Erases encrypted chats and device keys locally and asks the server to delete your encrypted chat account."),
                )
                .child(
                    div()
                        .id("backup-delete-encrypted-data")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .min_h(min_h)
                        .px(theme.space_4())
                        .rounded(theme.radius_md())
                        .bg(c.danger)
                        .text_color(c.on_accent)
                        .text_size(theme.font_size_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.request_delete_encrypted_data(cx);
                        }))
                        .child(catmos_icon(CatmosIcon::Trash, 15.0, c.on_accent))
                        .child("Delete encrypted data"),
                ),
        );

        div()
            .id("backup-settings-backdrop")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .p(theme.space_6())
            .bg(modal_backdrop_color(&theme))
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .id("backup-settings-card")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(740.0))
                    .max_h(px(680.0))
                    .rounded_2xl()
                    .overflow_hidden()
                    .bg(theme.modal_surface_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.modal_shadow())
                    .text_color(c.text_primary)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(theme.space_5())
                            .py(theme.space_3())
                            .bg(theme.glass_header_bg())
                            .border_b_1()
                            .border_color(hairline)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_3())
                                    .child(
                                        div()
                                            .id("backup-back-settings")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(4.0))
                                            .min_h(min_h)
                                            .px(theme.space_2())
                                            .rounded(theme.radius_sm())
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.accent_text)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.back_to_settings(cx);
                                            }))
                                            .child(catmos_icon(
                                                CatmosIcon::ChevronLeft,
                                                15.0,
                                                c.accent_text,
                                            ))
                                            .child("Settings"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(theme.space_2())
                                            .child(catmos_icon(
                                                CatmosIcon::ShieldCheck,
                                                18.0,
                                                c.encryption_shield,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_title())
                                                    .font_weight(FontWeight::BOLD)
                                                    .child("Encrypted backup & devices"),
                                            ),
                                    ),
                            )
                            .child(render_icon_close_button("backup-close", &theme).on_click(
                                cx.listener(|this, _ev, _window, cx| {
                                    this.close(cx);
                                }),
                            )),
                    )
                    .child(scroll),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn device_count_uses_the_right_plural() {
        assert_eq!(active_device_label(0), "0 active devices");
        assert_eq!(active_device_label(1), "1 active device");
        assert_eq!(active_device_label(2), "2 active devices");
    }

    fn sample_device(id: &str, name: &str, is_current: bool, status: &str) -> RegisteredDeviceInfo {
        RegisteredDeviceInfo {
            device_id: id.to_string(),
            device_name: Some(name.to_string()),
            signature_public_key: vec![1, 2, 3, 4],
            key_id: format!("key-{id}"),
            auth_generation: 1,
            status: status.to_string(),
            created_at: "2026-12-23T09:00:00Z".to_string(),
            last_active_at: Some("2026-12-23T10:00:00Z".to_string()),
            dormant_at: None,
            labyrinth_device_key_hex: Some("deadbeef".to_string()),
            is_current_device: is_current,
            unrecognized: false,
            predates_this_device: false,
            admitted_this_device: false,
        }
    }

    #[gpui::test]
    async fn backup_follows_only_the_verified_personal_session(cx: &mut TestAppContext) {
        use crate::state::GroupSessionChatState;
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let engine = DesktopEngine::new(tmp.path().to_owned(), Arc::new(NoopBrowser));
        let group = "did:plc:aaaaaaaaaaaaaaaaaaaaaaaa";
        let member = "did:plc:bbbbbbbbbbbbbbbbbbbbbbbb";
        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |auth, cx| {
                auth.set_user(
                    AuthResponse {
                        did: group.into(),
                        handle: "group.test".into(),
                        display_name: None,
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: Some(member.into()),
                    },
                    cx,
                )
            });
            stores
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            BackupSettingsView::new_with_auto_load(window, cx, false)
        });
        assert!(view.read_with(cx, |v, _| v.active_did.is_none()));
        stores.workspaces.update(cx, |ws, cx| {
            ws.set_active_group_session(Some((group.into(), member.into())), cx);
            ws.set_group_session_chat_state(GroupSessionChatState::CheckingMemberSession, cx);
        });
        assert!(view.read_with(cx, |v, _| v.active_did.is_none()));
        view.update(cx, |_, cx| {
            crate::state::dispatch_desktop_event(
                catmos_desktop_core::DesktopEvent::PlatformChange(
                    catbird_mls::client::PlatformChangeEvent::LabyrinthStatusChanged {
                        epoch_seq: 1,
                    },
                ),
                cx,
            );
            // No member session yet. A group event must not start enrollment.
            assert!(stores.enrollment.read(cx).current.did.is_empty());
        });
        stores.workspaces.update(cx, |ws, cx| {
            ws.set_group_session_chat_state(GroupSessionChatState::Ready, cx)
        });
        assert_eq!(
            view.read_with(cx, |v, _| v.active_did.clone()).as_deref(),
            Some(member)
        );
        view.update(cx, |v, cx| {
            v.request_delete_encrypted_data(cx);
            assert!(v.pending_confirm.is_none());
            assert!(v.error_banner().is_some());
            v.set_generated_recovery_code_for_test("fixture".into(), cx);
        });
        stores.workspaces.update(cx, |ws, cx| {
            ws.set_group_session_chat_state(GroupSessionChatState::CheckingMemberSession, cx)
        });
        assert!(view.read_with(cx, |v, _| v.active_did.is_none()
            && v.generated_recovery_code().is_none()));
    }

    #[gpui::test]
    async fn backup_settings_blocks_self_device_revoke_and_formats_recovery_code_10x4(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.keep(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |auth, cx| {
                auth.set_user(
                    AuthResponse {
                        did: "did:plc:alice0000000000000000001".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: None,
                        granted_scopes: Vec::new(),
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores
                .ui
                .update(cx, |ui, cx| ui.open_modal(ActiveModal::BackupSettings, cx));
        });

        let (view, cx) = cx.add_window_view(|window, cx| {
            BackupSettingsView::new_with_auto_load(window, cx, false)
        });

        // 1. Recovery code 10x4 formatting + copy + saved text contract.
        let raw_40 = "AAAA-BBBB CCCC-DDDD EEEE-FFFF 1111-2222 3333-4444";
        let groups = format_recovery_code_10x4(raw_40);
        assert_eq!(groups.len(), 10);
        assert_eq!(groups[0], "AAAA");
        assert_eq!(groups[9], "4444");

        // 2. Pure self-revoke guard blocks current device (case-insensitive & flag-based).
        assert_eq!(
            can_revoke_device("DEV-CURRENT", Some("dev-current"), false),
            Err(SELF_REVOKE_GUARD_MESSAGE)
        );
        assert_eq!(
            can_revoke_device("dev-current", None, true),
            Err(SELF_REVOKE_GUARD_MESSAGE)
        );
        assert!(can_revoke_device("dev-other", Some("dev-current"), false).is_ok());

        // 3. Seed BackupSettingsView with LabyrinthBackupStatus (archive_established + recovery_generation)
        // and multi-device list, then verify self-revoke guard vs sibling revoke confirmation.
        view.update_in(cx, |backup, _window, cx| {
            backup.set_state_for_test(
                Some(LabyrinthBackupStatus {
                    backup_enabled: true,
                    archive_established: true,
                    mailbox_space_uri: catbird_mls::client::personal_mailbox_space_uri(
                        "did:plc:alice0000000000000000001",
                    ),
                    has_recovery_code: true,
                    has_passkey_prf: false,
                    recovery_needs_attention: false,
                    recovery_generation: 3,
                    epoch_seq: 7,
                    active_device_ids: vec![
                        "dev-current".to_string(),
                        "dev-sibling".to_string(),
                    ],
                    recovery_method_stale: false,
                    rotation_exclusions: Vec::new(),
                    pending_directory_epoch: None,
                    directory_publication_stalled: false,
                    directory_publication_retry_count: 0,
                    directory_publication_error: None,
                }),
                Some("dev-current".to_string()),
                vec![
                    sample_device("dev-sibling", "MacBook Air", false, "active"),
                    sample_device("dev-current", "MacBook Pro", true, "active"),
                ],
                cx,
            );

            // Current device sorts first.
            assert_eq!(backup.devices()[0].device_id, "dev-current");
            assert_eq!(backup.status().unwrap().recovery_generation, 3);
            assert!(backup.status().unwrap().archive_established);

            // Self-revoke MUST be rejected without opening confirmation.
            assert!(!backup.request_revoke_device("dev-current", cx));
            assert_eq!(backup.error_banner(), Some(SELF_REVOKE_GUARD_MESSAGE));
            assert!(backup.pending_confirm.is_none());

            // Sibling device revoke opens confirmation cleanly.
            assert!(backup.request_revoke_device("dev-sibling", cx));
            assert!(matches!(
                backup.pending_confirm,
                Some(BackupConfirm::RevokeDevice { ref device_id, .. }) if device_id == "dev-sibling"
            ));
            backup.cancel_confirm(cx);

            // Rotation of existing recovery code opens confirmation first.
            backup.request_generate_or_rotate_recovery_code(cx);
            assert_eq!(
                backup.pending_confirm,
                Some(BackupConfirm::RotateRecoveryCode)
            );
            backup.cancel_confirm(cx);

            // Recovery code display, 10x4 formatting, copy, and .txt payload generation work cleanly.
            backup.set_generated_recovery_code_for_test(raw_40.to_string(), cx);
            backup.copy_recovery_code(cx);
            assert!(
                backup
                    .recovery_action_status
                    .as_deref()
                    .is_some_and(|s| s.contains("copied"))
            );
            let txt = WelcomeFlow::recovery_file_text(raw_40, "alice.bsky.social");
            assert!(txt.contains("AAAA BBBB CCCC DDDD EEEE FFFF 1111 2222 3333 4444"));
            assert!(txt.contains("@alice.bsky.social"));

            // Delete Encrypted Data opens explicit confirmation.
            backup.request_delete_encrypted_data(cx);
            assert_eq!(
                backup.pending_confirm,
                Some(BackupConfirm::DeleteEncryptedData)
            );
            backup.cancel_confirm(cx);

            // Back to settings switches modal cleanly.
            backup.back_to_settings(cx);
            assert_eq!(
                AppStores::global(cx).ui.read(cx).active_modal,
                ActiveModal::Settings(SettingsTab::Account)
            );
        });
        cx.refresh().unwrap();

        // Generating a recovery code while NeedsRestore is blocked cleanly.
        cx.update(|_window, cx| {
            AppStores::global(cx)
                .enrollment
                .clone()
                .update(cx, |e, cx| {
                    e.set(
                        crate::state::ChatEnrollment {
                            did: "did:plc:alice0000000000000000001".to_string(),
                            state: crate::state::ChatEnrollmentState::NeedsRestore,
                            ..Default::default()
                        },
                        cx,
                    );
                });
        });
        view.update_in(cx, |backup, _window, cx| {
            backup.request_generate_or_rotate_recovery_code(cx);
            assert!(
                backup
                    .error_banner()
                    .is_some_and(|msg| msg.contains("unlocked with your existing backup first"))
            );
            assert!(backup.pending_confirm.is_none());
        });
        cx.refresh().unwrap();
    }
}
