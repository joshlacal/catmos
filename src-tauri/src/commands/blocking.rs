use std::sync::Arc;

use crate::mls::TauriMlsManager;
use crate::recovery::actionable_error;
use crate::AppState;

/// Runs a blocking closure returning a `Result<T, String>` on Tokio's blocking
/// thread pool, formatting join errors in one place.
pub(crate) async fn run_blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

/// Runs a blocking closure returning an arbitrary value on Tokio's blocking
/// thread pool, formatting join errors in one place.
pub(crate) async fn run_blocking_raw<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("task join error: {e}"))
}

/// Spawns a fire-and-forget blocking closure on Tokio's blocking thread pool.
pub(crate) fn spawn_blocking_detached<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    tokio::task::spawn_blocking(f);
}

/// Clones `state.mls_manager` and runs a blocking MLS closure on Tokio's
/// blocking thread pool.
pub(crate) async fn with_mls<F, T>(state: &AppState, f: F) -> Result<T, String>
where
    F: FnOnce(Arc<TauriMlsManager>) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let mgr = state.mls_manager.clone();
    run_blocking(move || f(mgr)).await
}

/// Clones `state.mls_manager`, runs a blocking MLS closure, and maps inner MLS
/// errors through [`actionable_error`] while preserving raw join-error messages.
pub(crate) async fn with_mls_actionable<F, T>(state: &AppState, f: F) -> Result<T, String>
where
    F: FnOnce(Arc<TauriMlsManager>) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let mgr = state.mls_manager.clone();
    run_blocking(move || f(mgr).map_err(actionable_error)).await
}

#[cfg(test)]
mod tests {
    use super::{run_blocking, run_blocking_raw};

    #[tokio::test]
    async fn run_blocking_propagates_ok_and_inner_err() {
        assert_eq!(run_blocking(|| Ok::<_, String>(42)).await, Ok(42));
        assert_eq!(
            run_blocking(|| Err::<i32, String>("boom".to_string())).await,
            Err("boom".to_string())
        );
    }

    #[tokio::test]
    async fn run_blocking_formats_panic_as_task_join_error() {
        let err = run_blocking_raw(|| -> i32 { panic!("simulated panic") })
            .await
            .unwrap_err();
        assert!(
            err.starts_with("task join error: "),
            "unexpected error: {err}"
        );
    }
}
