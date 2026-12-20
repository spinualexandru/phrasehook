//! The background service, the same functions on each platform: a systemd user unit on Linux
//! ([`crate::systemd`]), and a per-user startup entry on Windows (`crate::autostart`).

#[cfg(windows)]
pub use crate::autostart::{
    SERVICE_NAME, ServiceOutput, daemon_executable, install_service, log_path, service_action,
    service_active_state, service_enabled, service_installed, service_location,
    set_service_enabled, show_service_logs, uninstall_service,
};
#[cfg(unix)]
pub use crate::systemd::{
    SERVICE_NAME, ServiceOutput, daemon_executable, install_service, service_action,
    service_active_state, service_enabled, service_installed, service_location,
    set_service_enabled, show_service_logs, uninstall_service,
};

/// What the service is, for messages.
pub const KIND: &str = if cfg!(windows) {
    "startup entry"
} else {
    "systemd user service"
};
