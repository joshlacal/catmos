//! Welcome / Labyrinth onboarding wizard (`WelcomeView`) and pure `WelcomeFlow`
//! state machine matching `catmos/src/lib/components/welcome/welcome-flow.ts`.
//!
//! Covers `checking`/`enrolling`, `BlockedCard` (`blocked_spaces`,
//! `blocked_scopes`, `error`), multi-step wizard (`hello` -> `restore` ->
//! `people` -> `protect` -> `done`), 40-char recovery code display/copy/save-`.txt`
//! (`prompt_for_new_path`)/entry, and 6-digit OTC device pairing with Session ID copy.

use std::path::PathBuf;

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    WindowControlArea, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};
use rand::RngExt;

use crate::assets::{CatmosIcon, catbird_brand_mark, catmos_icon};
use crate::runtime;
use crate::state::AppStores;
use crate::state::auth::{logout_flow, upgrade_scopes_flow};
use crate::state::enrollment::{
    ChatEnrollment, ChatEnrollmentState, ensure_chat_enrolled, refresh_chat_enrollment,
};
use crate::state::ui::AppRoute;
use crate::state::workspaces::effective_mls_did;
use crate::theme::{CatbirdTheme, ThemeScheme};

fn scheme_icon(scheme: ThemeScheme) -> CatmosIcon {
    match scheme {
        ThemeScheme::System => CatmosIcon::Monitor,
        ThemeScheme::Light => CatmosIcon::Sun,
        ThemeScheme::Dim => CatmosIcon::Moon,
        ThemeScheme::TrueBlack => CatmosIcon::Sparkles,
    }
}

/// Ordered steps in the Catbird Chat onboarding wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WelcomeStep {
    Hello,
    People,
    Protect,
    Restore,
    Done,
}

