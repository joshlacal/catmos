//! Keeps new channel messages away from people who have left the workspace.
//!
//! The delivery service does not know workspace membership, so a removed member can read new
//! channel messages until they are also removed from the encrypted group.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use catbird_mls::groups::lifecycle::MemberRole;
use catbird_mls::{WorkspaceBinding, WorkspaceBindingStatus};

use crate::mls::{DesktopMlsManager, extract_workspace_binding_from_metadata_row};

/// A clean check this recent is used as is, so a burst of messages makes one request.
const REUSABLE: Duration = Duration::from_secs(30);
/// While the workspace host can't be reached, a clean check this recent still allows sending.
const OUTAGE_GRACE: Duration = Duration::from_secs(15 * 60);

const DEPARTED_MEMBER: &str = "Someone who is no longer in this workspace can still read this channel. Try again after an admin or moderator’s app removes them.";
const UNCHECKED: &str =
    "Catmos couldn’t check who is still in this workspace. Try again in a moment.";

/// When a channel's member list was last found clean. Held locked during a check, so that
/// messages sent together share one.
pub(crate) type LastCleanCheck = Arc<Mutex<Option<SystemTime>>>;

#[derive(Debug, PartialEq, Eq)]
enum CheckFailure {
    /// The workspace host did not answer. An earlier clean check can still count.
    Unreachable,
    /// The channel is not verifiably part of a workspace, so nothing says who may read it.
    Unverified,
}

fn allow_send(
    last_clean: &mut Option<SystemTime>,
    now: SystemTime,
    departed_members: impl FnOnce() -> Result<Vec<String>, CheckFailure>,
) -> Result<(), String> {
    let is_within = |limit: Duration| {
        last_clean
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age < limit)
    };
    if is_within(REUSABLE) {
        return Ok(());
    }
    match departed_members() {
        Ok(departed) if departed.is_empty() => {
            *last_clean = Some(now);
            Ok(())
        }
        Ok(_) => {
            *last_clean = None;
            Err(DEPARTED_MEMBER.to_owned())
        }
        Err(CheckFailure::Unreachable) if is_within(OUTAGE_GRACE) => Ok(()),
        Err(CheckFailure::Unreachable) => Err(UNCHECKED.to_owned()),
        Err(CheckFailure::Unverified) => {
            *last_clean = None;
            Err(UNCHECKED.to_owned())
        }
    }
}

