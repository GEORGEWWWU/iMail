pub mod components;
pub mod desktop_notification;
mod email_layout;
pub mod shell;
pub mod theme;
#[cfg(windows)]
mod update_window;

pub(super) const UI_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(16_667);