impl WelcomeStep {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hello => "Welcome",
            Self::People => "Your people",
            Self::Protect => "Back up",
            Self::Restore => "Restore",
            Self::Done => "Done",
        }
    }

    pub fn from_query(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hello" => Some(Self::Hello),
            "people" => Some(Self::People),
            "protect" => Some(Self::Protect),
            "restore" => Some(Self::Restore),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// Pure helpers mirroring `catmos/src/lib/components/welcome/welcome-flow.ts`.
pub struct WelcomeFlow;

impl WelcomeFlow {
    pub fn is_chat_ready(e: &ChatEnrollment) -> bool {
        e.is_usable()
    }

    pub fn is_blocked_state(e: &ChatEnrollment) -> bool {
        e.is_blocked()
    }

    pub fn is_classified(e: &ChatEnrollment) -> bool {
        e.is_classified()
    }

    /// Plain-English reason creating new backup protection is blocked, or `None` if allowed.
    pub fn backup_creation_blocked_message(e: &ChatEnrollment) -> Option<&'static str> {
        if e.state == ChatEnrollmentState::NeedsRestore {
            Some(
                "This device must be unlocked with your existing backup first. Restore it, then you can add protection.",
            )
        } else {
            None
        }
    }

    /// Plan for a `?step=protect` deep link, or `None` when not applicable.
    pub fn deep_link_plan(e: &ChatEnrollment, requested: Option<&str>) -> Option<Vec<WelcomeStep>> {
        if requested != Some("protect") {
            return None;
        }
        if !Self::is_chat_ready(e) || e.protected {
            return None;
        }
        Some(vec![WelcomeStep::Protect, WelcomeStep::Done])
    }

    /// Computes the ordered onboarding step list for `e`.
    pub fn compute_plan(e: &ChatEnrollment) -> Vec<WelcomeStep> {
        if e.state == ChatEnrollmentState::NeedsRestore {
            return vec![
                WelcomeStep::Hello,
                WelcomeStep::Restore,
                WelcomeStep::People,
                WelcomeStep::Done,
            ];
        }
        if e.protected {
            vec![WelcomeStep::Hello, WelcomeStep::People, WelcomeStep::Done]
        } else {
            vec![
                WelcomeStep::Hello,
                WelcomeStep::People,
                WelcomeStep::Protect,
                WelcomeStep::Done,
            ]
        }
    }

    pub fn resolve_start_step(plan: &[WelcomeStep], requested: Option<WelcomeStep>) -> WelcomeStep {
        if let Some(req) = requested
            && plan.contains(&req)
        {
            return req;
        }
        plan.first().copied().unwrap_or(WelcomeStep::Hello)
    }

    pub fn next_step(plan: &[WelcomeStep], current: WelcomeStep) -> WelcomeStep {
        let Some(idx) = plan.iter().position(|s| *s == current) else {
            return plan.first().copied().unwrap_or(WelcomeStep::Hello);
        };
        let next_idx = (idx + 1).min(plan.len().saturating_sub(1));
        plan.get(next_idx).copied().unwrap_or(current)
    }

    /// Letters and digits only, so pasted codes with spaces/dashes normalize cleanly.
    pub fn clean_recovery_code(code: &str) -> String {
        code.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
    }

    /// The 40-character recovery code split into 10 groups of 4.
    pub fn group_recovery_code(code: &str) -> Vec<String> {
        let clean = Self::clean_recovery_code(code);
        clean
            .as_bytes()
            .chunks(4)
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect()
    }

    pub fn format_recovery_code(code: &str) -> String {
        Self::group_recovery_code(code).join(" ")
    }

    /// Contents of the saved `.txt` recovery-code file.
    pub fn recovery_file_text(code: &str, handle: &str) -> String {
        format!(
            "Catbird Chat recovery code\n\nAccount: @{handle}\n\n{}\n\n\
Keep this somewhere safe and private, like a password manager.\n\
Anyone with this code and access to your Bluesky account can read your backed-up chats.\n\
If you lose it and your devices, your chat history cannot be recovered.\n",
            Self::format_recovery_code(code)
        )
    }

    pub fn recovery_file_name(handle: &str) -> String {
        let safe: String = handle
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!("catbird-chat-recovery-code-{safe}.txt")
    }

    /// Display form of a 6-digit pairing code: `123 456`.
    pub fn format_pairing_code(code: &str) -> String {
        let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 6 {
            format!("{} {}", &digits[..3], &digits[3..])
        } else {
            digits
        }
    }

    /// Extracts the first host-like token from an error message (e.g. `bsky.social`).
    pub fn host_from_message(message: Option<&str>) -> Option<String> {
        let msg = message?;
        for raw_token in msg.split_whitespace() {
            let token = raw_token
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
            let token = token
                .strip_prefix("https://")
                .or_else(|| token.strip_prefix("http://"))
                .unwrap_or(token)
                .split('/')
                .next()
                .unwrap_or(token);
            let labels: Vec<&str> = token.split('.').collect();
            if labels.len() >= 2
                && labels.last().is_some_and(|tld| {
                    tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
                })
                && labels.iter().all(|l| {
                    !l.is_empty()
                        && l.as_bytes()[0].is_ascii_alphanumeric()
                        && l.as_bytes()[l.len() - 1].is_ascii_alphanumeric()
                        && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Some(token.to_ascii_lowercase());
            }
        }
        None
    }

    /// Converts backend backup errors into plain English without leaking protocol jargon.
    pub fn plain_backup_message(raw: &str, fallback: &str) -> String {
        let text = crate::state::auth::strip_recovery_prefix(raw).trim();
        if text.is_empty() {
            return fallback.to_string();
        }
        let lower = text.to_ascii_lowercase();
        if lower.contains("checksum")
            || lower.contains("invalid recovery code")
            || lower.contains("bad recovery")
        {
            return "That recovery code does not look right. Check it for typos and try again."
                .to_string();
        }
        if lower.contains("no backup") || lower.contains("no archive") {
            return "We could not find a backup that matches. Check that the code is from this Bluesky account."
                .to_string();
        }
        if lower.contains("expired") || lower.contains("session not found") {
            return "That code has expired. Start again to get a new one.".to_string();
        }
        if lower.contains("insufficient_permissions") || lower.contains("insufficient permissions")
        {
            return "Catbird Chat needs one more permission from Bluesky. Sign in again to grant it."
                .to_string();
        }
        text.replace("Labyrinth", "encrypted backup")
            .replace("PRF", "passkey")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreMode {
    Choose,
    Code,
    Pair,
}

#[derive(Debug, Clone)]
struct DevicePairingOffer {
    code: String,
    formatted_code: String,
    session_id_hex: String,
}

fn random_six_digit_code() -> String {
    let n: u32 = rand::rng().random_range(0..1_000_000);
    format!("{n:06}")
}

/// Interactive Welcome / Labyrinth onboarding view.
pub struct WelcomeView {
    active_did: Option<String>,
    frozen_plan: Option<Vec<WelcomeStep>>,
    step: WelcomeStep,
    protect_code: String,
    protect_saved_checked: bool,
    protect_status: String,
    protect_busy: bool,
    protect_error: Option<String>,
    restore_mode: RestoreMode,
    restore_busy: bool,
    restore_error: Option<String>,
    restore_code_input: Entity<InputState>,
    pairing_offer: Option<DevicePairingOffer>,
    pairing_waiting: bool,
    pairing_copied: String,
    pairing_error: Option<String>,
    blocked_busy: bool,
    blocked_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl WelcomeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let restore_code_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("XXXX XXXX XXXX …"));

        let stores = AppStores::global(cx).clone();
        let initial_did = effective_mls_did(cx);
        let auth_sub = cx.observe(&stores.auth, |this, _, cx| {
            this.sync_chat_actor(cx);
            cx.notify();
        });
        let workspace_sub = cx.observe(&stores.workspaces, |this, _, cx| this.sync_chat_actor(cx));
        let enrollment_sub = cx.observe(&stores.enrollment, |this, _, cx| {
            this.apply_protection_link(cx);
            cx.notify();
        });
        let route_sub = cx.observe(&stores.ui, |this, _, cx| {
            if this.apply_protection_link(cx) {
                cx.notify();
            }
        });
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let input_sub = cx.subscribe_in(
            &restore_code_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    if this.restore_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_restore_code(cx);
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );

        let mut view = Self {
            active_did: initial_did,
            frozen_plan: None,
            step: WelcomeStep::Hello,
            protect_code: String::new(),
            protect_saved_checked: false,
            protect_status: String::new(),
            protect_busy: false,
            protect_error: None,
            restore_mode: RestoreMode::Choose,
            restore_busy: false,
            restore_error: None,
            restore_code_input,
            pairing_offer: None,
            pairing_waiting: false,
            pairing_copied: String::new(),
            pairing_error: None,
            blocked_busy: false,
            blocked_error: None,
            _subscriptions: vec![
                auth_sub,
                workspace_sub,
                enrollment_sub,
                route_sub,
                prefs_sub,
                input_sub,
            ],
        };
        view.apply_protection_link(cx);
        view
    }

    fn sync_chat_actor(&mut self, cx: &mut Context<Self>) {
        let next_did = effective_mls_did(cx);
        if self.active_did != next_did {
            self.active_did = next_did;
            self.reset_wizard_state();
            cx.notify();
        }
    }

    // Enrollment and the route can arrive in either order, or both before the view opens.
    fn apply_protection_link(&mut self, cx: &App) -> bool {
        let stores = AppStores::global(cx);
        let ui = stores.ui.read(cx);
        if self.frozen_plan.is_some()
            || ui.route != AppRoute::Welcome
            || ui.welcome_step_override != Some(WelcomeStep::Protect)
        {
            return false;
        }
        let enrollment = &stores.enrollment.read(cx).current;
        let Some(plan) = WelcomeFlow::deep_link_plan(enrollment, Some("protect")) else {
            return false;
        };
        self.step = WelcomeFlow::resolve_start_step(&plan, ui.welcome_step_override);
        self.frozen_plan = Some(plan);
        true
    }

    fn reset_wizard_state(&mut self) {
        self.frozen_plan = None;
        self.step = WelcomeStep::Hello;
        self.protect_code.clear();
        self.protect_saved_checked = false;
        self.protect_status.clear();
        self.protect_busy = false;
        self.protect_error = None;
        self.restore_mode = RestoreMode::Choose;
        self.restore_busy = false;
        self.restore_error = None;
        self.pairing_offer = None;
        self.pairing_waiting = false;
        self.pairing_copied.clear();
        self.pairing_error = None;
        self.blocked_busy = false;
        self.blocked_error = None;
    }

    pub fn current_step(&self) -> WelcomeStep {
        self.step
    }

    pub fn current_plan(&self, cx: &App) -> Vec<WelcomeStep> {
        if let Some(frozen) = &self.frozen_plan {
            return frozen.clone();
        }
        WelcomeFlow::compute_plan(&AppStores::global(cx).enrollment.read(cx).current)
    }

    pub fn advance_from_hello(&mut self, cx: &mut Context<Self>) {
        let enrollment = AppStores::global(cx).enrollment.read(cx).current.clone();
        if !WelcomeFlow::is_classified(&enrollment) {
            return;
        }
        let plan = WelcomeFlow::compute_plan(&enrollment);
        self.step = WelcomeFlow::next_step(&plan, WelcomeStep::Hello);
        self.frozen_plan = Some(plan);
        cx.notify();
    }

    pub fn advance_step(&mut self, cx: &mut Context<Self>) {
        let plan = self.current_plan(cx);
        if self.frozen_plan.is_none() {
            self.frozen_plan = Some(plan.clone());
        }
        self.step = WelcomeFlow::next_step(&plan, self.step);
        cx.notify();
    }

    pub fn finish_welcome(&mut self, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        if let Some(did) = effective_mls_did(cx) {
            stores.prefs.update(cx, |prefs, cx| {
                let _ = prefs.set_welcome_completed(&did, true, cx);
            });
        }
        stores.ui.update(cx, |ui, cx| {
            ui.welcome_step_override = None;
            ui.set_route(AppRoute::Workspace, cx);
        });
        self.reset_wizard_state();
        cx.notify();
    }

    fn handle_sign_out(&mut self, cx: &mut Context<Self>) {
        logout_flow(cx);
    }

    /// Whether a browser permission request is still waiting for its answer.
    fn permission_request_pending(&self, cx: &App) -> bool {
        AppStores::global(cx).auth.read(cx).waiting_for_oauth
    }

    fn blocked_error_text(&self, cx: &App) -> Option<String> {
        self.blocked_error
            .clone()
            .or_else(|| AppStores::global(cx).auth.read(cx).error.clone())
    }

    fn handle_upgrade_scopes(&mut self, cx: &mut Context<Self>) {
        self.blocked_error = None;
        if let Err(err) = upgrade_scopes_flow(cx) {
            self.blocked_error = Some(WelcomeFlow::plain_backup_message(
                &err,
                "Could not open Bluesky authorization.",
            ));
        }
        cx.notify();
    }

    fn handle_retry_blocked(&mut self, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        let Some(did) = effective_mls_did(cx) else {
            return;
        };
        let state = stores.enrollment.read(cx).current.state;
        self.blocked_busy = true;
        self.blocked_error = None;
        if matches!(
            state,
            ChatEnrollmentState::Error | ChatEnrollmentState::BlockedSpaces
        ) {
            let scopes = stores.enrollment.read(cx).scopes_for(&did);
            ensure_chat_enrolled(did, scopes, cx);
        } else {
            refresh_chat_enrollment(did, cx);
        }
        self.blocked_busy = false;
        cx.notify();
    }

    fn create_recovery_code(&mut self, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        let enrollment = stores.enrollment.read(cx).current.clone();
        if let Some(blocked) = WelcomeFlow::backup_creation_blocked_message(&enrollment) {
            self.protect_error = Some(blocked.to_string());
            cx.notify();
            return;
        }
        let Some(did) = effective_mls_did(cx) else {
            return;
        };
        self.protect_busy = true;
        self.protect_error = None;
        cx.notify();

        let engine = stores.engine.clone();
        let did_for_task = did.clone();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_setup_recovery_code(did_for_task).await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor { return; }
                view.protect_busy = false;
                match outcome {
                    Ok(Ok(code)) if !code.trim().is_empty() => {
                        view.protect_code = code;
                        view.protect_saved_checked = false;
                        view.protect_status.clear();
                        view.protect_error = None;
                        refresh_chat_enrollment(did, cx);
                    }
                    Ok(Ok(_)) => {
                        view.protect_error =
                            Some("We could not create a recovery code. Try again.".to_string());
                    }
                    Ok(Err(err)) => {
                        view.protect_error = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "We could not create a recovery code. Check your connection and try again.",
                        ));
                    }
                    Err(join_err) => {
                        view.protect_error = Some(format!("Recovery code task failed: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_recovery_code(&mut self, cx: &mut Context<Self>) {
        let formatted = WelcomeFlow::format_recovery_code(&self.protect_code);
        cx.write_to_clipboard(ClipboardItem::new_string(formatted));
        self.protect_status = "Copied to your clipboard.".to_string();
        cx.notify();
    }

    fn save_recovery_code_file(&mut self, cx: &mut Context<Self>) {
        let handle = AppStores::global(cx)
            .auth
            .read(cx)
            .user
            .as_ref()
            .map(|u| u.handle.clone())
            .unwrap_or_else(|| "account".to_string());
        let suggested = WelcomeFlow::recovery_file_name(&handle);
        let content = WelcomeFlow::recovery_file_text(&self.protect_code, &handle);
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));

        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let status = match result {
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
                view.protect_status = status;
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_restore_code(&mut self, cx: &mut Context<Self>) {
        let cleaned = WelcomeFlow::clean_recovery_code(&self.restore_code_input.read(cx).value());
        if cleaned.is_empty() {
            self.restore_error = Some("Enter your recovery code.".to_string());
            cx.notify();
            return;
        }
        let stores = AppStores::global(cx).clone();
        let Some(did) = effective_mls_did(cx) else {
            return;
        };
        self.restore_busy = true;
        self.restore_error = None;
        cx.notify();

        let engine = stores.engine.clone();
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
                view.restore_busy = false;
                match outcome {
                    Ok(Ok(_)) => {
                        refresh_chat_enrollment(did, cx);
                        view.advance_step(cx);
                    }
                    Ok(Err(err)) => {
                        view.restore_error = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "We could not restore with that code. Check it and try again.",
                        ));
                    }
                    Err(join_err) => {
                        view.restore_error = Some(format!("Restore task failed: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_device_pairing(&mut self, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        let Some(did) = effective_mls_did(cx) else {
            return;
        };
        let is_needs_restore =
            stores.enrollment.read(cx).current.state == ChatEnrollmentState::NeedsRestore;

        self.restore_mode = RestoreMode::Pair;
        self.pairing_offer = None;
        self.pairing_error = None;
        self.pairing_copied.clear();
        cx.notify();

        let engine = stores.engine.clone();
        let code = random_six_digit_code();
        let task = runtime::spawn(cx, async move {
            match engine.labyrinth_start_otc(did.clone(), code.clone()).await {
                Ok(started) => Ok(DevicePairingOffer {
                    formatted_code: WelcomeFlow::format_pairing_code(&code),
                    code,
                    session_id_hex: started.session_id_hex,
                }),
                Err(live_err) => {
                    if is_needs_restore {
                        return Err(live_err);
                    }
                    let offer = engine.labyrinth_initiate_otc(did).await?;
                    Ok(DevicePairingOffer {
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
                if view.active_did != actor {
                    return;
                }
                match outcome {
                    Ok(Ok(offer)) => {
                        view.pairing_offer = Some(offer);
                        view.pairing_error = None;
                    }
                    Ok(Err(err)) => {
                        view.pairing_error = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "We could not start linking. Check your connection and try again.",
                        ));
                    }
                    Err(join_err) => {
                        view.pairing_error = Some(format!("Pairing start failed: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn complete_device_pairing(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.pairing_offer.clone() else {
            return;
        };
        let stores = AppStores::global(cx).clone();
        let Some(did) = effective_mls_did(cx) else {
            return;
        };
        self.pairing_waiting = true;
        self.pairing_error = None;
        cx.notify();

        let engine = stores.engine.clone();
        let did_for_task = did.clone();
        let code = offer.code.trim().to_string();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_complete_otc(did_for_task, code).await
        });

        let actor = self.active_did.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.active_did != actor { return; }
                view.pairing_waiting = false;
                match outcome {
                    Ok(Ok(_)) => {
                        refresh_chat_enrollment(did, cx);
                        view.advance_step(cx);
                    }
                    Ok(Err(err)) => {
                        view.pairing_error = Some(WelcomeFlow::plain_backup_message(
                            &err,
                            "Linking did not finish. Make sure your other device is open and unlocked, then try again.",
                        ));
                    }
                    Err(join_err) => {
                        view.pairing_error = Some(format!("Pairing completion failed: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_session_id(&mut self, cx: &mut Context<Self>) {
        if let Some(offer) = &self.pairing_offer
            && !offer.session_id_hex.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(offer.session_id_hex.clone()));
            self.pairing_copied = "Copied to your clipboard.".to_string();
            cx.notify();
        }
    }

    fn render_theme_switcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let current_scheme =
            ThemeScheme::from_pref_str(&AppStores::global(cx).prefs.read(cx).preferences().scheme);
        let min_h = theme.min_hit_target();
        let hover_bg = theme.hover_surface();

        div()
            .flex()
            .flex_row()
            .w_full()
            .p(theme.space_1())
            .gap(theme.space_1())
            .bg(theme.floating_pill_bg())
            .border_1()
            .border_color(theme.hairline_subtle())
            .rounded(theme.radius_md())
            .shadow(theme.floating_shadow())
            .children(ThemeScheme::ALL.into_iter().map(|scheme| {
                let selected = scheme == current_scheme;
                let id = SharedString::from(format!("welcome-scheme-{}", scheme.as_pref_str()));
                let fg = if selected {
                    c.on_accent
                } else {
                    c.text_secondary
                };
                div()
                    .id(id)
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .min_h(min_h)
                    .px(theme.space_2())
                    .rounded(theme.radius_sm())
                    .cursor_pointer()
                    .text_color(fg)
                    .text_size(theme.font_size_caption())
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .when(selected, |el| {
                        el.bg(c.accent).shadow(theme.floating_shadow())
                    })
                    .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                        let prefs = AppStores::global(cx).prefs.clone();
                        prefs.update(cx, |p, cx| p.set_scheme(scheme, cx));
                    }))
                    .child(catmos_icon(scheme_icon(scheme), 14.0, fg))
                    .child(scheme.label())
            }))
    }

    fn render_blocked_card(
        &self,
        enrollment: &ChatEnrollment,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let host_note = WelcomeFlow::host_from_message(enrollment.message.as_deref())
            .map(|h| format!(" ({h})"))
            .unwrap_or_default();

        let (title, lede, primary_label, is_upgrade, badge_icon, badge_color) = match enrollment
            .state
        {
            ChatEnrollmentState::BlockedSpaces => (
                "Your Bluesky server can't store encrypted backups yet".to_string(),
                format!(
                    "Catbird Chat keeps your history in ATProto Spaces on your own server. \
                     Yours{host_note} doesn't support Spaces yet. Once it does, sign in again and you're good to go."
                ),
                if self.blocked_busy {
                    "Checking…"
                } else {
                    "Check again"
                },
                false,
                CatmosIcon::ShieldAlert,
                c.warning,
            ),
            ChatEnrollmentState::BlockedScopes => (
                "One more permission".to_string(),
                "Catbird Chat needs permission to keep your encrypted backup in your Bluesky account."
                    .to_string(),
                // Pressing again replaces the pending request, so a closed
                // browser tab is never a dead end.
                if self.permission_request_pending(cx) {
                    "Open Bluesky again"
                } else {
                    "Continue to Bluesky"
                },
                true,
                CatmosIcon::Lock,
                c.accent_text,
            ),
            _ => (
                "Setup hit a snag".to_string(),
                enrollment
                    .message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(
                        "We could not finish setting up Catbird Chat. Check your connection and try again.",
                    )
                    .to_string(),
                if self.blocked_busy {
                    "Trying again…"
                } else {
                    "Retry"
                },
                false,
                CatmosIcon::AlertTriangle,
                c.danger,
            ),
        };

        let mut card = div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(44.0))
                    .h(px(44.0))
                    .rounded(theme.radius_md())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .child(catmos_icon(badge_icon, 20.0, badge_color)),
            )
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .child(title),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .child(lede),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .id("welcome-blocked-primary")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(theme.space_2())
                            .w_full()
                            .min_h(min_h)
                            .px(theme.space_4())
                            .rounded(theme.radius_md())
                            .bg(theme.bubble_outgoing_gradient())
                            .shadow(theme.floating_shadow())
                            .text_color(c.on_accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.accent_hover))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                if is_upgrade {
                                    this.handle_upgrade_scopes(cx);
                                } else {
                                    this.handle_retry_blocked(cx);
                                }
                            }))
                            .child(primary_label)
                            .child(catmos_icon(
                                if is_upgrade {
                                    CatmosIcon::ExternalLink
                                } else {
                                    CatmosIcon::RefreshCw
                                },
                                15.0,
                                c.on_accent,
                            )),
                    )
                    .child(
                        div()
                            .id("welcome-blocked-signout")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(theme.space_2())
                            .w_full()
                            .min_h(min_h)
                            .px(theme.space_4())
                            .rounded(theme.radius_md())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_color(c.text_primary)
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.handle_sign_out(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::LogOut, 15.0, c.text_secondary))
                            .child("Sign out"),
                    ),
            );

        if let Some(err) = self.blocked_error_text(cx) {
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.danger_bg)
                    .text_color(c.danger)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 15.0, c.danger))
                    .child(err),
            );
        }

        card.into_any_element()
    }

    fn render_step_hello(
        &self,
        display_name: String,
        classified: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();

        div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .child(format!("Hi, {display_name}!")),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .child("You're in. Catbird Chat is private messaging for the people you follow on Bluesky."),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if classified {
                        c.encryption_shield
                    } else {
                        c.text_secondary
                    })
                    .child(catmos_icon(
                        if classified {
                            CatmosIcon::ShieldCheck
                        } else {
                            CatmosIcon::Lock
                        },
                        16.0,
                        if classified {
                            c.encryption_shield
                        } else {
                            c.text_secondary
                        },
                    ))
                    .child(if classified {
                        "Encryption is ready on this device."
                    } else {
                        "Setting up encryption on this device…"
                    }),
            )
            .child(
                div()
                    .id("welcome-hello-next")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_2())
                    .w_full()
                    .min_h(min_h)
                    .px(theme.space_4())
                    .rounded(theme.radius_md())
                    .text_color(if classified {
                        c.on_accent
                    } else {
                        c.text_secondary
                    })
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .when(classified, |el| {
                        el.bg(theme.bubble_outgoing_gradient())
                            .shadow(theme.floating_shadow())
                            .hover(move |s| s.bg(c.accent_hover))
                    })
                    .when(!classified, |el| {
                        el.bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                    })
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.advance_from_hello(cx);
                    }))
                    .child(if classified {
                        "Get started"
                    } else {
                        "Setting up…"
                    })
                    .when(classified, |el| {
                        el.child(catmos_icon(CatmosIcon::ArrowRight, 16.0, c.on_accent))
                    }),
            )
            .into_any_element()
    }

    fn render_step_restore(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        let mut container = div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .child("Welcome back"),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .child("Your chats are backed up. Unlock them on this device to pick up where you left off."),
            );

        if self.restore_busy {
            container = container.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.accent_soft)
                    .text_color(c.accent_text)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::RefreshCw, 14.0, c.accent_text))
                    .child("Restoring your chats…"),
            );
        }

        match self.restore_mode {
            RestoreMode::Choose => {
                container = container
                    .child(
                        div()
                            .id("welcome-restore-choose-code")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_3())
                            .w_full()
                            .min_h(min_h)
                            .p(theme.space_3())
                            .rounded(theme.radius_md())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .shadow(theme.floating_shadow())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.restore_mode = RestoreMode::Code;
                                this.restore_error = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_3())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(36.0))
                                            .h(px(36.0))
                                            .rounded(theme.radius_sm())
                                            .bg(theme.active_row_glass())
                                            .child(catmos_icon(
                                                CatmosIcon::Key,
                                                17.0,
                                                c.accent_text,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child("Enter recovery code"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_caption())
                                                    .text_color(c.text_secondary)
                                                    .child("The 40-character code you saved"),
                                            ),
                                    ),
                            )
                            .child(catmos_icon(
                                CatmosIcon::ChevronRight,
                                16.0,
                                c.text_secondary,
                            )),
                    )
                    .child(
                        div()
                            .id("welcome-restore-choose-pair")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_3())
                            .w_full()
                            .min_h(min_h)
                            .p(theme.space_3())
                            .rounded(theme.radius_md())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .shadow(theme.floating_shadow())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.begin_device_pairing(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_3())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(36.0))
                                            .h(px(36.0))
                                            .rounded(theme.radius_sm())
                                            .bg(theme.active_row_glass())
                                            .child(catmos_icon(
                                                CatmosIcon::Smartphone,
                                                17.0,
                                                c.accent_text,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child("Pair with another device"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_caption())
                                                    .text_color(c.text_secondary)
                                                    .child("Link with a device you already use"),
                                            ),
                                    ),
                            )
                            .child(catmos_icon(
                                CatmosIcon::ChevronRight,
                                16.0,
                                c.text_secondary,
                            )),
                    )
                    .child(
                        div()
                            .id("welcome-restore-signout")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .w_full()
                            .min_h(min_h)
                            .rounded(theme.radius_md())
                            .text_color(c.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.handle_sign_out(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::LogOut, 15.0, c.text_secondary))
                            .child("Sign out"),
                    );
            }
            RestoreMode::Code => {
                container = container
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(catmos_icon(CatmosIcon::Key, 14.0, c.text_secondary))
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child("Recovery code"),
                                    ),
                            )
                            .child(Input::new(&self.restore_code_input).h(min_h)),
                    )
                    .child(
                        div()
                            .id("welcome-restore-code-submit")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(theme.space_2())
                            .w_full()
                            .min_h(min_h)
                            .rounded(theme.radius_md())
                            .bg(theme.bubble_outgoing_gradient())
                            .shadow(theme.floating_shadow())
                            .text_color(c.on_accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.accent_hover))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.submit_restore_code(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::Lock, 15.0, c.on_accent))
                            .child("Restore")
                            .child(catmos_icon(CatmosIcon::ArrowRight, 15.0, c.on_accent)),
                    )
                    .child(
                        div()
                            .id("welcome-restore-code-back")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .w_full()
                            .min_h(min_h)
                            .rounded(theme.radius_md())
                            .text_color(c.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.restore_mode = RestoreMode::Choose;
                                this.restore_error = None;
                                cx.notify();
                            }))
                            .child(catmos_icon(CatmosIcon::ChevronLeft, 15.0, c.text_secondary))
                            .child("Back"),
                    );
            }
            RestoreMode::Pair => {
                if let Some(offer) = &self.pairing_offer {
                    let display_code = if offer.formatted_code.is_empty() {
                        WelcomeFlow::format_pairing_code(&offer.code)
                    } else {
                        offer.formatted_code.clone()
                    };
                    container = container.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w_full()
                            .p(theme.space_4())
                            .rounded(theme.radius_lg())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .shadow(theme.floating_shadow())
                            .text_size(theme.font_size_display())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child(display_code),
                    );
                    if !offer.session_id_hex.is_empty() {
                        container = container.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(theme.space_2())
                                .p(theme.space_2())
                                .rounded(theme.radius_md())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(theme.space_fine())
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .text_color(c.text_secondary)
                                                .child("Session ID"),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .text_color(c.text_primary)
                                                .child(offer.session_id_hex.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("welcome-pair-copy-session")
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(6.0))
                                        .min_h(min_h)
                                        .px(theme.space_3())
                                        .rounded(theme.radius_sm())
                                        .bg(theme.active_row_glass())
                                        .text_color(c.accent_text)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.copy_session_id(cx);
                                        }))
                                        .child(catmos_icon(CatmosIcon::Copy, 14.0, c.accent_text))
                                        .child("Copy"),
                                ),
                        );
                        if !self.pairing_copied.is_empty() {
                            container = container.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.encryption_shield)
                                    .child(catmos_icon(
                                        CatmosIcon::Check,
                                        14.0,
                                        c.encryption_shield,
                                    ))
                                    .child(self.pairing_copied.clone()),
                            );
                        }
                        container = container.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .child("On your other device open Settings → Encrypted backup → Link a device. Paste this Session ID, enter the 6-digit code, and choose Send code. Then come back here."),
                        );
                    } else {
                        container = container.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .child("On your other device open Settings → Encrypted backup → Link a device and enter this code."),
                        );
                    }

                    container = container.child(
                        div()
                            .id("welcome-pair-complete")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(theme.space_2())
                            .w_full()
                            .min_h(min_h)
                            .rounded(theme.radius_md())
                            .bg(theme.bubble_outgoing_gradient())
                            .shadow(theme.floating_shadow())
                            .text_color(c.on_accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.accent_hover))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.complete_device_pairing(cx);
                            }))
                            .child(catmos_icon(
                                if self.pairing_waiting {
                                    CatmosIcon::RefreshCw
                                } else {
                                    CatmosIcon::Check
                                },
                                15.0,
                                c.on_accent,
                            ))
                            .child(if self.pairing_waiting {
                                "Waiting for your other device…"
                            } else {
                                "I entered the code"
                            }),
                    );
                } else if self.pairing_error.is_none() {
                    container = container.child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Getting a code…"),
                    );
                }

                if let Some(err) = &self.pairing_error {
                    container = container.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .p(theme.space_3())
                            .rounded(theme.radius_md())
                            .bg(c.danger_bg)
                            .text_color(c.danger)
                            .text_size(theme.font_size_caption())
                            .child(catmos_icon(CatmosIcon::AlertTriangle, 15.0, c.danger))
                            .child(err.clone()),
                    );
                    if self.pairing_offer.is_none() {
                        container = container.child(
                            div()
                                .id("welcome-pair-retry")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(theme.space_2())
                                .w_full()
                                .min_h(min_h)
                                .rounded(theme.radius_md())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.begin_device_pairing(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::RefreshCw, 15.0, c.text_primary))
                                .child("Try again"),
                        );
                    }
                }

                container = container.child(
                    div()
                        .id("welcome-pair-back")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .w_full()
                        .min_h(min_h)
                        .rounded(theme.radius_md())
                        .text_color(c.text_secondary)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.restore_mode = RestoreMode::Choose;
                            this.pairing_error = None;
                            cx.notify();
                        }))
                        .child(catmos_icon(CatmosIcon::ChevronLeft, 15.0, c.text_secondary))
                        .child("Back"),
                );
            }
        }

        if let Some(err) = &self.restore_error
            && self.restore_mode != RestoreMode::Pair
        {
            container = container.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.danger_bg)
                    .text_color(c.danger)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 15.0, c.danger))
                    .child(err.clone()),
            );
        }

        container.into_any_element()
    }

    fn render_step_people(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();

        div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(44.0))
                    .h(px(44.0))
                    .rounded(theme.radius_md())
                    .bg(theme.active_row_glass())
                    .child(catmos_icon(CatmosIcon::Users, 21.0, c.accent_text)),
            )
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .child("Your Bluesky follows are your contacts"),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .child("No phone number, no new address book. Anyone you follow on Bluesky can be a chat away."),
            )
            .child(
                div()
                    .id("welcome-people-next")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_2())
                    .w_full()
                    .min_h(min_h)
                    .rounded(theme.radius_md())
                    .bg(theme.bubble_outgoing_gradient())
                    .shadow(theme.floating_shadow())
                    .text_color(c.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.accent_hover))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.advance_step(cx);
                    }))
                    .child("Continue")
                    .child(catmos_icon(CatmosIcon::ArrowRight, 16.0, c.on_accent)),
            )
            .into_any_element()
    }

    fn render_step_protect(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        let mut container = div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(44.0))
                    .h(px(44.0))
                    .rounded(theme.radius_md())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .child(catmos_icon(
                        CatmosIcon::ShieldCheck,
                        21.0,
                        c.encryption_shield,
                    )),
            )
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .child("Never lose a conversation"),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .child("Your chats are backed up to your own Bluesky account with ATProto Spaces, end-to-end encrypted. Only your devices can unlock them."),
            );

        if !self.protect_code.is_empty() {
            let groups = WelcomeFlow::group_recovery_code(&self.protect_code);
            let saved_checked = self.protect_saved_checked;

            container = container
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(theme.space_2())
                        .p(theme.space_3())
                        .rounded(theme.radius_md())
                        .bg(theme.floating_pill_bg())
                        .border_1()
                        .border_color(hairline)
                        .children(groups.into_iter().map(|group| {
                            div()
                                .px(theme.space_2())
                                .py(theme.space_1())
                                .rounded(theme.radius_xs())
                                .bg(theme.frosted_card_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_color(c.text_primary)
                                .text_size(theme.font_size_body())
                                .font_weight(FontWeight::SEMIBOLD)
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
                                .id("welcome-rc-copy")
                                .flex_1()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .rounded(theme.radius_md())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_color(c.text_primary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.copy_recovery_code(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Copy, 15.0, c.text_primary))
                                .child("Copy"),
                        )
                        .child(
                            div()
                                .id("welcome-rc-save")
                                .flex_1()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .rounded(theme.radius_md())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_color(c.text_primary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.save_recovery_code_file(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Download, 15.0, c.text_primary))
                                .child("Download .txt"),
                        ),
                );

            if !self.protect_status.is_empty() {
                container = container.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(theme.font_size_caption())
                        .text_color(c.encryption_shield)
                        .child(catmos_icon(CatmosIcon::Check, 14.0, c.encryption_shield))
                        .child(self.protect_status.clone()),
                );
            }

            container = container
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child("Keep it somewhere private, like a password manager. We can't show it again, and we can't recover it for you."),
                )
                .child(
                    div()
                        .id("welcome-rc-confirm-toggle")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_2())
                        .min_h(min_h)
                        .px(theme.space_2())
                        .rounded(theme.radius_sm())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.protect_saved_checked = !this.protect_saved_checked;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(if saved_checked {
                                    c.accent
                                } else {
                                    c.border_prominent
                                })
                                .bg(if saved_checked {
                                    c.accent
                                } else {
                                    theme.floating_pill_bg()
                                })
                                .when(saved_checked, |el| {
                                    el.child(catmos_icon(CatmosIcon::Check, 13.0, c.on_accent))
                                }),
                        )
                        .child(
                            div()
                                .text_size(theme.font_size_body())
                                .text_color(c.text_primary)
                                .child("I saved it"),
                        ),
                )
                .child(
                    div()
                        .id("welcome-rc-continue")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(theme.space_2())
                        .w_full()
                        .min_h(min_h)
                        .rounded(theme.radius_md())
                        .text_color(if saved_checked {
                            c.on_accent
                        } else {
                            c.text_secondary
                        })
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .when(saved_checked, |el| {
                            el.bg(theme.bubble_outgoing_gradient())
                                .shadow(theme.floating_shadow())
                                .hover(move |s| s.bg(c.accent_hover))
                        })
                        .when(!saved_checked, |el| {
                            el.bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                        })
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if this.protect_saved_checked {
                                this.advance_step(cx);
                            }
                        }))
                        .child("Continue")
                        .when(saved_checked, |el| {
                            el.child(catmos_icon(CatmosIcon::ArrowRight, 16.0, c.on_accent))
                        }),
                );
        } else {
            container = container
                .child(
                    div()
                        .id("welcome-protect-create")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(theme.space_2())
                        .w_full()
                        .min_h(min_h)
                        .rounded(theme.radius_md())
                        .bg(theme.bubble_outgoing_gradient())
                        .shadow(theme.floating_shadow())
                        .text_color(c.on_accent)
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.accent_hover))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if !this.protect_busy {
                                this.create_recovery_code(cx);
                            }
                        }))
                        .child(catmos_icon(
                            if self.protect_busy {
                                CatmosIcon::RefreshCw
                            } else {
                                CatmosIcon::Key
                            },
                            15.0,
                            c.on_accent,
                        ))
                        .child(if self.protect_busy {
                            "Creating…"
                        } else {
                            "Save a recovery code"
                        }),
                )
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child("Passkey backups are available in the web version of Catbird Chat."),
                )
                .child(
                    div()
                        .id("welcome-protect-skip")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .min_h(min_h)
                        .rounded(theme.radius_md())
                        .text_color(c.text_secondary)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if !this.protect_busy {
                                this.advance_step(cx);
                            }
                        }))
                        .child("Skip for now"),
                );
        }

        if let Some(err) = &self.protect_error {
            container = container.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.danger_bg)
                    .text_color(c.danger)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 15.0, c.danger))
                    .child(err.clone()),
            );
        }

        container.into_any_element()
    }

    fn render_step_done(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.space_4())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(52.0))
                    .h(px(52.0))
                    .rounded(theme.radius_pill())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(theme.hairline_subtle())
                    .shadow(theme.floating_shadow())
                    .child(catmos_icon(
                        CatmosIcon::ShieldCheck,
                        26.0,
                        c.encryption_shield,
                    )),
            )
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .text_center()
                    .child("You're all set"),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .text_center()
                    .child("Start a chat with anyone you follow. Your messages stay between you."),
            )
            .child(
                div()
                    .id("welcome-done-start")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_2())
                    .w_full()
                    .min_h(min_h)
                    .rounded(theme.radius_md())
                    .bg(theme.bubble_outgoing_gradient())
                    .shadow(theme.floating_shadow())
                    .text_color(c.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.accent_hover))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.finish_welcome(cx);
                    }))
                    .child("Start chatting")
                    .child(catmos_icon(CatmosIcon::ArrowRight, 16.0, c.on_accent)),
            )
            .into_any_element()
    }
}

