//! Loads each conversation's earlier messages from the encrypted backup after this device joins.
//!
//! The library tries this three times per join and then gives up for good, so a rate limit or a
//! backup that is still locked in the first minutes would leave the conversation empty. This
//! keeps trying, slowly, until every conversation has been read once.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use crate::realtime::is_rate_limited_error;

/// Each conversation costs a few dozen requests, so a new device spreads them over minutes.
const CONVERSATIONS_PER_PASS: usize = 4;
const FIRST_RETRY: Duration = Duration::from_secs(300);
const LONGEST_RETRY: Duration = Duration::from_secs(3600);

pub(crate) const HISTORY_LOCKED_MESSAGE: &str = "This computer cannot read your earlier messages yet. Enter your recovery code or link it from another device.";

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct HistoryPass {
    pub loaded: Vec<String>,
    pub messages: u32,
    pub errors: Vec<String>,
}

/// Which conversations failed lately and when to ask again.
#[derive(Debug, Default)]
pub(crate) struct HistoryCatchUp {
    retries: HashMap<String, (u32, Instant)>,
    paused_until: Option<Instant>,
}

/// 5, 10, 20, 40, then 60 minutes.
fn retry_after(failures: u32) -> Duration {
    (FIRST_RETRY * 2u32.pow(failures.saturating_sub(1).min(8))).min(LONGEST_RETRY)
}

impl HistoryCatchUp {
    /// Loads a few of the `joined` conversations that are not in `done`, in order.
    pub(crate) fn run(
        &mut self,
        now: Instant,
        joined: &[String],
        done: &BTreeSet<String>,
        mut restore: impl FnMut(&str) -> Result<u32, String>,
    ) -> HistoryPass {
        let mut pass = HistoryPass::default();
        if self.paused_until.is_some_and(|until| now < until) {
            return pass;
        }
        self.paused_until = None;
        let due: Vec<&String> = joined
            .iter()
            .filter(|cid| !done.contains(*cid))
            .filter(|cid| self.retries.get(*cid).is_none_or(|(_, at)| now >= *at))
            .take(CONVERSATIONS_PER_PASS)
            .collect();
        for cid in due {
            match restore(cid) {
                Ok(count) => {
                    self.retries.remove(cid);
                    pass.messages = pass.messages.saturating_add(count);
                    pass.loaded.push(cid.clone());
                }
                Err(err) if is_rate_limited_error(&err) => {
                    // The whole account is refused, not this conversation.
                    self.paused_until = Some(now + FIRST_RETRY);
                    pass.errors.push(format!("{cid}: {err}"));
                    break;
                }
                Err(err) => {
                    let failures = self.retries.get(cid).map_or(0, |(n, _)| *n) + 1;
                    self.retries
                        .insert(cid.clone(), (failures, now + retry_after(failures)));
                    pass.errors.push(format!("{cid}: {err}"));
                }
            }
        }
        pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_string()).collect()
    }

    #[test]
    fn a_failed_conversation_is_retried_past_three_attempts() {
        let mut state = HistoryCatchUp::default();
        let joined = ids(&["a"]);
        let mut now = Instant::now();
        for _ in 0..5 {
            let pass = state.run(now, &joined, &BTreeSet::new(), |_| Err("offline".into()));
            assert_eq!(pass.errors.len(), 1);
            let early = state.run(now, &joined, &BTreeSet::new(), |_| panic!("too soon"));
            assert_eq!(early, HistoryPass::default());
            now += LONGEST_RETRY;
        }
        let pass = state.run(now, &joined, &BTreeSet::new(), |_| Ok(7));
        assert_eq!((pass.loaded, pass.messages), (joined, 7));
    }

    #[test]
    fn a_rate_limit_stops_the_pass_and_pauses_every_conversation() {
        let mut state = HistoryCatchUp::default();
        let joined = ids(&["a", "b"]);
        let now = Instant::now();
        let mut asked = 0;
        state.run(now, &joined, &BTreeSet::new(), |_| {
            asked += 1;
            Err("RateLimited".into())
        });
        assert_eq!(asked, 1);
        let soon = now + Duration::from_secs(60);
        state.run(soon, &joined, &BTreeSet::new(), |_| panic!("still paused"));
        let pass = state.run(now + FIRST_RETRY, &joined, &BTreeSet::new(), |_| Ok(1));
        assert_eq!(pass.loaded, joined);
    }

    #[test]
    fn a_pass_is_limited_and_a_failure_does_not_block_the_rest() {
        let mut state = HistoryCatchUp::default();
        let joined = ids(&["a", "b", "c", "d", "e", "f"]);
        let now = Instant::now();
        let first = state.run(now, &joined, &BTreeSet::new(), |cid| {
            if cid == "a" {
                Err("broken".into())
            } else {
                Ok(1)
            }
        });
        assert_eq!(first.loaded, ids(&["b", "c", "d"]));
        let done = first.loaded.into_iter().collect();
        let second = state.run(now, &joined, &done, |_| Ok(1));
        assert_eq!(second.loaded, ids(&["e", "f"]));
    }
}
