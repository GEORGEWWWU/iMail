use crate::ui::theme::Palette;
use chrono::{Datelike, Local, TimeZone};
use domain::{ProviderKind, SyncState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

/// Renders a uniform 15×15 circular provider avatar (brand-tinted or solid black Apple badge + crisp 9.5px vector SVG)
/// for the unified mail list, message reader, and desktop notification cards.
pub fn provider_avatar(provider: ProviderKind, is_dark: bool, p: Palette) -> impl IntoElement {
    let (svg_path, bg, fg) = match (provider, is_dark) {
        (ProviderKind::Gmail, false) => ("providers/google.svg", rgba(0xEA433516), rgb(0xEA4335)),
        (ProviderKind::Gmail, true) => ("providers/google.svg", rgba(0xEA433526), rgb(0xF87171)),
        (ProviderKind::QqMail, false) => ("providers/qq.svg", rgba(0x12B7F518), rgb(0x0B9CD8)),
        (ProviderKind::QqMail, true) => ("providers/qq.svg", rgba(0x12B7F526), rgb(0x38BDF8)),
        (ProviderKind::Outlook, false) => ("providers/outlook.svg", rgba(0x0078D418), rgb(0x0078D4)),
        (ProviderKind::Outlook, true) => ("providers/outlook.svg", rgba(0x0078D428), rgb(0x60A5FA)),
        (ProviderKind::NetEase163, false) => ("providers/netease.svg", rgba(0xD9302516), rgb(0xD93025)),
        (ProviderKind::NetEase163, true) => ("providers/netease.svg", rgba(0xE11D4826), rgb(0xFB7185)),
        (ProviderKind::ICloud, _) => ("providers/icloud.svg", rgb(0x000000), rgb(0xFFFFFF)),
        (ProviderKind::ChinaMobile139, false) => ("providers/china_mobile.svg", rgba(0x0085D418), rgb(0x0074B4)),
        (ProviderKind::ChinaMobile139, true) => ("providers/china_mobile.svg", rgba(0x0085D42C), rgb(0x61C7F4)),
        (ProviderKind::CustomImap, _) => ("providers/imap.svg", p.bg_field, p.text_secondary),
    };
    div()
        .size(px(15.0))
        .rounded(px(999.0))
        .bg(bg)
        .when(provider == ProviderKind::ICloud && is_dark, |el| {
            el.border_1().border_color(rgba(0xFFFFFF26))
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            svg()
                .path(svg_path)
                .size(px(9.5))
                .when(provider == ProviderKind::ICloud, |el| el.mb(px(0.5)))
                .flex_shrink_0()
                .text_color(fg),
        )
}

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
