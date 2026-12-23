//! Single-instance IPC lock and focus/deep-link handoff via `interprocess = "2.4.11"`.
//!
//! Prevents two desktop processes from racing SQLCipher on the same account
//! database. Secondary launches send an [`ActivationMessage`] over a per-user
//! local socket (Unix domain socket on macOS/Linux, named pipe on Windows) and
//! exit immediately; the primary instance wakes and focuses its window.

use std::io::{self, BufRead, BufReader, Write};
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use interprocess::local_socket::traits::{ListenerExt as _, Stream as SyncStreamTrait};
use interprocess::local_socket::{ListenerOptions, Name, Stream as SyncStream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
use tokio::sync::mpsc;

pub const DEFAULT_SOCKET_NAME: &str = "blue.catbird.catmos.ipc";

const SHUTDOWN_SENTINEL: &str = "__catmos_ipc_shutdown__";

/// Focus / deep-link payload forwarded from a secondary launch to the primary instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationMessage {
    pub deep_link: Option<String>,
}

enum ListenerDriver {
    Tokio(tokio::task::AbortHandle),
    Thread {
        shutdown: Arc<AtomicBool>,
        socket_spec: SocketSpec,
    },
}

#[derive(Clone)]
struct SocketSpec {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    pipe_name: String,
}

