use crate::ui::theme::Palette;
use chrono::{Datelike, Local, TimeZone};
use domain::SyncState;
use gpui_kit::*;

pub fn sync_status_dot(state: &SyncState, p: Palette) -> impl IntoElement {
    let color = match state {
        SyncState::ConnectedIdle | SyncState::Idle => p.accent_green,
        SyncState::Syncing => p.accent_blue,
        SyncState::AuthExpired => p.warning,
        SyncState::Error(_) => p.danger,
        SyncState::Disabled => p.text_muted,
    };
    div()
        .size(px(6.0))
        .rounded(px(999.0))
        .bg(color)
        .flex_shrink_0()
}

pub fn format_mail_list_time(ts: i64) -> String {
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return "--".into();
    };
    let today = Local::now().date_naive();
    let format = if dt.date_naive() == today {
        "%H:%M"
    } else if dt.year() == today.year() {
        "%m/%d"
    } else {
        "%Y-%m-%d"
    };
    dt.format(format).to_string()
}

pub fn format_full_time(ts: i64) -> String {
    if let Some(dt) = Local.timestamp_opt(ts, 0).single() {
        dt.format("%Y-%m-%d %H:%M").to_string()
    } else {
        "--".into()
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