impl Render for WelcomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let stores = AppStores::global(cx).clone();
        let display_name = stores.auth.read(cx).display_name();
        let enrollment = stores.enrollment.read(cx).current.clone();

        // Keep an active recovery code on screen until saved even if enrollment flips to error.
        let blocked = WelcomeFlow::is_blocked_state(&enrollment) && self.protect_code.is_empty();
        let classified = WelcomeFlow::is_classified(&enrollment);
        let plan = if blocked {
            Vec::new()
        } else {
            self.current_plan(cx)
        };
        let current_idx = plan.iter().position(|s| *s == self.step);

        let card_body = if blocked {
            self.render_blocked_card(&enrollment, cx)
        } else {
            match self.step {
                WelcomeStep::Hello => self.render_step_hello(display_name, classified, cx),
                WelcomeStep::Restore => self.render_step_restore(cx),
                WelcomeStep::People => self.render_step_people(cx),
                WelcomeStep::Protect => self.render_step_protect(cx),
                WelcomeStep::Done => self.render_step_done(cx),
            }
        };

        let mut card = div()
            .flex()
            .flex_col()
            .gap(theme.space_5())
            .p(px(28.0))
            .bg(theme.frosted_card_bg())
            .border_1()
            .border_color(hairline)
            .rounded(theme.radius_xl())
            .shadow(theme.modal_shadow());

        if plan.len() > 1 {
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .gap(theme.space_2())
                    .children(plan.iter().enumerate().map(|(i, _step)| {
                        let is_current = current_idx == Some(i);
                        let is_done = current_idx.is_some_and(|cur| i < cur);
                        div()
                            .h(px(6.0))
                            .w(if is_current { px(26.0) } else { px(8.0) })
                            .rounded(theme.radius_pill())
                            .bg(if is_current {
                                c.accent
                            } else if is_done {
                                c.encryption_shield
                            } else {
                                hairline
                            })
                    })),
            );
        }

        card = card.child(card_body);

        let mac_drag_strip = cfg!(target_os = "macos").then(|| {
            div()
                .id("welcome-mac-drag-region")
                .window_control_area(WindowControlArea::Drag)
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(44.0))
        });

        div()
            .id("welcome-shell")
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .overflow_y_scroll()
            .px(theme.space_6())
            .py(px(48.0))
            .bg(theme.sidebar_glass_bg())
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .when_some(mac_drag_strip, |el, strip| el.child(strip))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(452.0))
                    .gap(theme.space_5())
                    .child(
                        div().flex().justify_center().child(
                            catbird_brand_mark(72.0, true).shadow(theme.brand_glow_shadow()),
                        ),
                    )
                    .child(card)
                    .child(self.render_theme_switcher(cx)),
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

    fn enrollment_with(state: ChatEnrollmentState, protected: bool) -> ChatEnrollment {
        ChatEnrollment {
            did: "did:plc:alice0000000000000000001".to_string(),
            state,
            protected,
            ..Default::default()
        }
    }

    #[gpui::test]
    async fn protect_link_opens_after_enrollment_has_already_finished(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let temp = tempfile::tempdir().unwrap();
        let engine = DesktopEngine::new(temp.path().to_path_buf(), Arc::new(NoopBrowser));
        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.enrollment.update(cx, |e, cx| {
                e.set(enrollment_with(ChatEnrollmentState::Active, false), cx);
            });
            stores.ui.update(cx, |ui, cx| {
                ui.open_welcome_step(Some(WelcomeStep::Protect), cx)
            });
        });
        let (view, cx) = cx.add_window_view(WelcomeView::new);
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Protect
        );
        view.update_in(cx, |v, _, cx| v.advance_step(cx));
        // A duplicate route event cannot rewind an active flow.
        cx.update(|_, cx| {
            let ui = AppStores::global(cx).ui.clone();
            ui.update(cx, |ui, cx| {
                ui.open_welcome_step(Some(WelcomeStep::Protect), cx)
            });
        });
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Done
        );
        // A later visit must not inherit the completed flow. Restore still wins.
        view.update_in(cx, |v, _, cx| v.finish_welcome(cx));
        cx.update(|_, cx| {
            let stores = AppStores::global(cx).clone();
            stores.enrollment.update(cx, |e, cx| {
                e.set(
                    enrollment_with(ChatEnrollmentState::NeedsRestore, false),
                    cx,
                );
            });
            stores.ui.update(cx, |ui, cx| {
                ui.open_welcome_step(Some(WelcomeStep::Protect), cx)
            });
        });
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Hello
        );
        cx.update(|_, cx| {
            let enrollment = AppStores::global(cx).enrollment.clone();
            enrollment.update(cx, |e, cx| {
                e.set(enrollment_with(ChatEnrollmentState::Active, false), cx)
            });
        });
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Protect
        );
    }

    #[gpui::test]
    async fn permission_step_recovers_when_the_browser_sign_in_ends(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let temp = tempfile::tempdir().unwrap();
        let engine = DesktopEngine::new(temp.path().to_path_buf(), Arc::new(NoopBrowser));
        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            AppStores::install(cx, engine);
        });
        let stores = cx.update(|cx| AppStores::global(cx).clone());
        let (view, cx) = cx.add_window_view(WelcomeView::new);

        stores
            .auth
            .update(cx, |auth, cx| auth.set_waiting_for_oauth(true, cx));
        assert!(view.update(cx, |v, cx| v.permission_request_pending(cx)));

        stores
            .auth
            .update(cx, |auth, cx| auth.set_error("Login timed out", cx));
        assert!(!view.update(cx, |v, cx| v.permission_request_pending(cx)));
        assert!(
            view.update(cx, |v, cx| v.blocked_error_text(cx)).is_some(),
            "a failed sign-in must be shown on the permission step"
        );
    }

    #[gpui::test]
    async fn welcome_flow_matches_web_step_plans_and_blocks_backup_during_restore(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let needs_restore = enrollment_with(ChatEnrollmentState::NeedsRestore, true);
        assert_eq!(
            WelcomeFlow::compute_plan(&needs_restore),
            vec![
                WelcomeStep::Hello,
                WelcomeStep::Restore,
                WelcomeStep::People,
                WelcomeStep::Done
            ]
        );
        assert!(WelcomeFlow::backup_creation_blocked_message(&needs_restore).is_some());
        assert_eq!(
            WelcomeFlow::deep_link_plan(&needs_restore, Some("protect")),
            None
        );

        let unprotected = enrollment_with(ChatEnrollmentState::Active, false);
        assert_eq!(
            WelcomeFlow::compute_plan(&unprotected),
            vec![
                WelcomeStep::Hello,
                WelcomeStep::People,
                WelcomeStep::Protect,
                WelcomeStep::Done
            ]
        );
        assert!(WelcomeFlow::backup_creation_blocked_message(&unprotected).is_none());
        assert_eq!(
            WelcomeFlow::deep_link_plan(&unprotected, Some("protect")),
            Some(vec![WelcomeStep::Protect, WelcomeStep::Done])
        );

        let protected = enrollment_with(ChatEnrollmentState::Active, true);
        assert_eq!(
            WelcomeFlow::compute_plan(&protected),
            vec![WelcomeStep::Hello, WelcomeStep::People, WelcomeStep::Done]
        );
        assert_eq!(
            WelcomeFlow::deep_link_plan(&protected, Some("protect")),
            None
        );

        // Recovery code formatting + pairing code formatting + host extraction.
        let raw_code = "abcd-efgh ijkl-mnop qrst-uvwx yz12-3456 7890-ABCD";
        assert_eq!(WelcomeFlow::group_recovery_code(raw_code).len(), 10);
        assert_eq!(
            WelcomeFlow::format_recovery_code(raw_code),
            "abcd efgh ijkl mnop qrst uvwx yz12 3456 7890 ABCD"
        );
        assert_eq!(WelcomeFlow::format_pairing_code("123456"), "123 456");
        assert_eq!(
            WelcomeFlow::host_from_message(Some("Server pds.example.org does not support Spaces")),
            Some("pds.example.org".to_string())
        );

        // Headless WelcomeView rendering across blocked & wizard transitions.
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));
        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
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
            stores.enrollment.update(cx, |e, cx| {
                e.set(enrollment_with(ChatEnrollmentState::Active, false), cx);
            });
        });

        let (view, cx) = cx.add_window_view(WelcomeView::new);
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Hello
        );

        view.update_in(cx, |v, _w, cx| v.advance_from_hello(cx));
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::People
        );

        view.update_in(cx, |v, _w, cx| v.advance_step(cx));
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Protect
        );

        view.update_in(cx, |v, _w, cx| v.advance_step(cx));
        assert_eq!(
            view.read_with(cx, |v, _| v.current_step()),
            WelcomeStep::Done
        );

        view.update_in(cx, |v, _w, cx| v.finish_welcome(cx));
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).ui.read(cx).route),
            AppRoute::Workspace
        );
        cx.refresh().unwrap();

        // Exercise blocked states (BlockedSpaces, BlockedScopes, Error) and Recovery/Pairing render paths.
        for state in [
            ChatEnrollmentState::BlockedSpaces,
            ChatEnrollmentState::BlockedScopes,
            ChatEnrollmentState::Error,
            ChatEnrollmentState::NeedsRestore,
        ] {
            cx.update(|_window, cx| {
                let enrollment = AppStores::global(cx).enrollment.clone();
                enrollment.update(cx, |e, cx| {
                    e.set(
                        ChatEnrollment {
                            did: "did:plc:alice0000000000000000001".to_string(),
                            state,
                            message: Some("Server pds.example.org unavailable".to_string()),
                            ..Default::default()
                        },
                        cx,
                    );
                });
            });
            cx.refresh().unwrap();
        }

        // Exercise 40-char recovery code panel and 6-digit OTC pairing panel rendering.
        view.update_in(cx, |v, _w, cx| {
            v.step = WelcomeStep::Protect;
            v.protect_code = "ABCDEFGH12345678IJKLMNOP87654321QRSTUVWX".to_string();
            v.copy_recovery_code(cx);
            assert_eq!(v.protect_status, "Copied to your clipboard.");
        });
        cx.refresh().unwrap();

        view.update_in(cx, |v, _w, cx| {
            v.protect_code.clear();
            v.step = WelcomeStep::Restore;
            v.restore_mode = RestoreMode::Pair;
            v.pairing_offer = Some(DevicePairingOffer {
                code: "654321".to_string(),
                formatted_code: "654 321".to_string(),
                session_id_hex: "deadbeef01234567".to_string(),
            });
            v.copy_session_id(cx);
            assert_eq!(v.pairing_copied, "Copied to your clipboard.");
        });
        cx.refresh().unwrap();
    }
}