impl DesktopMlsManager {
    /// Fails when a message to this conversation must not be sent yet. Conversations that are not
    /// workspace channels always pass.
    pub(crate) fn require_no_departed_members(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<(), String> {
        let (is_channel, binding) = self.workspace_channel_binding(did, conversation_id)?;
        if !is_channel {
            return Ok(());
        }
        let last_clean = self.last_clean_check(did, conversation_id);
        let mut last_clean = last_clean.lock().unwrap_or_else(PoisonError::into_inner);
        allow_send(&mut last_clean, SystemTime::now(), || {
            let binding = binding.ok_or(CheckFailure::Unverified)?;
            self.departed_members_after_removal(did, conversation_id, &binding)
        })
    }

    /// Whether this is a workspace channel, and the workspace it is linked to.
    fn workspace_channel_binding(
        &self,
        did: &str,
        conversation_id: &str,
    ) -> Result<(bool, Option<WorkspaceBinding>), String> {
        let client = self.open_or_get_client(did)?;
        client
            .db()
            .read_tx(|tx| {
                let is_channel = tx
                    .get_account_meta(&format!("conversation_kind:{conversation_id}"))?
                    .is_some_and(|kind| kind == "channel");
                let registered = tx
                    .get_account_meta(&format!("channel_workspace_binding:{conversation_id}"))?
                    .and_then(|raw| serde_json::from_str::<WorkspaceBinding>(&raw).ok());
                let binding = match registered {
                    Some(binding) => Some(binding),
                    None => tx
                        .get_group_metadata(conversation_id)?
                        .as_ref()
                        .and_then(extract_workspace_binding_from_metadata_row),
                };
                Ok((is_channel || binding.is_some(), binding))
            })
            .map_err(|e| e.to_string())
    }

    /// People still in the channel who have left the workspace, after this device removes those it
    /// may remove.
    fn departed_members_after_removal(
        &self,
        did: &str,
        conversation_id: &str,
        binding: &WorkspaceBinding,
    ) -> Result<Vec<String>, CheckFailure> {
        let (client, ws) = self
            .open_workspace_client(did)
            .map_err(|_| CheckFailure::Unreachable)?;
        let host = ws
            .host_transport()
            .resolve_group_host(&binding.group_did)
            .map_err(|e| {
                tracing::debug!("finding the workspace host failed: {e}");
                CheckFailure::Unreachable
            })?;
        let inspect = || {
            let report = ws
                .inspect_workspace_channel_drift(
                    &binding.group_did,
                    &host.host_origin,
                    &host.host_did,
                    &binding.channel_space_uri,
                    &binding.channel_rkey,
                    conversation_id,
                )
                .map_err(|e| {
                    tracing::debug!("workspace member check failed: {e}");
                    if e.to_string().contains("UnverifiedWorkspaceBinding") {
                        CheckFailure::Unverified
                    } else {
                        CheckFailure::Unreachable
                    }
                })?;
            match report.binding_status {
                WorkspaceBindingStatus::Verified => Ok(report.members_to_remove),
                WorkspaceBindingStatus::HostUnreachable { .. } => Err(CheckFailure::Unreachable),
                // Such a channel also reports nobody to remove, which proves nothing.
                WorkspaceBindingStatus::ChannelUnlinked
                | WorkspaceBindingStatus::UnverifiedWorkspaceBinding { .. } => {
                    Err(CheckFailure::Unverified)
                }
            }
        };

        let departed = inspect()?;
        // A member list that leaves out the admin reading it is wrong, so nobody is removed on its
        // word.
        let is_self = |member: &String| member.eq_ignore_ascii_case(did.trim());
        let may_remove = !departed.is_empty()
            && !departed.iter().any(is_self)
            && matches!(
                self.verified_caller_role(&client, did, conversation_id),
                Ok(MemberRole::Admin | MemberRole::Moderator)
            );
        if !may_remove {
            return Ok(departed);
        }
        if let Err(error) = ws.reconcile_workspace_channel(
            &binding.group_did,
            &host.host_origin,
            &host.host_did,
            &binding.channel_space_uri,
            &binding.channel_rkey,
            conversation_id,
        ) {
            tracing::warn!("removing departed channel members failed: {error}");
        }
        Ok(inspect().unwrap_or(departed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recovery::{RecoveryCategory, classify_error};

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
    }

    #[test]
    fn a_clean_check_is_reused_briefly_then_repeated() {
        let mut last_clean = None;
        assert_eq!(allow_send(&mut last_clean, at(0), || Ok(vec![])), Ok(()));
        assert_eq!(
            allow_send(&mut last_clean, at(29), || panic!("checked again too soon")),
            Ok(())
        );
        assert_eq!(
            allow_send(&mut last_clean, at(31), || Ok(vec!["did:plc:gone".into()])),
            Err(DEPARTED_MEMBER.to_owned())
        );
        // The earlier clean check no longer covers an outage.
        assert_eq!(
            allow_send(&mut last_clean, at(32), || Err(CheckFailure::Unreachable)),
            Err(UNCHECKED.to_owned())
        );
    }

    #[test]
    fn an_outage_is_tolerated_only_after_a_recent_clean_check() {
        let unreachable = || Err(CheckFailure::Unreachable);
        assert_eq!(
            allow_send(&mut None, at(0), unreachable),
            Err(UNCHECKED.to_owned())
        );
        let mut last_clean = Some(at(0));
        assert_eq!(
            allow_send(&mut last_clean, at(14 * 60), unreachable),
            Ok(())
        );
        assert_eq!(
            last_clean,
            Some(at(0)),
            "an outage must not renew the check"
        );
        assert!(allow_send(&mut last_clean, at(15 * 60), unreachable).is_err());
    }

    #[test]
    fn an_unverified_channel_is_held_at_once() {
        let mut last_clean = Some(at(0));
        assert!(allow_send(&mut last_clean, at(60), || Err(CheckFailure::Unverified)).is_err());
        assert_eq!(last_clean, None);
    }

    #[test]
    fn a_clock_moved_back_forces_a_new_check() {
        let mut last_clean = Some(at(100));
        assert!(allow_send(&mut last_clean, at(0), || Ok(vec!["did:plc:gone".into()])).is_err());
    }

    #[test]
    fn holds_read_as_retryable() {
        for message in [DEPARTED_MEMBER, UNCHECKED] {
            assert_eq!(classify_error(message), RecoveryCategory::Retry);
        }
    }
}
