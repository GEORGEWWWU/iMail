pub mod components;
pub mod desktop_notification;
pub mod shell;
pub mod theme;

pub(super) const UI_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(16_667);
