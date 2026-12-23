//! Native desktop platform integrations: notifications, tray, clipboard, and menus (Task 8).

// Pre-declared for Wave 5 Task 8 so `Cargo.toml` / `Cargo.lock` stay frozen across parallel fan-out.
#[cfg(target_os = "linux")]
use arboard as _;
use muda as _;
use tray_icon as _;
