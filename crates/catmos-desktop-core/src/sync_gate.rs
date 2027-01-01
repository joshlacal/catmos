//! Keeps one account from syncing more often than its servers allow.
//!
//! Every sync pass asks the account's server for a fresh single-use token per request, so passes
//! that overlap or retry at once turn one refusal into a flood.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::realtime::is_rate_limited_error;

const FIRST_PAUSE: Duration = Duration::from_secs(30);
const LONGEST_PAUSE: Duration = Duration::from_secs(300);

#[derive(Default)]
struct GateState {
    passes_started: u64,
    last_result: Option<Result<u32, String>>,
    rate_limits_in_a_row: u32,
    paused_until: Option<Instant>,
}

/// One account's sync passes: one at a time, and none while a rate limit cools down.
#[derive(Default)]
pub(crate) struct SyncGate {
    running: Mutex<()>,
    state: Mutex<GateState>,
}

/// 30, 60, 120, 240, then 300 seconds.
fn pause_after(rate_limits_in_a_row: u32) -> Duration {
    let doublings = rate_limits_in_a_row.saturating_sub(1).min(8);
    (FIRST_PAUSE * 2u32.pow(doublings)).min(LONGEST_PAUSE)
}

impl SyncGate {
    fn state(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `pass`, or answers without it: callers that waited behind another pass share the
    /// first pass that began after they asked, and callers during a pause get an error.
    pub(crate) fn run(&self, pass: impl FnOnce() -> Result<u32, String>) -> Result<u32, String> {
        let started_before_asking = self.state().passes_started;
        let _running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let mut state = self.state();
            if state.passes_started > started_before_asking
                && let Some(result) = state.last_result.clone()
            {
                return result;
            }
            if let Some(left) = state
                .paused_until
                .and_then(|until| until.checked_duration_since(Instant::now()))
            {
                return Err(format!(
                    "sync paused for {}s after a rate limit",
                    left.as_secs().max(1)
                ));
            }
            state.passes_started += 1;
            state.last_result = None;
        }

        let result = pass();
        let mut state = self.state();
        if result.as_ref().is_err_and(|e| is_rate_limited_error(e)) {
            state.rate_limits_in_a_row = state.rate_limits_in_a_row.saturating_add(1);
            state.paused_until = Some(Instant::now() + pause_after(state.rate_limits_in_a_row));
        } else {
            state.rate_limits_in_a_row = 0;
            state.paused_until = None;
        }
        state.last_result = Some(result.clone());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};

    const PDS_REFUSAL: &str = "the PDS returned HTTP 429 for getServiceAuth";

    #[test]
    fn a_rate_limit_pauses_later_passes_and_other_failures_do_not() {
        let gate = SyncGate::default();
        let passes = AtomicUsize::new(0);
        let fail_with = |message: &str| {
            gate.run(|| {
                passes.fetch_add(1, Ordering::SeqCst);
                Err(message.to_string())
            })
        };
        fail_with("connection reset").unwrap_err();
        fail_with("connection reset").unwrap_err();
        assert_eq!(passes.load(Ordering::SeqCst), 2);

        fail_with(PDS_REFUSAL).unwrap_err();
        for _ in 0..50 {
            assert!(fail_with(PDS_REFUSAL).unwrap_err().contains("sync paused"));
        }
        assert_eq!(passes.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn repeated_rate_limits_wait_longer_and_success_starts_over() {
        let gate = SyncGate::default();
        let limited = || gate.run(|| Err(PDS_REFUSAL.to_string()));
        let end_pause = || gate.state().paused_until = None;
        let left = || gate.state().paused_until.unwrap() - Instant::now();

        limited().unwrap_err();
        assert!(left() <= Duration::from_secs(30));
        end_pause();
        limited().unwrap_err();
        assert!(left() > Duration::from_secs(50));
        end_pause();
        gate.run(|| Ok(0)).unwrap();
        limited().unwrap_err();
        assert!(left() <= Duration::from_secs(30));
        assert_eq!(pause_after(u32::MAX), LONGEST_PAUSE);
    }

    #[test]
    fn callers_waiting_behind_a_pass_share_the_next_one() {
        let gate = Arc::new(SyncGate::default());
        let passes = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel::<()>();

        let first = std::thread::spawn({
            let gate = Arc::clone(&gate);
            move || {
                gate.run(|| {
                    started_tx.send(()).unwrap();
                    finish_rx.recv().unwrap();
                    Ok(1)
                })
            }
        });
        started_rx.recv().unwrap();
        let waiting: Vec<_> = (0..8)
            .map(|_| {
                let (gate, passes) = (Arc::clone(&gate), Arc::clone(&passes));
                std::thread::spawn(move || {
                    gate.run(|| {
                        passes.fetch_add(1, Ordering::SeqCst);
                        Ok(2)
                    })
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(200));
        finish_tx.send(()).unwrap();

        assert_eq!(first.join().unwrap(), Ok(1));
        for caller in waiting {
            assert_eq!(caller.join().unwrap(), Ok(2));
        }
        assert_eq!(passes.load(Ordering::SeqCst), 1);
    }
}
