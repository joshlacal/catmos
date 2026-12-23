//! In-tree GPUI <-> Tokio async runtime bridge (Zed `gpui_tokio` pattern).
//!
//! `gpui-tokio-bridge 0.1.0` targets `gpui ^0.2.2` and is incompatible with
//! standalone `gpui = "=0.3.0"`. This ~60-line bridge stores a Tokio handle as
//! a GPUI [`Global`] and cancels the spawned Tokio task automatically if the
//! owning GPUI [`Task`] is dropped before completion.

use std::future::Future;

use gpui::{App, Global, Task};

struct GlobalTokio {
    _runtime: Option<tokio::runtime::Runtime>,
    handle: tokio::runtime::Handle,
}

impl Global for GlobalTokio {}

/// Aborts a Tokio task on drop unless explicitly disarmed after completion.
pub struct AbortOnDrop(Option<tokio::task::AbortHandle>);

impl AbortOnDrop {
    pub fn new(handle: tokio::task::AbortHandle) -> Self {
        Self(Some(handle))
    }

    pub fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// Initializes a dedicated multi-threaded Tokio runtime owned by GPUI's [`App`].
pub fn init(cx: &mut App) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("catmos-tokio")
        .build()
        .expect("failed to build Catmos Tokio runtime");
    let handle = runtime.handle().clone();
    cx.set_global(GlobalTokio {
        _runtime: Some(runtime),
        handle,
    });
}

/// Attaches an existing Tokio [`tokio::runtime::Handle`] (for example shared
/// with `DesktopEngine` and the single-instance IPC listener).
pub fn init_with_handle(cx: &mut App, handle: tokio::runtime::Handle) {
    cx.set_global(GlobalTokio {
        _runtime: None,
        handle,
    });
}

/// Returns the active Tokio runtime handle installed on `cx`.
pub fn handle(cx: &App) -> &tokio::runtime::Handle {
    &cx.global::<GlobalTokio>().handle
}

/// Returns the active Tokio runtime handle if initialized.
pub fn try_handle(cx: &App) -> Option<&tokio::runtime::Handle> {
    cx.try_global::<GlobalTokio>().map(|g| &g.handle)
}

/// Spawns `f` on the global Tokio runtime and bridges its result back to GPUI.
///
/// Dropping the returned GPUI [`Task`] before `f` resolves aborts the underlying
/// Tokio task immediately via [`AbortOnDrop`]. Taking `cx: &App` works from both
/// `&mut App` and `&mut Context<T>` (since `Context<'_, T>: Deref<Target = App>`).
pub fn spawn<Fut, R>(cx: &App, f: Fut) -> Task<Result<R, tokio::task::JoinError>>
where
    Fut: Future<Output = R> + Send + 'static,
    R: Send + 'static,
{
    let join_handle = handle(cx).spawn(f);
    let mut abort_guard = AbortOnDrop::new(join_handle.abort_handle());
    cx.background_executor().spawn(async move {
        let result = join_handle.await;
        abort_guard.disarm();
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    struct FlagOnDrop(Arc<AtomicBool>);
    impl Drop for FlagOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[gpui::test]
    async fn tokio_bridge_spawns_and_cancels_on_drop(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let task = cx.update(|cx| {
            init(cx);
            spawn(cx, async { 40usize + 2 })
        });
        assert_eq!(task.await.expect("join"), 42);

        let dropped = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();

        let dropped_bg = Arc::clone(&dropped);
        let finished_bg = Arc::clone(&finished);

        let cancellable = cx.update(|cx| {
            spawn(cx, async move {
                let _drop_guard = FlagOnDrop(dropped_bg);
                let _ = started_tx.send(());
                tokio::time::sleep(Duration::from_secs(60)).await;
                finished_bg.store(true, Ordering::SeqCst);
            })
        });

        let wait_started = cx.update(|cx| {
            spawn(cx, async move {
                tokio::time::timeout(Duration::from_secs(5), started_rx)
                    .await
                    .expect("started timeout")
                    .expect("started recv");
            })
        });
        wait_started.await.expect("wait_started join");

        // Dropping the GPUI Task must abort the linked Tokio task promptly.
        drop(cancellable);

        let wait_aborted = cx.update(|cx| {
            let dropped_check = Arc::clone(&dropped);
            spawn(cx, async move {
                for _ in 0..100 {
                    if dropped_check.load(Ordering::SeqCst) {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                false
            })
        });
        assert!(
            wait_aborted.await.expect("wait_aborted join"),
            "dropping GPUI Task must abort the underlying Tokio task"
        );
        assert!(!finished.load(Ordering::SeqCst));
    }

    #[gpui::test]
    async fn tokio_bridge_init_with_handle_shares_external_runtime(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("build runtime");
        let rt_handle = rt.handle().clone();

        let task = cx.update(|cx| {
            init_with_handle(cx, rt_handle);
            assert!(try_handle(cx).is_some());
            spawn(cx, async { "shared".to_string() })
        });
        assert_eq!(task.await.expect("join"), "shared");
        drop(rt);
    }
}