impl SocketSpec {
    fn from_name(socket_name: &str) -> io::Result<Self> {
        let trimmed = socket_name.trim();
        if trimmed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "single-instance socket name cannot be empty",
            ));
        }

        #[cfg(unix)]
        {
            // Keep path well below macOS's 104-byte SUN_LEN limit by hashing long names
            // and falling back to `/tmp` when `temp_dir()` is long (e.g. `/var/folders/...`).
            let digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
            let short = &digest[..16];
            let file_name = format!("catmos-{short}.sock");
            let mut path = std::env::temp_dir().join(&file_name);
            if path.as_os_str().len() >= 96 {
                path = PathBuf::from("/tmp").join(&file_name);
            }
            Ok(Self { path })
        }

        #[cfg(windows)]
        {
            let digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
            let short = &digest[..16];
            Ok(Self {
                pipe_name: format!("blue.catbird.catmos.{short}.pipe"),
            })
        }
    }

    fn to_local_name(&self) -> io::Result<Name<'static>> {
        #[cfg(unix)]
        {
            use interprocess::local_socket::{GenericFilePath, ToFsName};
            self.path.clone().to_fs_name::<GenericFilePath>()
        }

        #[cfg(windows)]
        {
            use interprocess::local_socket::{GenericNamespaced, ToNsName};
            self.pipe_name.clone().to_ns_name::<GenericNamespaced>()
        }
    }

    fn remove_stale_file_if_present(&self) {
        #[cfg(unix)]
        {
            if self.path.exists() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    fn has_live_socket_candidate(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            std::fs::symlink_metadata(&self.path)
                .map(|m| m.file_type().is_socket())
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

/// Active primary-instance IPC lock. Dropping the guard stops the listener and
/// reclaims the Unix domain socket file.
pub struct SingleInstanceGuard {
    driver: ListenerDriver,
    socket_spec: SocketSpec,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        match &self.driver {
            ListenerDriver::Tokio(abort_handle) => {
                abort_handle.abort();
            }
            ListenerDriver::Thread {
                shutdown,
                socket_spec,
            } => {
                shutdown.store(true, Ordering::SeqCst);
                if let Ok(name) = socket_spec.to_local_name()
                    && let Ok(mut stream) = SyncStream::connect(name)
                {
                    let _ = writeln!(stream, "{SHUTDOWN_SENTINEL}");
                    let _ = stream.flush();
                }
            }
        }
        self.socket_spec.remove_stale_file_if_present();
    }
}

/// Result of attempting to acquire the single-instance lock at process startup.
pub enum InstanceRole {
    /// This process is the sole primary instance and should receive activation
    /// messages on `activations` to focus/restore its main window.
    Primary {
        guard: SingleInstanceGuard,
        activations: mpsc::UnboundedReceiver<ActivationMessage>,
    },
    /// Another instance is already running and has been notified to focus.
    /// The caller should exit immediately.
    SecondaryNotified,
}

fn serialize_message(payload: Option<String>) -> io::Result<String> {
    let mut line = serde_json::to_string(&ActivationMessage { deep_link: payload })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    line.push('\n');
    Ok(line)
}

fn parse_activation_line(line: &str) -> Option<ActivationMessage> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed == SHUTDOWN_SENTINEL {
        return None;
    }
    serde_json::from_str::<ActivationMessage>(trimmed)
        .ok()
        .or(Some(ActivationMessage { deep_link: None }))
}

fn try_notify_existing_sync(spec: &SocketSpec, payload: &Option<String>) -> io::Result<bool> {
    if !spec.has_live_socket_candidate() {
        return Ok(false);
    }
    let name = spec.to_local_name()?;
    match SyncStream::connect(name) {
        Ok(mut stream) => {
            let line = serialize_message(payload.clone())?;
            stream.write_all(line.as_bytes())?;
            stream.flush()?;
            Ok(true)
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::AddrNotAvailable
            ) =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

async fn try_notify_existing_tokio(
    spec: &SocketSpec,
    payload: &Option<String>,
) -> io::Result<bool> {
    use interprocess::local_socket::tokio::Stream as TokioStream;
    use interprocess::local_socket::traits::tokio::Stream as TokioStreamTrait;

    if !spec.has_live_socket_candidate() {
        return Ok(false);
    }
    let name = spec.to_local_name()?;
    match TokioStream::connect(name).await {
        Ok(mut stream) => {
            let line = serialize_message(payload.clone())?;
            stream.write_all(line.as_bytes()).await?;
            stream.flush().await?;
            Ok(true)
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::AddrNotAvailable
            ) =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

impl SingleInstanceGuard {
    /// Acquires the single-instance lock using an existing Tokio runtime handle
    /// and `interprocess::local_socket::tokio`.
    pub async fn acquire_tokio(
        handle: &tokio::runtime::Handle,
        socket_name: &str,
        payload: Option<String>,
    ) -> io::Result<InstanceRole> {
        use interprocess::local_socket::traits::tokio::Listener as TokioListenerTrait;

        let spec = SocketSpec::from_name(socket_name)?;

        if try_notify_existing_tokio(&spec, &payload).await? {
            return Ok(InstanceRole::SecondaryNotified);
        }

        // Remove any stale socket file left behind by a crashed previous process.
        spec.remove_stale_file_if_present();

        let listener = match ListenerOptions::new()
            .name(spec.to_local_name()?)
            .create_tokio()
        {
            Ok(listener) => listener,
            Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
                // Lost a simultaneous startup race: notify the winner instead.
                if try_notify_existing_tokio(&spec, &payload).await? {
                    return Ok(InstanceRole::SecondaryNotified);
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };

        let (tx, rx) = mpsc::unbounded_channel();
        let accept_task = handle.spawn(async move {
            loop {
                match listener.accept().await {
                    Ok(stream) => {
                        let tx_clone = tx.clone();
                        tokio::spawn(async move {
                            let mut reader = TokioBufReader::new(stream);
                            let mut line = String::new();
                            if reader.read_line(&mut line).await.is_ok()
                                && let Some(msg) = parse_activation_line(&line)
                            {
                                let _ = tx_clone.send(msg);
                            }
                        });
                    }
                    Err(err) => {
                        tracing::debug!("single-instance accept error: {err}");
                        break;
                    }
                }
            }
        });

        Ok(InstanceRole::Primary {
            guard: SingleInstanceGuard {
                driver: ListenerDriver::Tokio(accept_task.abort_handle()),
                socket_spec: spec,
            },
            activations: rx,
        })
    }

    /// Synchronous single-instance lock acquisition (suitable before GPUI or
    /// Tokio starts, or in synchronous unit tests).
    pub fn acquire(socket_name: &str, payload: Option<String>) -> io::Result<InstanceRole> {
        let spec = SocketSpec::from_name(socket_name)?;

        if try_notify_existing_sync(&spec, &payload)? {
            return Ok(InstanceRole::SecondaryNotified);
        }

        spec.remove_stale_file_if_present();

        let listener = match ListenerOptions::new()
            .name(spec.to_local_name()?)
            .create_sync()
        {
            Ok(listener) => listener,
            Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
                if try_notify_existing_sync(&spec, &payload)? {
                    return Ok(InstanceRole::SecondaryNotified);
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };

        let (tx, rx) = mpsc::unbounded_channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_bg = Arc::clone(&shutdown);

        std::thread::Builder::new()
            .name("catmos-ipc-listener".to_string())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if shutdown_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(stream) = incoming {
                        let mut reader = BufReader::new(stream);
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_ok() {
                            if line.trim() == SHUTDOWN_SENTINEL {
                                break;
                            }
                            if let Some(msg) = parse_activation_line(&line) {
                                let _ = tx.send(msg);
                            }
                        }
                    }
                }
            })?;

        Ok(InstanceRole::Primary {
            guard: SingleInstanceGuard {
                driver: ListenerDriver::Thread {
                    shutdown,
                    socket_spec: spec.clone(),
                },
                socket_spec: spec,
            },
            activations: rx,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn single_instance_second_process_notifies_primary_and_exits() {
        let name = format!("catmos-test-sync-{}", uuid::Uuid::new_v4().simple());
        let role1 = SingleInstanceGuard::acquire(&name, None).expect("primary acquire");
        let InstanceRole::Primary {
            guard: _guard,
            mut activations,
        } = role1
        else {
            panic!("expected Primary");
        };

        let role2 = SingleInstanceGuard::acquire(&name, Some("catmos://chat/c1".into()))
            .expect("secondary acquire");
        assert!(matches!(role2, InstanceRole::SecondaryNotified));

        let msg = activations.blocking_recv().expect("activation message");
        assert_eq!(msg.deep_link.as_deref(), Some("catmos://chat/c1"));
    }

    #[tokio::test]
    async fn single_instance_tokio_recovers_stale_socket_and_delivers_focus() {
        let name = format!("catmos-test-tokio-{}", uuid::Uuid::new_v4().simple());
        let handle = tokio::runtime::Handle::current();

        // Simulate a stale Unix socket file left behind after a crash.
        #[cfg(unix)]
        {
            let spec = SocketSpec::from_name(&name).expect("spec");
            std::fs::write(&spec.path, b"stale").expect("write stale file");
        }

        let role1 = SingleInstanceGuard::acquire_tokio(&handle, &name, None)
            .await
            .expect("primary acquire");
        let InstanceRole::Primary {
            guard,
            mut activations,
        } = role1
        else {
            panic!("expected Primary");
        };

        let role2 = SingleInstanceGuard::acquire_tokio(
            &handle,
            &name,
            Some("catmos://welcome?step=protect".into()),
        )
        .await
        .expect("secondary acquire");
        assert!(matches!(role2, InstanceRole::SecondaryNotified));

        let msg = tokio::time::timeout(Duration::from_secs(5), activations.recv())
            .await
            .expect("activation timeout")
            .expect("activation message");
        assert_eq!(
            msg.deep_link.as_deref(),
            Some("catmos://welcome?step=protect")
        );

        drop(guard);
    }
}
