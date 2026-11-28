use crate::ui::theme::Palette;
use chrono::{Local, TimeZone, Utc};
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

pub fn format_relative_time(ts: i64, zh: bool) -> String {
    let now = Utc::now().timestamp();
    let diff = (now - ts).max(0);
    if diff < 60 {
        return if zh { "刚刚".into() } else { "Now".into() };
    }
    if diff < 3600 {
        let m = diff / 60;
        return if zh { format!("{m}分") } else { format!("{m}m") };
    }
    if diff < 86_400 {
        let h = diff / 3600;
        return if zh { format!("{h}时") } else { format!("{h}h") };
    }
    if let Some(dt) = Local.timestamp_opt(ts, 0).single() {
        dt.format("%m/%d").to_string()
    } else {
        "--".into()
    }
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
