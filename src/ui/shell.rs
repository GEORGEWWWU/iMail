use crate::i18n::strings;
use crate::link_safety::{LinkSafetyLevel, LinkSafetyReport, check_link_safety};
use crate::ui::components::*;
use crate::ui::UI_FRAME_INTERVAL;
use crate::ui::desktop_notification::{
    DesktopNotificationCard, DesktopNotificationPayload, NOTIF_CANVAS_H, NOTIF_CANVAS_W,
    NOTIF_SLOT_STRIDE, encode_locale, encode_theme_mode,
};
use crate::ui::email_layout;
use crate::ui::theme::{Palette, lucide_icon};
#[cfg(windows)]
use crate::ui::update_window::UpdateWindow;
use domain::*;
use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as BaseElementExt, SelectableText, TextSelection};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Sizable, Theme as ComponentTheme, ThemeMode as ComponentThemeMode};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use mime_reader::{EmailLength, InlineSpan, SafeBlock, SafeDocument, TextAlign};
use security::{CredentialStore, StoredSecret};
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use storage::{DailyMailCount, MailDatabase};
use sync_engine::{NewMailNotice, SyncEvent, SyncManager};

const PAGE_SIZE: usize = 50;
const MAIL_ROW_HEIGHT: f32 = 80.0;
const MAIL_ROW_STRIDE: f32 = MAIL_ROW_HEIGHT + 2.0;
const SCROLLBAR_HOLD: Duration = Duration::from_millis(650);
const SCROLLBAR_FADE: Duration = Duration::from_millis(260);
const SCROLLBAR_FADE_FRAME: Duration = Duration::from_millis(33);

#[derive(Clone, Copy)]
enum ScrollPane {
    MailList,
    Reader,
    Settings,
}
const SIDEBAR_WIDTH: f32 = 184.0;
const SIDEBAR_TRANSITION: Duration = Duration::from_millis(240);
const READER_PADDING_X: f32 = 28.0;

fn mail_list_width(compact: bool) -> f32 {
    if compact { 290.0 } else { 330.0 }
}

/// Damped wheel scrolling, optional uncapped VSync stepping, and auto-fading overlay scrollbar.
struct SmoothScroll {
    handle: ScrollHandle,
    target_y: f32,
    current_y: f32,
    scrollbar_opacity: f32,
    top_btn_opacity: f32,
    last_scroll_at: Option<Instant>,
    last_step_at: Option<Instant>,
    motion_running: bool,
    fade_running: bool,
    hold_epoch: u64,
}

impl SmoothScroll {
    fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            target_y: 0.0,
            current_y: 0.0,
            scrollbar_opacity: 0.0,
            top_btn_opacity: 0.0,
            last_scroll_at: None,
            last_step_at: None,
            motion_running: false,
            fade_running: false,
            hold_epoch: 0,
        }
    }

    fn reset_to_top(&mut self) {
        self.target_y = 0.0;
        self.current_y = 0.0;
        self.top_btn_opacity = 0.0;
        self.last_scroll_at = None;
        self.last_step_at = None;
        self.motion_running = false;
        self.scrollbar_opacity = 0.0;
        self.handle.set_offset(point(px(0.0), px(0.0)));
    }

    fn max_scroll_y(&self) -> f32 {
        let max: f32 = self.handle.max_offset().y.into();
        max.max(0.0)
    }

    fn viewport_h(&self) -> f32 {
        let height: f32 = self.handle.bounds().size.height.into();
        height.max(1.0)
    }

    fn push_wheel(&mut self, delta_y: f32, precise: bool) -> bool {
        let max_y = self.max_scroll_y();
        let offset: f32 = self.handle.offset().y.into();
        self.current_y = offset.clamp(-max_y, 0.0);

        let base = if precise || !self.motion_running {
            self.current_y
        } else {
            self.target_y
        };
        let target = (base + delta_y).clamp(-max_y, 0.0);
        if target == base {
            return false;
        }

        self.target_y = target;
        if precise {
            self.current_y = target;
            self.handle.set_offset(point(px(0.0), px(target)));
        }
        true
    }

    fn step(&mut self, now: Instant) -> bool {
        let elapsed = self.last_step_at.replace(now).map_or(UI_FRAME_INTERVAL, |last| now - last);
        let max_y = self.max_scroll_y();
        self.target_y = self.target_y.clamp(-max_y, 0.0);
        let delta = self.target_y - self.current_y;
        if delta.abs() < 0.5 {
            self.current_y = self.target_y;
        } else {
            let alpha = 1.0 - (-20.0 * elapsed.as_secs_f32()).exp();
            self.current_y = (self.current_y + delta * alpha).clamp(-max_y, 0.0);
        }
        self.handle.set_offset(point(px(0.0), px(self.current_y)));
        self.current_y != self.target_y
    }

    /// Advances scroll motion, return-to-top button opacity, and scrollbar fade at uncapped native refresh rate.
    /// Returns `(needs_next_frame, motion_just_stopped)`.
    fn step_uncapped_frame(&mut self, now: Instant, animate_top_btn: bool) -> (bool, bool) {
        let dt = self
            .last_step_at
            .replace(now)
            .map_or(1.0 / 120.0, |last| now.saturating_duration_since(last).as_secs_f32())
            .clamp(0.0005, 0.05);

        let mut motion_just_stopped = false;
        if self.motion_running {
            let max_y = self.max_scroll_y();
            self.target_y = self.target_y.clamp(-max_y, 0.0);
            let delta = self.target_y - self.current_y;
            if delta.abs() < 0.2 {
                self.current_y = self.target_y;
                self.motion_running = false;
                motion_just_stopped = true;
            } else {
                let alpha = 1.0 - (-20.0 * dt).exp();
                self.current_y = (self.current_y + delta * alpha).clamp(-max_y, 0.0);
            }
            self.handle.set_offset(point(px(0.0), px(self.current_y)));
            self.last_scroll_at = Some(now);
        } else {
            let max_y = self.max_scroll_y();
            let offset: f32 = self.handle.offset().y.into();
            self.current_y = offset.clamp(-max_y, 0.0);
        }

        let mut top_btn_animating = false;
        if animate_top_btn {
            let want = if -self.current_y > 140.0 { 1.0_f32 } else { 0.0_f32 };
            let diff = want - self.top_btn_opacity;
            if diff.abs() < 0.01 {
                self.top_btn_opacity = want;
            } else {
                let alpha = 1.0 - (-18.0 * dt).exp();
                self.top_btn_opacity = (self.top_btn_opacity + diff * alpha).clamp(0.0, 1.0);
                top_btn_animating = (want - self.top_btn_opacity).abs() >= 0.01;
                if !top_btn_animating {
                    self.top_btn_opacity = want;
                }
            }
        }

        let mut scrollbar_fading = false;
        if let Some(last_scroll) = self.last_scroll_at {
            let elapsed = now.saturating_duration_since(last_scroll);
            if elapsed < SCROLLBAR_HOLD {
                self.scrollbar_opacity = 1.0;
            } else if elapsed < SCROLLBAR_HOLD + SCROLLBAR_FADE {
                let progress = (elapsed - SCROLLBAR_HOLD).as_secs_f32() / SCROLLBAR_FADE.as_secs_f32();
                self.scrollbar_opacity = (1.0 - progress).clamp(0.0, 1.0);
                scrollbar_fading = self.scrollbar_opacity > 0.005;
                if !scrollbar_fading {
                    self.scrollbar_opacity = 0.0;
                    self.last_scroll_at = None;
                    self.fade_running = false;
                }
            } else {
                self.scrollbar_opacity = 0.0;
                self.last_scroll_at = None;
                self.fade_running = false;
            }
        } else {
            self.scrollbar_opacity = 0.0;
        }

        let needs_next_frame = self.motion_running || top_btn_animating || scrollbar_fading;
        if !needs_next_frame {
            self.last_step_at = None;
        }
        (needs_next_frame, motion_just_stopped)
    }

    fn update_scrollbar(&mut self) -> (bool, Option<Duration>) {
        let elapsed = self.last_scroll_at.map_or(SCROLLBAR_HOLD + SCROLLBAR_FADE, |last| last.elapsed());
        let remaining = SCROLLBAR_HOLD.saturating_sub(elapsed);
        if !remaining.is_zero() {
            return (false, Some(remaining));
        }

        let progress = (elapsed - SCROLLBAR_HOLD).as_secs_f32() / SCROLLBAR_FADE.as_secs_f32();
        let opacity = (1.0 - progress).max(0.0);
        let changed = self.scrollbar_opacity != opacity;
        self.scrollbar_opacity = opacity;
        self.fade_running = opacity > 0.0;
        (changed, self.fade_running.then_some(SCROLLBAR_FADE_FRAME))
    }

    /// Renders an ultra-thin (4px), low-opacity overlay scrollbar visible only while scrolling.
    fn render_thin_scrollbar(&self, is_dark: bool) -> Option<AnyElement> {
        let max_y = self.max_scroll_y();
        if max_y <= 1.0 || self.scrollbar_opacity <= 0.01 {
            return None;
        }
        let vp_h = self.viewport_h();
        let total_h = vp_h + max_y;
        let track_pad = 6.0_f32;
        let track_h = (vp_h - track_pad * 2.0).max(20.0);
        let thumb_h = ((vp_h / total_h) * track_h).clamp(26.0_f32.min(track_h), track_h);
        let progress = (-self.current_y / max_y).clamp(0.0, 1.0);
        let thumb_top = track_pad + progress * (track_h - thumb_h);

        let thumb_color = if is_dark {
            rgba(0xFFFFFF42)
        } else {
            rgba(0x00000038)
        };

        Some(
            div()
                .absolute()
                .top(px(thumb_top))
                .right(px(3.0))
                .w(px(4.0))
                .h(px(thumb_h))
                .rounded(px(999.0))
                .bg(thumb_color)
                .opacity(self.scrollbar_opacity)
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmModalKind {
    ClearMailCache,
    ResetToDefaults,
}

#[derive(Clone)]
struct ToastState {
    ok: bool,
    msg: String,
    epoch: usize,
    opacity: f32,
    started_at: Instant,
}

#[derive(Clone)]
struct ReaderContextMenu {
    position: Point<Pixels>,
    selected_text: String,
    link_href: Option<String>,
}

/// Compact, modern, theme-synced GPUI popup menu for the Windows system tray right-click.
struct TrayMenuPopup {
    theme_mode: ThemeMode,
    locale: Locale,
    main_app: WeakEntity<IMailApp>,
    main_hwnd: Option<isize>,
    quit_flag: Arc<AtomicBool>,
    sync_manager: Arc<SyncManager>,
}

impl TrayMenuPopup {
    fn new(
        theme_mode: ThemeMode,
        locale: Locale,
        main_app: WeakEntity<IMailApp>,
        main_hwnd: Option<isize>,
        quit_flag: Arc<AtomicBool>,
        sync_manager: Arc<SyncManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Dismiss immediately when clicking anywhere outside the tray menu
        cx.observe_window_activation(window, |_, window, _| {
            if !window.is_window_active() {
                window.remove_window();
            }
        })
        .detach();

        Self {
            theme_mode,
            locale,
            main_app,
            main_hwnd,
            quit_flag,
            sync_manager,
        }
    }
}

impl Render for TrayMenuPopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, _) = Palette::resolve(self.theme_mode, window.appearance());
        let zh = self.locale == Locale::ZhCn;

        div()
            .size_full()
            .bg(p.bg_surface)
            .p(px(6.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(2.0))
            .child(
                div()
                    .id("tray-open")
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .hover(|st| st.bg(p.bg_hover))
                    .active(|st| st.bg(p.bg_selected))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .child(lucide_icon(IconName::AppWindow, 14.0, p.text_secondary))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text_primary)
                            .child(if zh { "打开" } else { "Open" }),
                    )
                    .on_click(cx.listener(|this, _, window, _| {
                        if let Some(h) = this.main_hwnd {
                            platform_windows::show_window_by_hwnd(h);
                        }
                        window.remove_window();
                    })),
            )
            .child(
                div()
                    .id("tray-sync")
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .hover(|st| st.bg(p.bg_hover))
                    .active(|st| st.bg(p.bg_selected))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .child(lucide_icon(IconName::RefreshCw, 14.0, p.text_secondary))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text_primary)
                            .child(if zh { "同步" } else { "Sync" }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let _ = this.main_app.update(cx, |app, cx| {
                            app.trigger_sync_all(cx);
                        });
                        window.remove_window();
                    })),
            )
            .child(
                div()
                    .id("tray-quit")
                    .mt(px(2.0))
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .hover(|st| st.bg(p.danger_soft))
                    .active(|st| st.bg(p.danger_soft))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .child(lucide_icon(IconName::Power, 14.0, p.danger))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.danger)
                            .child(if zh { "退出" } else { "Quit" }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.quit_flag.store(true, Ordering::Relaxed);
                        this.sync_manager.shutdown();
                        let _ = this.main_app.update(cx, |app, cx| {
                            app.close_all_desktop_notifications(cx);
                        });
                        window.remove_window();
                        cx.quit();
                    })),
            )
    }
}

struct ManualSync {
    request_id: usize,
    pending: HashSet<String>,
    failures: usize,
}

#[derive(Clone, Debug)]
enum RemoteImageState {
    Loading,
    Ready(PathBuf, (u32, u32)),
    Failed,
}

impl RemoteImageState {
    fn from_cached_path(path: PathBuf) -> Self {
        match image::ImageReader::open(&path).ok().and_then(|reader| reader.into_dimensions().ok()) {
            Some(dimensions) => Self::Ready(path, dimensions),
            None => Self::Failed,
        }
    }
}

pub struct IMailApp {
    db: MailDatabase,
    creds: Arc<CredentialStore>,
    sync_manager: Arc<SyncManager>,
    rt: tokio::runtime::Handle,
    data_dir: PathBuf,
    hwnd: Option<isize>,
    scale_factor: f32,
    tray_menu_window: Option<AnyWindowHandle>,
    desktop_notif_slots: [Option<(u64, AnyWindowHandle)>; 3],
    desktop_notif_seq: u64,
    shared_theme_mode: Arc<AtomicU8>,
    shared_locale: Arc<AtomicU8>,
    shared_low_perf: Arc<AtomicBool>,
    minimize_to_tray_flag: Arc<AtomicBool>,
    quit_flag: Arc<AtomicBool>,
    uncapped_frame_scheduled: bool,

    settings: AppSettings,
    #[cfg(windows)]
    update_check: Option<bool>,
    #[cfg(windows)]
    update_window: Option<WindowHandle<UpdateWindow>>,
    accounts: Vec<Account>,
    messages: Vec<MessageSummary>,
    total_messages: usize,
    page: usize,
    counts: (usize, usize, usize, usize),

    nav: NavSection,
    quick_filter: QuickFilter,
    sidebar_collapsed: bool,
    sidebar_accounts_scroll: ScrollHandle,

    // Smooth damped scroll engines for mail list, message reader & settings
    list_scroll: SmoothScroll,
    reader_scroll: SmoothScroll,
    settings_scroll: SmoothScroll,

    // Icon interaction animation epochs
    sync_anim_epoch: usize,
    sync_in_flight: bool,
    manual_sync: Option<ManualSync>,
    theme_anim_epoch: usize,
    sidebar_anim_epoch: usize,
    sidebar_anim_started: Option<Instant>,
    locale_anim_epoch: usize,

    selected_message_id: Option<String>,
    selected_detail: Option<MessageDetail>,
    reader_document: OnceCell<SafeDocument>,
    reader_plain_mode: bool,
    reader_block_images: bool,
    remote_image_cache: HashMap<String, RemoteImageState>,
    reader_focus: FocusHandle,
    reader_doc_epoch: usize,
    reader_context_menu: Option<ReaderContextMenu>,

    search_input: Entity<InputState>,
    active_search: String,

    // Add Account & Account Manager modal state
    show_accounts_dialog: bool,
    show_add_dialog: bool,
    daily_mail_counts: HashMap<chrono::NaiveDate, DailyMailCount>,
    heatmap_hovered: Option<chrono::NaiveDate>,
    pointer_frame_pending: bool,
    new_provider: ProviderKind,
    new_auth_kind: AuthKind,
    email_input: Entity<InputState>,
    host_input: Entity<InputState>,
    port_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    oauth_client_input: Entity<InputState>,
    oauth_secret_input: Entity<InputState>,
    oauth_pending_refresh: Option<String>,
    oauth_pending_expires: Option<i64>,
    oauth_authorizing: bool,
    dialog_status: Option<(bool, String)>,
    testing_connection: bool,
    netease_verification: Option<Task<()>>,

    // Confirmation modal for sensitive / high-risk actions (with double-confirm checkbox)
    confirm_modal: Option<ConfirmModalKind>,
    confirm_checked: bool,

    // Email hyperlink security review modal
    link_safety_modal: Option<LinkSafetyModalState>,
    link_safety_seq: u64,

    toast: Option<ToastState>,
    toast_epoch: usize,
}

#[derive(Clone)]
struct LinkSafetyModalState {
    request_id: u64,
    url: String,
    checking: bool,
    report: Option<LinkSafetyReport>,
}

fn sync_component_theme(mode: ThemeMode, window: &mut Window, cx: &mut App) {
    let (_, is_dark) = Palette::resolve(mode, window.appearance());
    let target = if is_dark {
        ComponentThemeMode::Dark
    } else {
        ComponentThemeMode::Light
    };
    ComponentTheme::change(target, Some(window), cx);
}

impl IMailApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: MailDatabase,
        creds: Arc<CredentialStore>,
        sync_manager: Arc<SyncManager>,
        rt: tokio::runtime::Handle,
        data_dir: PathBuf,
        initial_theme: Option<ThemeMode>,
        initial_view: Option<String>,
        initial_open_msg: Option<String>,
        hwnd: Option<isize>,
        minimize_to_tray_flag: Arc<AtomicBool>,
        quit_flag: Arc<AtomicBool>,
        #[cfg(windows)] tray: Option<Arc<platform_windows::SystemTrayHandle>>,
        #[cfg(not(windows))] _tray: Option<Arc<()>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut settings = db.load_settings().unwrap_or_default();
        if settings.default_poll_interval_secs >= 300 {
            settings.default_poll_interval_secs = 30;
            let _ = db.save_settings(&settings);
        }
        sync_manager.set_poll_interval_secs(settings.default_poll_interval_secs);
        if let Some(t) = initial_theme {
            settings.theme = t;
        }
        // Sync auto-start toggle with actual Windows Registry state
        settings.auto_start_enabled = platform_windows::is_auto_start_enabled();
        minimize_to_tray_flag.store(settings.minimize_to_tray_on_close, Ordering::Relaxed);
        let initial_sidebar_collapsed = settings.sidebar_collapsed;

        sync_component_theme(settings.theme, window, cx);

        // Live OS Dark/Light tracking when ThemeMode::Auto is active
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.settings.theme == ThemeMode::Auto {
                sync_component_theme(this.settings.theme, window, cx);
                cx.notify();
            }
        })
        .detach();

        // Subscribe to SyncManager BEFORE spawning actors so startup pull & add-account pull never miss events!
        let mut sync_rx = sync_manager.subscribe();
        let data_dir_for_loop = data_dir.clone();

        // Unified low-overhead background UI bridge (120ms, ~0% CPU):
        // 1. Handles Windows system tray clicks & right-click GPUI menu
        // 2. Drains SyncEvents -> live UI reload + Windows native Toast notifications
        // 3. Polls IPC deep-link file -> opens exact email clicked from Windows Notification Center
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;

                // 1. System Tray events
                #[cfg(windows)]
                if let Some(ref tray_handle) = tray {
                    while let Some(action) = tray_handle.poll_action() {
                        match action {
                            platform_windows::TrayAction::ShowWindow => {
                                let _ = this.update(cx, |this, cx| {
                                    this.close_tray_menu_if_open(cx);
                                    if let Some(h) = this.hwnd {
                                        platform_windows::show_window_by_hwnd(h);
                                    }
                                    cx.notify();
                                });
                            }
                            platform_windows::TrayAction::OpenContextMenu => {
                                let _ = this.update(cx, |this, cx| {
                                    this.open_tray_context_menu(cx);
                                });
                            }
                        }
                    }
                }

                // 2. SyncEngine live events (auto-refresh UI + dispatch native Windows Toast notifications)
                let mut need_reload = false;
                let mut manual_results = Vec::new();
                let mut incoming_notices: Vec<NewMailNotice> = Vec::new();
                loop {
                    match sync_rx.try_recv() {
                        Ok(SyncEvent::AccountUpdated(_)) => {
                            need_reload = true;
                        }
                        Ok(SyncEvent::NewMessages(mut notices)) => {
                            need_reload = true;
                            incoming_notices.append(&mut notices);
                        }
                        Ok(SyncEvent::ManualSyncCompleted { account_id, request_id, success }) => {
                            need_reload = true;
                            manual_results.push((account_id, request_id, success));
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                            need_reload = true;
                        }
                        Err(_) => break,
                    }
                }
                if need_reload {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(sync) = &mut this.manual_sync {
                            for (account_id, request_id, success) in manual_results {
                                if request_id == sync.request_id
                                    && sync.pending.remove(&account_id)
                                    && !success
                                {
                                    sync.failures += 1;
                                }
                            }
                            if sync.pending.is_empty() {
                                let success = sync.failures == 0;
                                let message = match (success, this.settings.locale == Locale::ZhCn) {
                                    (true, true) => "同步完成",
                                    (true, false) => "Sync completed",
                                    (false, true) => "邮箱同步失败，后台会继续重试",
                                    (false, false) => "Mail sync failed. Retrying automatically.",
                                };
                                this.manual_sync = None;
                                this.sync_in_flight = false;
                                this.show_toast(success, message, cx);
                            }
                        } else {
                            this.sync_in_flight = false;
                        }
                        this.reload_all();
                        if !incoming_notices.is_empty() {
                            // Shared official notification sound (plays once per incoming batch).
                            // Triggered if either the global/Toast sound or Desktop Card sound is enabled.
                            let play_for_toast = this.settings.notification_sound_enabled;
                            let play_for_desktop = this.settings.desktop_notification_enabled
                                && this.settings.desktop_notification_sound_enabled;
                            if (play_for_toast || play_for_desktop)
                                && this.settings.notification_sound_volume > 0
                            {
                                platform_windows::play_notification_sound(
                                    &this.settings.notification_sound_id,
                                    this.settings.notification_sound_volume,
                                );
                            }

                            // 1. Native Windows Toast is always enabled and independent of desktop cards.
                            for notice in incoming_notices.iter().take(3) {
                                platform_windows::show_mail_toast_notification(
                                    &notice.msg_id,
                                    &notice.from_name,
                                    &notice.subject,
                                    &notice.snippet,
                                    notice.avatar_path.as_deref(),
                                );
                            }

                            // 2. iMail GPU Desktop Notification Cards (ignores system DND & notification limits).
                            if this.settings.desktop_notification_enabled {
                                let batch: Vec<DesktopNotificationPayload> = incoming_notices
                                    .iter()
                                    .take(3)
                                    .map(|notice| DesktopNotificationPayload {
                                        msg_id: Some(notice.msg_id.clone()),
                                        provider: notice.provider,
                                        account_email: notice.account_email.clone(),
                                        from_name: notice.from_name.clone(),
                                        from_addr: notice.from_addr.clone(),
                                        subject: notice.subject.clone(),
                                        snippet: notice.snippet.clone(),
                                        avatar_path: notice.avatar_path.clone(),
                                    })
                                    .collect();
                                this.enqueue_desktop_notifications(batch, cx);
                            }
                        }
                        cx.notify();
                    });
                }

                // 3. Windows Action Center Toast deep-link open (`imail://open?msg=<id>`)
                if let Some(msg_id) = platform_windows::consume_pending_open_msg(&data_dir_for_loop) {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(h) = this.hwnd {
                            platform_windows::show_window_by_hwnd(h);
                        }
                        this.open_message_from_notification(&msg_id, cx);
                    });
                }
            }
        })
        .detach();

        let s = strings(settings.locale);
        let default_provider = ProviderKind::QqMail;
        let init_tpl = providers::template_for(default_provider);
        let zh = settings.locale == Locale::ZhCn;

        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(s.search_placeholder));
        let email_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if zh {
                init_tpl.email_placeholder_zh
            } else {
                init_tpl.email_placeholder_en
            })
        });
        let host_input = cx.new(|cx| InputState::new(window, cx).default_value(init_tpl.imap_host));
        let port_input = cx.new(|cx| InputState::new(window, cx).default_value(init_tpl.imap_port.to_string()));
        let secret_input = cx.new(|cx| InputState::new(window, cx).placeholder("16 位授权码（非登录密码）"));
        let oauth_client_input = cx.new(|cx| InputState::new(window, cx).placeholder("OAuth 2.0 Client ID（必填）"));
        let oauth_secret_input = cx.new(|cx| InputState::new(window, cx).placeholder("OAuth 2.0 Client Secret（Google 桌面端必填）"));

        // Live clear-button visibility on every keystroke + Enter to search!
        cx.subscribe(&search_input, |this: &mut Self, state, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                let current = state.read(cx).value().to_string();
                if current.is_empty() && !this.active_search.is_empty() {
                    this.active_search.clear();
                    this.page = 0;
                    this.reload_messages();
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                this.active_search = state.read(cx).value().to_string();
                this.page = 0;
                this.reload_messages();
                cx.notify();
            }
            _ => {}
        })
        .detach();

        // Update the displayed suffix when the user types a full address.
        cx.subscribe(&email_input, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if this.new_provider == ProviderKind::NetEase163 {
                    this.dialog_status = None;
                }
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&secret_input, |this: &mut Self, _, event: &InputEvent, cx| {
            if this.new_provider == ProviderKind::NetEase163 && matches!(event, InputEvent::Change) {
                this.dialog_status = None;
                cx.notify();
            }
        })
        .detach();

        let nav = match initial_view.as_deref() {
            Some("settings") | Some("settings-preview-notif") => NavSection::Settings,
            Some("unread") => NavSection::Unread,
            Some("starred") => NavSection::Starred,
            _ => NavSection::Inbox,
        };
        let auto_preview_notif = matches!(initial_view.as_deref(), Some("settings-preview-notif"));
        let show_add_dialog = matches!(initial_view.as_deref(), Some("add-account"));

        let shared_theme_mode = Arc::new(AtomicU8::new(encode_theme_mode(settings.theme)));
        let shared_locale = Arc::new(AtomicU8::new(encode_locale(settings.locale)));
        let shared_low_perf = Arc::new(AtomicBool::new(settings.low_performance_mode));

        let mut app = Self {
            db,
            creds,
            sync_manager,
            rt,
            data_dir,
            hwnd,
            scale_factor: window.scale_factor(),
            tray_menu_window: None,
            desktop_notif_slots: [None, None, None],
            desktop_notif_seq: 0,
            shared_theme_mode,
            shared_locale,
            shared_low_perf,
            minimize_to_tray_flag,
            quit_flag,
            uncapped_frame_scheduled: false,
            settings,
            #[cfg(windows)]
            update_check: None,
            #[cfg(windows)]
            update_window: None,
            accounts: Vec::new(),
            messages: Vec::new(),
            total_messages: 0,
            page: 0,
            counts: (0, 0, 0, 0),
            nav,
            quick_filter: QuickFilter::All,
            sidebar_collapsed: initial_sidebar_collapsed,
            sidebar_accounts_scroll: ScrollHandle::new(),
            list_scroll: SmoothScroll::new(),
            reader_scroll: SmoothScroll::new(),
            settings_scroll: SmoothScroll::new(),
            sync_anim_epoch: 0,
            sync_in_flight: false,
            manual_sync: None,
            theme_anim_epoch: 0,
            sidebar_anim_epoch: 0,
            sidebar_anim_started: None,
            locale_anim_epoch: 0,
            selected_message_id: None,
            selected_detail: None,
            reader_document: OnceCell::new(),
            reader_plain_mode: false,
            reader_block_images: false,
            remote_image_cache: HashMap::new(),
            reader_focus: cx.focus_handle(),
            reader_doc_epoch: 1,
            reader_context_menu: None,
            search_input,
            active_search: String::new(),
            show_accounts_dialog: false,
            show_add_dialog,
            daily_mail_counts: HashMap::new(),
            heatmap_hovered: None,
            pointer_frame_pending: false,
            new_provider: default_provider,
            new_auth_kind: init_tpl.auth_kind,
            email_input,
            host_input,
            port_input,
            secret_input,
            oauth_client_input,
            oauth_secret_input,
            oauth_pending_refresh: None,
            oauth_pending_expires: None,
            oauth_authorizing: false,
            dialog_status: None,
            testing_connection: false,
            netease_verification: None,
            confirm_modal: None,
            confirm_checked: false,
            link_safety_modal: None,
            link_safety_seq: 0,
            toast: None,
            toast_epoch: 0,
        };

        app.reload_all();

        // If launched directly from a Windows Notification Center Toast click, open that exact email!
        if let Some(ref msg_id) = initial_open_msg {
            app.open_message_by_id(msg_id);
            app.prefetch_reader_images(cx);
        }

        // Automatically pull all enabled accounts on every startup!
        let enabled_accounts: Vec<Account> =
            app.accounts.iter().filter(|a| a.enabled).cloned().collect();
        if !enabled_accounts.is_empty() {
            app.sync_in_flight = true;
            app.sync_anim_epoch += 1;
            for acc in enabled_accounts {
                app.sync_manager.spawn_account_actor(
                    &app.rt,
                    acc,
                    app.db.clone(),
                    app.creds.clone(),
                );
            }
        }

        if auto_preview_notif {
            app.preview_desktop_notification_card(cx);
        }
        #[cfg(windows)]
        if app.settings.auto_check_updates {
            app.check_for_updates(false, window, cx);
        }

        app
    }

    #[cfg(windows)]
    pub(crate) fn show_update_result(&mut self, success: bool, cx: &mut Context<Self>) {
        let message = match (success, self.settings.locale == Locale::ZhCn) {
            (true, true) => format!("iMail 已更新到 v{}", crate::updater::CURRENT_VERSION),
            (true, false) => format!("iMail was updated to v{}", crate::updater::CURRENT_VERSION),
            (false, true) => "更新失败，已恢复原版本".into(),
            (false, false) => "The update failed. The previous version was restored.".into(),
        };
        self.show_toast(success, message, cx);
    }

    #[cfg(windows)]
    fn check_for_updates(&mut self, manual: bool, window: &Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.update_window.take() {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                self.update_window = Some(handle);
                return;
            }
        }
        if let Some(existing) = &mut self.update_check {
            *existing |= manual;
            return;
        }
        self.update_check = Some(manual);
        let display = window.display(cx).map(|display| display.id());
        let task = self.rt.spawn_blocking(crate::updater::check);
        cx.spawn(async move |view, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|result| result);
            let weak = view.clone();
            let _ = view.update(cx, |this, cx| {
                let manual = this.update_check.take().unwrap_or(false);
                cx.notify();
                if !manual && !this.settings.auto_check_updates {
                    return;
                }
                let zh = this.settings.locale == Locale::ZhCn;
                let (ok, message) = match result {
                    Ok(Some(release)) if this.settings.ignored_update_version.as_deref() != Some(&release.version.to_string()) => {
                        let version = release.version.to_string();
                        let bounds = Bounds::centered(display, size(px(480.0), px(232.0)), cx);
                        let locale = this.settings.locale;
                        let theme = this.settings.theme;
                        let runtime = this.rt.clone();
                        let quit = this.quit_flag.clone();
                        let result = cx.open_window(
                            WindowOptions {
                                window_bounds: Some(WindowBounds::Windowed(bounds)),
                                display_id: display,
                                is_resizable: false,
                                is_minimizable: false,
                                kind: WindowKind::Normal,
                                titlebar: Some(TitlebarOptions {
                                    title: Some(if zh { "iMail 软件更新" } else { "iMail Software Update" }.into()),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            },
                            |_, cx| cx.new(|_| UpdateWindow::new(release, locale, theme, runtime, quit, move |cx| {
                                weak.update(cx, |app, cx| {
                                    let mut settings = app.settings.clone();
                                    settings.ignored_update_version = Some(version.clone());
                                    if let Err(error) = app.db.save_settings(&settings) {
                                        tracing::warn!(%error, "Could not save ignored iMail update");
                                        return false;
                                    }
                                    app.settings = settings;
                                    cx.notify();
                                    true
                                }).unwrap_or(false)
                            })),
                        );
                        match result {
                            Ok(handle) => {
                                this.update_window = Some(handle);
                                return;
                            }
                            Err(error) => {
                                tracing::warn!(%error, "Could not open the update window");
                                (false, if zh { "无法打开更新窗口" } else { "Could not open the update window" })
                            }
                        }
                    }
                    Ok(Some(_)) => (true, if zh { "已忽略这个版本" } else { "This version was skipped" }),
                    Ok(None) => (true, if zh { "iMail 已是最新版本" } else { "iMail is up to date" }),
                    Err(error) => {
                        tracing::warn!(%error, "Could not check for iMail updates");
                        (false, if zh { "检查更新失败，请检查网络后重试" } else { "Update check failed. Check your connection and try again." })
                    }
                };
                if manual {
                    this.show_toast(ok, message, cx);
                }
            });
        }).detach();
        cx.notify();
    }

    #[cfg(windows)]
    fn render_update_settings(&self, p: Palette, zh: bool, cx: &mut Context<Self>) -> Div {
        let checking = self.update_check.is_some();
        div().p(px(15.0)).rounded(px(12.0)).bg(p.bg_subtle)
            .flex().flex_col().gap(px(12.0))
            .child(div().flex().items_center().justify_between().gap(px(12.0))
                .child(div().flex().items_center().gap(px(8.0))
                    .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(p.text_primary)
                        .child(if zh { "软件更新" } else { "Software Update" }))
                    .child(div().text_size(px(12.0)).text_color(p.text_secondary)
                        .child(format!("v{}", crate::updater::display_version()))))
                .child(div().id("check-for-updates").px(px(12.0)).py(px(6.0)).rounded(px(7.0)).bg(p.bg_field)
                    .text_size(px(12.5)).text_color(p.text_primary)
                    .hover(move |style| style.bg(p.bg_hover)).cursor_pointer()
                    .child(match (checking, zh) {
                        (true, true) => "正在检查…",
                        (true, false) => "Checking…",
                        (false, true) => "检查更新",
                        (false, false) => "Check for updates",
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.check_for_updates(true, window, cx)))))
            .child(div().flex().items_center().justify_between().gap(px(12.0))
                .child(div().flex().flex_col().gap(px(2.0))
                    .child(div().text_size(px(12.5)).text_color(p.text_primary)
                        .child(if zh { "自动检查更新" } else { "Check for updates automatically" }))
                    .child(div().text_size(px(11.5)).text_color(p.text_secondary)
                        .child(if zh { "启动 iMail 时检查，有新版本时弹窗提醒。" } else { "Check at startup and show a window when an update is available." })))
                .child(Self::render_flat_switch("toggle-auto-update", self.settings.auto_check_updates, p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut settings = this.settings.clone();
                        settings.auto_check_updates = !settings.auto_check_updates;
                        if let Err(error) = this.db.save_settings(&settings) {
                            tracing::warn!(%error, "Could not save automatic update setting");
                            let message = if this.settings.locale == Locale::ZhCn { "无法保存更新设置" } else { "Could not save update settings" };
                            this.show_toast(false, message, cx);
                            return;
                        }
                        this.settings = settings;
                        cx.notify();
                    }))))
    }

    /// Deep-links directly to a specific message by ID (used when clicking a Windows Toast notification).
    fn open_message_by_id(&mut self, msg_id: &str) {
        self.nav = NavSection::Inbox;
        self.quick_filter = QuickFilter::All;
        self.active_search.clear();
        self.page = 0;
        self.selected_message_id = Some(msg_id.to_string());
        let _ = self.db.set_read(msg_id, true);
        self.reload_messages();
        self.load_reader_detail(msg_id);
        self.reader_doc_epoch = self.reader_doc_epoch.wrapping_add(1);
        self.reader_context_menu = None;
        self.reader_scroll.reset_to_top();
    }

    pub(crate) fn open_message_from_notification(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        self.open_message_by_id(msg_id);
        self.prefetch_reader_images(cx);
        cx.notify();
    }

    pub(crate) fn release_desktop_notification_slot(&mut self, slot: usize, card_id: u64) {
        if let Some(entry) = self.desktop_notif_slots.get_mut(slot) {
            if entry.map(|(id, _)| id) == Some(card_id) {
                *entry = None;
            }
        }
    }

    pub(crate) fn close_all_desktop_notifications(&mut self, cx: &mut Context<Self>) {
        for slot in &mut self.desktop_notif_slots {
            if let Some((_, handle)) = slot.take() {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
        }
    }

    fn enqueue_desktop_notifications(
        &mut self,
        payloads: Vec<DesktopNotificationPayload>,
        cx: &mut Context<Self>,
    ) {
        for (idx, payload) in payloads.into_iter().enumerate() {
            let delay_ms = (idx as u64) * 90;
            self.schedule_desktop_notification_card(payload, delay_ms, cx);
        }
    }

    /// Opens a desktop notification popup asynchronously so `IMailApp` is never leased
    /// during `cx.open_window`, and reveals/positions its Win32 HWND ONLY after
    /// `cx.open_window` has released GPUI's `AppCell` borrow (preventing synchronous
    /// `WM_MOVE`/`WM_SIZE` re-entrancy panics).
    fn schedule_desktop_notification_card(
        &mut self,
        payload: DesktopNotificationPayload,
        delay_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.shared_theme_mode
            .store(encode_theme_mode(self.settings.theme), Ordering::Relaxed);
        self.shared_locale
            .store(encode_locale(self.settings.locale), Ordering::Relaxed);
        self.shared_low_perf
            .store(self.settings.low_performance_mode, Ordering::Relaxed);

        let shared_theme_mode = self.shared_theme_mode.clone();
        let shared_locale = self.shared_locale.clone();
        let shared_low_perf = self.shared_low_perf.clone();
        let main_hwnd = self.hwnd;

        cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }

            // 1. Reserve a slot & evict oldest card if all 3 slots are full
            let Ok((slot, card_id, evicted)) = this.update(cx, |this, _| {
                let slot = this
                    .desktop_notif_slots
                    .iter()
                    .position(|entry| entry.is_none())
                    .unwrap_or_else(|| {
                        this.desktop_notif_slots
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, entry)| entry.map(|(id, _)| id).unwrap_or(u64::MAX))
                            .map(|(idx, _)| idx)
                            .unwrap_or(0)
                    });
                let evicted = this.desktop_notif_slots[slot].take().map(|(_, h)| h);
                this.desktop_notif_seq = this.desktop_notif_seq.wrapping_add(1);
                (slot, this.desktop_notif_seq, evicted)
            }) else {
                return;
            };

            if let Some(old_handle) = evicted {
                let _ = old_handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }

            let placement = platform_windows::desktop_notification_slot_placement(
                slot,
                NOTIF_CANVAS_W,
                NOTIF_CANVAS_H,
                NOTIF_SLOT_STRIDE,
            );
            let bounds = Bounds::new(
                point(px(placement.logical_x), px(placement.logical_y)),
                size(px(placement.logical_w), px(placement.logical_h)),
            );

            // 2. Open the hidden transparent GPUI window (ZERO Win32 SetWindowPos inside closure!)
            let captured_hwnd = Arc::new(AtomicIsize::new(0));
            let captured_hwnd_in = captured_hwnd.clone();
            let main_app = this.clone();

            let Ok(handle) = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    kind: WindowKind::PopUp,
                    window_background: WindowBackgroundAppearance::Transparent,
                    is_resizable: false,
                    is_minimizable: false,
                    is_movable: false,
                    focus: false,
                    show: false,
                    titlebar: Some(TitlebarOptions {
                        title: None,
                        appears_transparent: true,
                        traffic_light_position: None,
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let mut self_hwnd = None;
                    if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                        if let raw_window_handle::RawWindowHandle::Win32(h) = raw.as_raw() {
                            let raw_hwnd = h.hwnd.get();
                            self_hwnd = Some(raw_hwnd);
                            captured_hwnd_in.store(raw_hwnd, Ordering::Relaxed);
                        }
                    }
                    cx.new(|cx| {
                        DesktopNotificationCard::new(
                            slot,
                            card_id,
                            payload,
                            shared_theme_mode,
                            shared_locale,
                            shared_low_perf,
                            main_app,
                            main_hwnd,
                            self_hwnd,
                            window,
                            cx,
                        )
                    })
                },
            ) else {
                return;
            };

            // Register handle in slot
            let _ = this.update(cx, |this, _| {
                this.desktop_notif_slots[slot] = Some((card_id, handle.into()));
            });

            // 3. Now AppCell is completely unborrowed: safely apply WS_EX_NOACTIVATE,
            // fullscreen-safe Z-order, DWM attributes, and reveal via SetWindowPos!
            let raw_hwnd = captured_hwnd.load(Ordering::Relaxed);
            if raw_hwnd != 0 {
                let initially_topmost =
                    platform_windows::configure_and_show_desktop_notification_hwnd(
                        raw_hwnd,
                        placement,
                    );
                let _ = handle.update(cx, |card, window, cx| {
                    card.mark_revealed(initially_topmost, window, cx);
                });
            }
        })
        .detach();
    }

    fn preview_desktop_notification_card(&mut self, cx: &mut Context<Self>) {
        let zh = self.settings.locale == Locale::ZhCn;
        let provider = self
            .accounts
            .first()
            .map(|a| a.provider)
            .unwrap_or(ProviderKind::Outlook);
        let account_email = self
            .accounts
            .first()
            .map(|a| a.email.clone())
            .unwrap_or_else(|| "imail@example.com".to_string());

        let payload = DesktopNotificationPayload {
            msg_id: self.messages.first().map(|m| m.id.clone()),
            provider,
            account_email,
            from_name: if zh {
                "iMail 桌面通知".to_string()
            } else {
                "iMail Desktop Card".to_string()
            },
            from_addr: "notice@imail.app".to_string(),
            subject: if zh {
                "实时新邮件桌面通知预览".to_string()
            } else {
                "Live Desktop Notification Card Preview".to_string()
            },
            snippet: if zh {
                "忽略系统免打扰与权限限制，自动避让全屏应用，停留 5 秒并支持悬停暂停与点击直达阅读。".to_string()
            } else {
                "Bypasses system DND, yields to fullscreen apps, holds for 5s with hover-pause and click-to-open.".to_string()
            },
            avatar_path: None,
        };

        if self.settings.desktop_notification_sound_enabled
            && self.settings.notification_sound_volume > 0
        {
            platform_windows::play_notification_sound(
                &self.settings.notification_sound_id,
                self.settings.notification_sound_volume,
            );
        }
        self.schedule_desktop_notification_card(payload, 0, cx);
    }

    fn close_tray_menu_if_open(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.tray_menu_window.take() {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
    }

    fn open_tray_context_menu(&mut self, cx: &mut Context<Self>) {
        self.close_tray_menu_if_open(cx);

        let menu_w = 136.0_f32;
        let menu_h = 114.0_f32;
        let (x, y) = platform_windows::popup_origin_near_cursor(menu_w, menu_h, self.scale_factor);
        let bounds = Bounds::new(point(px(x), px(y)), size(px(menu_w), px(menu_h)));

        let theme_mode = self.settings.theme;
        let locale = self.settings.locale;
        let main_app = cx.entity().downgrade();
        let main_hwnd = self.hwnd;
        let quit_flag = self.quit_flag.clone();
        let sync_manager = self.sync_manager.clone();

        if let Ok(handle) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: WindowKind::PopUp,
                is_resizable: false,
                is_minimizable: false,
                is_movable: false,
                focus: true,
                show: true,
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            move |window, cx| {
                // Ensure popup gets OS focus immediately so clicking outside triggers deactivation & dismiss
                if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                    if let raw_window_handle::RawWindowHandle::Win32(h) = raw.as_raw() {
                        platform_windows::show_window_by_hwnd(h.hwnd.get());
                    }
                }
                cx.new(|cx| {
                    TrayMenuPopup::new(
                        theme_mode,
                        locale,
                        main_app,
                        main_hwnd,
                        quit_flag,
                        sync_manager,
                        window,
                        cx,
                    )
                })
            },
        ) {
            self.tray_menu_window = Some(handle.into());
        }
    }

    fn trigger_sync_all(&mut self, cx: &mut Context<Self>) {
        if self.manual_sync.is_some() {
            return;
        }
        let enabled_accounts: Vec<Account> =
            self.accounts.iter().filter(|a| a.enabled).cloned().collect();
        if enabled_accounts.is_empty() {
            self.show_toast(false, "请先连接一个邮箱账号后再同步", cx);
            return;
        }

        self.sync_anim_epoch += 1;
        let request_id = self.sync_anim_epoch;
        self.sync_in_flight = true;
        self.manual_sync = Some(ManualSync {
            request_id,
            pending: enabled_accounts.iter().map(|account| account.id.clone()).collect(),
            failures: 0,
        });
        for account in enabled_accounts {
            self.sync_manager.ensure_account_actor(
                &self.rt,
                account,
                self.db.clone(),
                self.creds.clone(),
            );
        }
        self.sync_manager.request_manual_sync(request_id);
        self.show_toast(
            true,
            if self.settings.locale == Locale::ZhCn {
                "正在立即拉取最新邮件…"
            } else {
                "Checking for new mail..."
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(90)).await;
            let _ = this.update(cx, |this, cx| {
                if this.manual_sync.as_ref().is_some_and(|sync| sync.request_id == request_id) {
                    this.manual_sync = None;
                    this.sync_in_flight = false;
                    let message = if this.settings.locale == Locale::ZhCn {
                        "邮箱响应超时，后台会继续同步"
                    } else {
                        "The mail server did not respond in time. Sync will continue in the background."
                    };
                    this.show_toast(false, message, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn scroll(&mut self, pane: ScrollPane) -> &mut SmoothScroll {
        match pane {
            ScrollPane::MailList => &mut self.list_scroll,
            ScrollPane::Reader => &mut self.reader_scroll,
            ScrollPane::Settings => &mut self.settings_scroll,
        }
    }

    fn scroll_wheel(&mut self, pane: ScrollPane, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta: f32 = event.delta.pixel_delta(px(36.0)).y.into();
        if delta.abs() <= 0.01 {
            return;
        }
        cx.stop_propagation();

        let dismissed = match pane {
            ScrollPane::Reader => self.reader_context_menu.take().is_some(),
            ScrollPane::Settings => self.heatmap_hovered.take().is_some(),
            ScrollPane::MailList => false,
        };
        let precise = event.delta.precise();
        if self.scroll(pane).push_wheel(delta, precise) {
            if self.settings.low_performance_mode {
                self.show_scrollbar(pane, cx);
                if precise {
                    self.request_pointer_frame(cx);
                } else {
                    self.start_scroll_motion(pane, cx);
                }
            } else {
                let now = Instant::now();
                let scroll = self.scroll(pane);
                scroll.last_scroll_at = Some(now);
                scroll.scrollbar_opacity = 1.0;
                if precise {
                    self.arm_uncapped_scrollbar_hold(pane, cx);
                } else if !scroll.motion_running {
                    scroll.motion_running = true;
                    scroll.last_step_at = Some(now);
                }
                cx.notify();
                return;
            }
        }
        if dismissed {
            cx.notify();
        }
    }

    fn start_uncapped_scroll_to(&mut self, pane: ScrollPane, target_y: f32, cx: &mut Context<Self>) {
        let now = Instant::now();
        let scroll = self.scroll(pane);
        scroll.target_y = target_y;
        scroll.last_scroll_at = Some(now);
        scroll.scrollbar_opacity = 1.0;
        if !scroll.motion_running {
            scroll.motion_running = true;
            scroll.last_step_at = Some(now);
        }
        cx.notify();
    }

    fn arm_uncapped_scrollbar_hold(&mut self, pane: ScrollPane, cx: &mut Context<Self>) {
        let scroll = self.scroll(pane);
        scroll.hold_epoch = scroll.hold_epoch.wrapping_add(1);
        let epoch = scroll.hold_epoch;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(SCROLLBAR_HOLD + Duration::from_millis(4))
                .await;
            let _ = this.update(cx, |this, cx| {
                let scroll = this.scroll(pane);
                if scroll.hold_epoch == epoch
                    && !scroll.motion_running
                    && scroll.last_scroll_at.is_some()
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_low_performance_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.settings.low_performance_mode == enabled {
            return;
        }
        let mut next_settings = self.settings.clone();
        next_settings.low_performance_mode = enabled;
        if let Err(error) = self.db.save_settings(&next_settings) {
            let msg = if self.settings.locale == Locale::ZhCn {
                format!("无法保存低性能模式设置: {error}")
            } else {
                format!("Could not save Low Performance Mode setting: {error}")
            };
            self.show_toast(false, msg, cx);
            return;
        }
        self.settings = next_settings;
        self.shared_low_perf.store(enabled, Ordering::Relaxed);

        if enabled {
            // Hand off any in-flight uncapped scroll motion/scrollbar fade to capped timers
            for pane in [ScrollPane::MailList, ScrollPane::Reader, ScrollPane::Settings] {
                let (was_moving, has_bar) = {
                    let s = self.scroll(pane);
                    let moving = s.motion_running;
                    s.motion_running = false;
                    (moving, s.scrollbar_opacity > 0.01)
                };
                if has_bar {
                    self.show_scrollbar(pane, cx);
                }
                if was_moving {
                    self.start_scroll_motion(pane, cx);
                }
            }
        } else {
            self.list_scroll.top_btn_opacity =
                if -self.list_scroll.current_y > 140.0 { 1.0 } else { 0.0 };
        }
        cx.notify();
    }

    fn request_pointer_frame(&mut self, cx: &mut Context<Self>) {
        if self.pointer_frame_pending {
            return;
        }
        self.pointer_frame_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UI_FRAME_INTERVAL).await;
            let _ = this.update(cx, |this, cx| {
                this.pointer_frame_pending = false;
                cx.notify();
            });
        }).detach();
    }

    fn start_scroll_motion(&mut self, pane: ScrollPane, cx: &mut Context<Self>) {
        let scroll = self.scroll(pane);
        if scroll.motion_running {
            return;
        }
        scroll.motion_running = true;
        scroll.last_step_at = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UI_FRAME_INTERVAL).await;
                let active = this.update(cx, |this, cx| {
                    let scroll = this.scroll(pane);
                    let previous = scroll.current_y;
                    scroll.motion_running = scroll.step(Instant::now());
                    if previous != scroll.current_y {
                        cx.notify();
                    }
                    scroll.motion_running
                }).unwrap_or(false);
                if !active {
                    break;
                }
            }
        }).detach();
    }

    fn show_scrollbar(&mut self, pane: ScrollPane, cx: &mut Context<Self>) {
        let scroll = self.scroll(pane);
        scroll.last_scroll_at = Some(Instant::now());
        if scroll.scrollbar_opacity != 1.0 {
            scroll.scrollbar_opacity = 1.0;
            cx.notify();
        }
        if scroll.fade_running {
            return;
        }
        scroll.fade_running = true;
        cx.spawn(async move |this, cx| {
            let mut delay = SCROLLBAR_HOLD;
            loop {
                cx.background_executor().timer(delay).await;
                let next = this.update(cx, |this, cx| {
                    let (changed, next) = this.scroll(pane).update_scrollbar();
                    if changed {
                        cx.notify();
                    }
                    next
                }).ok().flatten();
                let Some(next) = next else { break };
                delay = next;
            }
        }).detach();
    }

    fn reload_all(&mut self) {
        self.daily_mail_counts = self.db.daily_mail_counts(260).unwrap_or_default();
        self.reload_messages();
    }

    fn reload_messages(&mut self) {
        let mut q = MailQuery {
            limit: PAGE_SIZE,
            offset: self.page * PAGE_SIZE,
            search_text: if self.active_search.trim().is_empty() {
                None
            } else {
                Some(self.active_search.clone())
            },
            ..Default::default()
        };

        match self.nav {
            NavSection::Inbox => {}
            NavSection::Unread => q.unread_only = true,
            NavSection::Starred => {
                q.starred_only = true;
                q.include_archived = true;
            }
            NavSection::Archive => q.archived_only = true,
            NavSection::AllMail => q.include_archived = true,
            NavSection::Account(idx) => {
                if let Some(acc) = self.accounts.get(idx) {
                    q.account_id = Some(acc.id.clone());
                }
            }
            NavSection::Settings => {}
        }

        match self.quick_filter {
            QuickFilter::All => {}
            QuickFilter::Unread => q.unread_only = true,
            QuickFilter::Starred => q.starred_only = true,
            QuickFilter::HasAttachments => q.has_attachments_only = true,
        }

        if let Ok((items, total)) = self.db.query_messages(&q) {
            self.messages = items;
            self.total_messages = total;
        }
        self.counts = self.db.counts_overview().unwrap_or((0, 0, 0, 0));
        self.accounts = self.db.list_accounts().unwrap_or_default();
    }

    /// Click an email row: opens it; clicking the ALREADY open email closes the reader!
    fn toggle_or_select_message(
        &mut self,
        msg_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        TextSelection::clear(window, cx);
        self.reader_doc_epoch = self.reader_doc_epoch.wrapping_add(1);
        self.reader_context_menu = None;
        if self.selected_message_id.as_deref() == Some(msg_id) {
            self.selected_message_id = None;
            self.clear_reader_detail();
            return;
        }
        self.selected_message_id = Some(msg_id.to_string());
        let _ = self.db.set_read(msg_id, true);
        self.reload_messages();
        self.load_reader_detail(msg_id);
        self.reader_scroll.reset_to_top();
        self.prefetch_reader_images(cx);
    }

    fn load_reader_detail(&mut self, id: &str) {
        let detail = self.db.get_message_detail(id).ok().flatten();
        let previous_html = self.selected_detail.as_ref().and_then(|detail| detail.body_html.as_ref());
        let next_html = detail.as_ref().and_then(|detail| detail.body_html.as_ref());
        if previous_html != next_html {
            self.reader_document.take();
        }
        self.selected_detail = detail;
    }

    fn clear_reader_detail(&mut self) {
        self.selected_detail = None;
        self.reader_document.take();
    }

    fn safe_reader_document(&self) -> Option<&SafeDocument> {
        let html = self.selected_detail.as_ref()?.body_html.as_deref()?;
        Some(self.reader_document.get_or_init(|| mime_reader::html_to_safe_document(html)))
    }

    fn prefetch_reader_images(&mut self, cx: &mut Context<Self>) {
        if self.reader_block_images {
            return;
        }
        let Some(doc) = self.safe_reader_document() else {
            return;
        };
        let urls: Vec<_> = mime_reader::walk_safe_blocks(&doc.blocks).filter_map(|block| match block {
            SafeBlock::RemoteImage { src, .. } => Some(src.clone()),
            _ => None,
        }).collect();
        let cache_dir = self.data_dir.join("img_cache");
        let capacity = 16usize.saturating_sub(self.remote_image_cache.values()
            .filter(|state| matches!(state, RemoteImageState::Loading)).count());
        let mut to_fetch = Vec::new();
        for src in urls {
            if self.remote_image_cache.contains_key(&src) {
                continue;
            }
            if let Some(cached) = sync_engine::image_fetch::cached_path_if_exists(&src, &cache_dir) {
                self.remote_image_cache.insert(src, RemoteImageState::from_cached_path(cached));
            } else if to_fetch.len() < capacity {
                self.remote_image_cache.insert(src.clone(), RemoteImageState::Loading);
                to_fetch.push(src);
            }
        }
        for url in to_fetch {
            let rt = self.rt.clone();
            let dir = cache_dir.clone();
            let url_key = url.clone();
            cx.spawn(async move |this, cx| {
                let res = rt
                    .spawn(async move { sync_engine::image_fetch::fetch_or_cached(&url, &dir).await })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match res {
                        Ok(Ok(path)) => {
                            this.remote_image_cache
                                .insert(url_key, RemoteImageState::from_cached_path(path));
                        }
                        _ => {
                            this.remote_image_cache
                                .insert(url_key, RemoteImageState::Failed);
                        }
                    }
                    this.prefetch_reader_images(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn copy_text_to_clipboard(
        &mut self,
        text: String,
        toast_msg: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast(true, toast_msg, cx);
    }

    fn copy_account_email(&mut self, email: String, cx: &mut Context<Self>) {
        self.copy_text_to_clipboard(email, strings(self.settings.locale).account_email_copied, cx);
    }

    fn current_reader_full_text(&self) -> Option<String> {
        let detail = self.selected_detail.as_ref()?;
        if !self.reader_plain_mode {
            if let Some(ref html) = detail.body_html {
                let doc = mime_reader::html_to_safe_document(html);
                let plain = mime_reader::safe_document_to_plain(&doc);
                if !plain.trim().is_empty() {
                    return Some(plain.trim().to_string());
                }
            }
        }
        let body = detail.body_text.trim();
        if body.is_empty() {
            Some(detail.summary.subject.clone())
        } else {
            Some(body.to_string())
        }
    }

    /// Shows a compact, non-intrusive toast with smooth fade-in -> 2.2s hold -> fade-out auto-dismiss.
    fn show_toast(&mut self, ok: bool, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_epoch += 1;
        let epoch = self.toast_epoch;
        let now = Instant::now();
        self.toast = Some(ToastState {
            ok,
            msg: msg.into(),
            epoch,
            opacity: 0.0,
            started_at: now,
        });

        if !self.settings.low_performance_mode {
            // Uncapped mode: `render` drives silky smooth enter/exit via `window.on_next_frame`;
            // a single wakeup timer fires right when the 2.2s hold ends (0% CPU during hold).
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(2385))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.toast.as_ref().is_some_and(|t| t.epoch == epoch) {
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }

        cx.spawn(async move |this, cx| {
            // Low-performance mode fade-in (~30 FPS)
            for step in 1..=6 {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                let alive = this
                    .update(cx, |this, cx| {
                        if let Some(ref mut t) = this.toast {
                            if t.epoch == epoch {
                                t.opacity = step as f32 / 6.0;
                                cx.notify();
                                return true;
                            }
                        }
                        false
                    })
                    .unwrap_or(false);
                if !alive {
                    return;
                }
            }

            // Hold quietly for 2.2 seconds (0% CPU)
            cx.background_executor().timer(Duration::from_millis(2200)).await;

            // Low-performance mode fade-out (~30 FPS)
            for step in (0..8).rev() {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                let alive = this
                    .update(cx, |this, cx| {
                        if let Some(ref mut t) = this.toast {
                            if t.epoch == epoch {
                                t.opacity = step as f32 / 8.0;
                                if step == 0 {
                                    this.toast = None;
                                }
                                cx.notify();
                                return true;
                            }
                        }
                        false
                    })
                    .unwrap_or(false);
                if !alive {
                    return;
                }
            }
        })
        .detach();
    }

    fn secret_placeholder_for(kind: ProviderKind, auth_kind: AuthKind, zh: bool) -> &'static str {
        match (kind, auth_kind, zh) {
            (_, AuthKind::OAuth2XOAuth2, true) => "点击下方「浏览器 OAuth 授权」自动获取，或粘贴 Access Token",
            (_, AuthKind::OAuth2XOAuth2, false) => "Click OAuth button below or paste Access Token",
            (ProviderKind::Gmail, AuthKind::AppPassword, true) => "16 位 Google 应用专用密码（粘贴时自动去空格）",
            (ProviderKind::Gmail, AuthKind::AppPassword, false) => "16-char Google App Password (spaces auto-stripped)",
            (ProviderKind::ICloud, AuthKind::AppPassword, true) => "xxxx-xxxx-xxxx-xxxx 格式 Apple App 专用密码",
            (ProviderKind::ICloud, AuthKind::AppPassword, false) => "xxxx-xxxx-xxxx-xxxx Apple App-Specific Password",
            (ProviderKind::NetEase163, AuthKind::ImapAuthCode, true) => "粘贴网易邮箱生成的授权码",
            (ProviderKind::NetEase163, AuthKind::ImapAuthCode, false) => "Paste your NetEase authorization code",
            (_, AuthKind::ImapAuthCode, true) => "16 位客户端授权码（非邮箱登录密码）",
            (_, AuthKind::ImapAuthCode, false) => "16-char IMAP authorization code",
            (_, AuthKind::AppPassword, true) => "邮箱密码或客户端专用密码",
            (_, AuthKind::AppPassword, false) => "Mail password or app password",
        }
    }

    fn set_dialog_auth_kind(&mut self, auth_kind: AuthKind, window: &mut Window, cx: &mut Context<Self>) {
        self.new_auth_kind = auth_kind;
        self.oauth_pending_refresh = None;
        self.oauth_pending_expires = None;
        let zh = self.settings.locale == Locale::ZhCn;
        let ph = Self::secret_placeholder_for(self.new_provider, auth_kind, zh);
        self.secret_input.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
        self.dialog_status = None;
        cx.notify();
    }

    fn apply_provider_template(&mut self, kind: ProviderKind, window: &mut Window, cx: &mut Context<Self>) {
        let was_netease = self.new_provider == ProviderKind::NetEase163;
        let is_netease = kind == ProviderKind::NetEase163;
        if is_netease && (was_netease || self.oauth_authorizing || self.testing_connection) {
            return;
        }
        if was_netease || is_netease {
            self.netease_verification = None;
            self.secret_input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.set_masked(is_netease, window, cx);
            });
        }
        self.new_provider = kind;
        let tpl = providers::template_for(kind);
        self.new_auth_kind = tpl.auth_kind;
        self.oauth_pending_refresh = None;
        self.oauth_pending_expires = None;
        let zh = self.settings.locale == Locale::ZhCn;
        self.email_input.update(cx, |s, cx| {
            s.set_placeholder(
                if zh {
                    tpl.email_placeholder_zh
                } else {
                    tpl.email_placeholder_en
                },
                window,
                cx,
            );
        });
        let ph = Self::secret_placeholder_for(kind, tpl.auth_kind, zh);
        self.secret_input.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
        self.host_input.update(cx, |s, cx| s.set_value(tpl.imap_host, window, cx));
        self.port_input.update(cx, |s, cx| s.set_value(tpl.imap_port.to_string(), window, cx));
        self.dialog_status = None;
        cx.notify();
    }

    fn close_add_account_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_add_dialog = false;
        if self.new_provider == ProviderKind::NetEase163 {
            self.netease_verification = None;
            self.secret_input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn verify_netease_account(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.netease_verification.is_some() {
            return;
        }
        let zh = self.settings.locale == Locale::ZhCn;
        let provider = ProviderKind::NetEase163;
        let raw_email = self.email_input.read(cx).value();
        let suffix = providers::template_for(provider).default_email_suffix;
        let email = providers::resolve_full_email(&raw_email, suffix);
        let Some(server) = providers::netease_imap_server(&email) else {
            self.dialog_status = Some((false, if zh {
                "请输入 163 前缀，或完整的 @163.com、@126.com、@yeah.net 地址。"
            } else {
                "Enter a 163 username or a full @163.com, @126.com, or @yeah.net address."
            }.into()));
            cx.notify();
            return;
        };
        let auth_kind = AuthKind::ImapAuthCode;
        let code = providers::normalize_imap_secret(provider, auth_kind, &self.secret_input.read(cx).value());
        if code.is_empty() {
            self.dialog_status = Some((false, if zh {
                "请填写网易邮箱生成的客户端授权码。"
            } else {
                "Enter the authorization code generated by NetEase Mail."
            }.into()));
            cx.notify();
            return;
        }

        let rt = self.rt.clone();
        self.dialog_status = None;
        self.netease_verification = Some(cx.spawn_in(window, async move |this, cx| {
            let result = rt
                .spawn({
                    let server = server.clone();
                    let email = email.clone();
                    let code = code.clone();
                    async move { sync_engine::verify_imap_inbox(&server, &email, auth_kind, &code).await }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.netease_verification = None;
                this.dialog_status = match result {
                    Ok(Ok(_)) if save => match this.save_netease_account(email, code, server, window, cx) {
                        Ok(()) => None,
                        Err(e) => Some((false, if zh {
                            format!("保存账号失败：{e:#}")
                        } else {
                            format!("Could not save the account: {e:#}")
                        })),
                    },
                    Ok(Ok((count, _))) => Some((true, if zh {
                        format!("收件箱验证成功，共 {count} 封邮件。")
                    } else {
                        format!("Inbox verified. {count} messages.")
                    })),
                    Ok(Err(e)) if e.is::<sync_engine::AuthenticationRejected>() => Some((false, if zh {
                        "网易拒绝了登录。请确认已开启 IMAP，并使用当前有效的客户端授权码。".into()
                    } else {
                        "NetEase rejected the login. Check that IMAP is enabled and the authorization code is current.".into()
                    })),
                    Ok(Err(e)) => Some((false, if zh {
                        format!("无法验证网易收件箱：{e:#}")
                    } else {
                        format!("Could not verify the NetEase inbox: {e:#}")
                    })),
                    Err(e) => Some((false, if zh {
                        format!("验证任务异常：{e}")
                    } else {
                        format!("Connection check failed: {e}")
                    })),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn save_netease_account(
        &mut self,
        email: String,
        code: String,
        server: ServerConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let provider = ProviderKind::NetEase163;
        let zh = self.settings.locale == Locale::ZhCn;
        let existing = self.db.list_accounts()?.into_iter().find(|account| {
            account.provider == provider && account.email.eq_ignore_ascii_case(&email)
        });
        let stored = StoredSecret {
            username: email.clone(),
            secret: code,
            refresh_token: None,
            expires_at_ts: None,
            oauth_client_id: None,
            oauth_client_secret: None,
        };
        let new_ref = format!("cred-{}", uuid::Uuid::new_v4());
        let old_ref = existing.as_ref().map(|account| account.credential_ref.clone());
        let mut account = existing.unwrap_or_else(|| Account {
            id: format!("acc-{}", uuid::Uuid::new_v4()),
            provider,
            display_name: provider.display_name(zh).into(),
            email: email.clone(),
            auth_kind: AuthKind::ImapAuthCode,
            server: ServerConfig::default(),
            sync_state: SyncState::Idle,
            enabled: true,
            notifications_enabled: true,
            credential_ref: String::new(),
            unread_count: 0,
            last_sync_at: None,
        });
        account.credential_ref = new_ref.clone();
        account.auth_kind = AuthKind::ImapAuthCode;
        account.server.imap_host = server.imap_host;
        account.server.imap_port = server.imap_port;
        account.server.use_tls = server.use_tls;
        account.sync_state = if account.enabled { SyncState::Idle } else { SyncState::Disabled };
        self.creds.save(&new_ref, &stored)?;
        if let Err(error) = self.db.upsert_account(&account) {
            let _ = self.creds.delete(&new_ref);
            return Err(error);
        }
        if account.enabled {
            self.sync_in_flight = true;
            self.sync_anim_epoch += 1;
        }
        self.sync_manager.spawn_account_actor(&self.rt, account, self.db.clone(), self.creds.clone());
        if let Some(old_ref) = old_ref {
            let _ = self.creds.delete(&old_ref);
        }
        self.close_add_account_dialog(window, cx);
        self.reload_all();
        self.show_toast(true, if zh {
            format!("已保存 {email} 的授权码")
        } else {
            format!("Saved the authorization code for {email}")
        }, cx);
        Ok(())
    }

    fn export_redacted_diagnostics(&mut self, cx: &mut Context<Self>) {
        let diag_path = self.data_dir.join("diagnostics-redacted.txt");
        let raw = format!(
            "iMail Diagnostic Report\n\
             Timestamp: {}\n\
             Persistent Data Dir: {}\n\
             SQLite DB Size: {}\n\
             Accounts Count: {}\n\
             Overview (Inbox/Unread/Starred/All): {:?}\n\
             Theme: {:?} | Locale: {:?} | AutoStart: {} | TrayOnClose: {} | LowPerfMode: {}\n\
             Accounts:\n{}\n",
            chrono::Utc::now().to_rfc3339(),
            self.data_dir.display(),
            format_bytes(self.db.db_size_bytes()),
            self.accounts.len(),
            self.counts,
            self.settings.theme,
            self.settings.locale,
            self.settings.auto_start_enabled,
            self.settings.minimize_to_tray_on_close,
            self.settings.low_performance_mode,
            self.accounts
                .iter()
                .map(|a| format!(
                    "  - {} [{}] host={}:{} state={:?} enabled={}",
                    a.email,
                    a.provider.as_str(),
                    a.server.imap_host,
                    a.server.imap_port,
                    a.sync_state,
                    a.enabled
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let redacted = security::redact_sensitive(&raw, true);
        match std::fs::write(&diag_path, redacted) {
            Ok(_) => self.show_toast(true, format!("已导出脱敏诊断报告: {}", diag_path.display()), cx),
            Err(e) => self.show_toast(false, format!("导出失败: {e}"), cx),
        }
    }

    /// Custom frameless immersive titlebar.
    fn render_titlebar(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let zh = self.settings.locale == Locale::ZhCn;
        let maximized = window.is_maximized();
        let has_search_text = !self.search_input.read(cx).value().is_empty();

        let sidebar_icon_name = if self.sidebar_collapsed {
            IconName::PanelLeftOpen
        } else {
            IconName::PanelLeftClose
        };

        let theme_icon_name = match self.settings.theme {
            ThemeMode::Auto => IconName::SunMoon,
            ThemeMode::Light => IconName::Sun,
            ThemeMode::Dark => IconName::Moon,
        };

        let low_perf = self.settings.low_performance_mode;
        let sync_svg = lucide_icon(
            IconName::RefreshCw,
            14.0,
            if self.sync_in_flight { p.accent_green } else { p.text_secondary },
        );
        let sync_icon_el: AnyElement = if self.sync_in_flight {
            let anim = Animation::new(Duration::from_millis(850)).repeat();
            let anim = if low_perf { anim.with_max_fps(24.0) } else { anim };
            sync_svg
                .with_animation(
                    ElementId::Name(format!("sync-loop-{}", self.sync_anim_epoch).into()),
                    anim,
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                )
                .into_any_element()
        } else if self.sync_anim_epoch > 0 {
            let anim = Animation::new(Duration::from_millis(650)).with_easing(ease_in_out);
            let anim = if low_perf { anim.with_max_fps(60.0) } else { anim };
            sync_svg
                .with_animation(
                    ElementId::Name(format!("sync-once-{}", self.sync_anim_epoch).into()),
                    anim,
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                )
                .into_any_element()
        } else {
            sync_svg.into_any_element()
        };

        let theme_svg = lucide_icon(theme_icon_name, 14.0, p.text_secondary);
        let theme_icon_el: AnyElement = if self.theme_anim_epoch > 0 {
            let anim = Animation::new(Duration::from_millis(360)).with_easing(ease_out_quint());
            let anim = if low_perf { anim.with_max_fps(60.0) } else { anim };
            theme_svg
                .with_animation(
                    ElementId::Name(format!("theme-rot-{}", self.theme_anim_epoch).into()),
                    anim,
                    |svg, delta| {
                        svg.with_transformation(Transformation::rotate(percentage((1.0 - delta) * 0.5)))
                    },
                )
                .into_any_element()
        } else {
            theme_svg.into_any_element()
        };

        let sidebar_svg = lucide_icon(sidebar_icon_name, 15.0, p.text_secondary);
        let sidebar_icon_el: AnyElement = if self.sidebar_anim_epoch > 0 {
            let anim = Animation::new(Duration::from_millis(220)).with_easing(ease_in_out);
            let anim = if low_perf { anim.with_max_fps(60.0) } else { anim };
            sidebar_svg
                .with_animation(
                    ElementId::Name(format!("sb-anim-{}", self.sidebar_anim_epoch).into()),
                    anim,
                    |svg, delta| svg.with_transformation(Transformation::alpha(0.35 + 0.65 * delta)),
                )
                .into_any_element()
        } else {
            sidebar_svg.into_any_element()
        };

        div()
            .id("custom-titlebar")
            .h(px(40.0))
            .w_full()
            .flex_shrink_0()
            .bg(p.bg_rail)
            .flex()
            .items_center()
            .pl(px(10.0))
            // 1. Sidebar toggle button (OUTSIDE Drag area, persists state to SQLite!)
            .child(
                div()
                    .id("tb-sidebar-toggle")
                    .size(px(28.0))
                    .rounded(px(7.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|st| st.bg(p.bg_hover))
                    .active(|st| st.bg(p.bg_selected))
                    .child(sidebar_icon_el)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_collapsed = !this.sidebar_collapsed;
                        this.sidebar_anim_epoch += 1;
                        let epoch = this.sidebar_anim_epoch;
                        this.sidebar_anim_started = Some(Instant::now());
                        this.settings.sidebar_collapsed = this.sidebar_collapsed;
                        let _ = this.db.save_settings(&this.settings);
                        cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(SIDEBAR_TRANSITION + Duration::from_millis(50))
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                if this.sidebar_anim_epoch == epoch {
                                    this.sidebar_anim_started = None;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                        cx.notify();
                    })),
            )
            // 2. Draggable bespoke iMail logo + wordmark (aligned with compact 184px sidebar)
            .child(
                div()
                    .id("drag-left")
                    .w(px(136.0))
                    .h_full()
                    .pl(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        img("imail/logo.png")
                            .size(px(20.0))
                            .rounded(px(5.0))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_primary)
                            .child("iMail"),
                    ),
            )
            // 3. Left flexible drag spacer
            .child(
                div()
                    .id("drag-center-l")
                    .flex_1()
                    .h_full()
                    .min_w(px(16.0))
                    .window_control_area(WindowControlArea::Drag),
            )
            // 4. Center flat borderless search bar — live `×` clear button whenever ANY text is present!
            .child(
                div()
                    .w(px(360.0))
                    .max_w(px(420.0))
                    .h(px(28.0))
                    .pl(px(10.0))
                    .pr(px(6.0))
                    .rounded(px(7.0))
                    .bg(p.bg_field)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(lucide_icon(IconName::Search, 13.5, p.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search_input).appearance(false)),
                    )
                    .when(has_search_text, |el| {
                        el.child(
                            div()
                                .id("tb-clear-search")
                                .size(px(20.0))
                                .rounded(px(5.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|st| st.bg(p.bg_hover))
                                .active(|st| st.bg(p.bg_selected))
                                .child(lucide_icon(IconName::X, 12.0, p.text_secondary))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.active_search.clear();
                                    this.search_input.update(cx, |st, cx| st.set_value("", window, cx));
                                    this.page = 0;
                                    this.reload_messages();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            // 5. Right flexible drag spacer
            .child(
                div()
                    .id("drag-center-r")
                    .flex_1()
                    .h_full()
                    .min_w(px(16.0))
                    .window_control_area(WindowControlArea::Drag),
            )
            // 6. Right interactive utilities + Custom Windows controls
            .child(
                div()
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .pr(px(8.0))
                            .child(
                                div()
                                    .id("tb-sync")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .child(sync_icon_el)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_sync_all(cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("tb-locale")
                                    .h(px(28.0))
                                    .px(px(7.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text_secondary)
                                    .child(if zh { "中" } else { "EN" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.locale_anim_epoch += 1;
                                        this.settings.locale = if this.settings.locale == Locale::ZhCn {
                                            Locale::EnUs
                                        } else {
                                            Locale::ZhCn
                                        };
                                        this.shared_locale.store(
                                            encode_locale(this.settings.locale),
                                            Ordering::Relaxed,
                                        );
                                        let _ = this.db.save_settings(&this.settings);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("tb-theme")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .child(theme_icon_el)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.theme_anim_epoch += 1;
                                        this.settings.theme = match this.settings.theme {
                                            ThemeMode::Auto => ThemeMode::Light,
                                            ThemeMode::Light => ThemeMode::Dark,
                                            ThemeMode::Dark => ThemeMode::Auto,
                                        };
                                        this.shared_theme_mode.store(
                                            encode_theme_mode(this.settings.theme),
                                            Ordering::Relaxed,
                                        );
                                        sync_component_theme(this.settings.theme, window, cx);
                                        let _ = this.db.save_settings(&this.settings);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("win-min")
                            .w(px(42.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|st| st.bg(p.bg_hover))
                            .active(|st| st.bg(p.bg_selected))
                            .window_control_area(WindowControlArea::Min)
                            .child(lucide_icon(IconName::WindowMinimize, 13.0, p.text_secondary)),
                    )
                    .child(
                        div()
                            .id("win-max")
                            .w(px(42.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|st| st.bg(p.bg_hover))
                            .active(|st| st.bg(p.bg_selected))
                            .window_control_area(WindowControlArea::Max)
                            .child(lucide_icon(
                                if maximized {
                                    IconName::WindowRestore
                                } else {
                                    IconName::WindowMaximize
                                },
                                13.0,
                                p.text_secondary,
                            )),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .w(px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|st| st.bg(rgb(0xDC2626)))
                            .active(|st| st.bg(rgb(0xB91C1C)))
                            .window_control_area(WindowControlArea::Close)
                            .child(lucide_icon(IconName::WindowClose, 13.0, p.text_secondary)),
                    ),
            )
    }

    fn toggle_sidebar_account_pin(&mut self, account_id: &str, cx: &mut Context<Self>) {
        let mut settings = self.settings.clone();
        let pins = &mut settings.pinned_sidebar_accounts;
        let pinning = !pins.iter().any(|id| id == account_id);
        if pinning {
            pins.insert(0, account_id.to_owned());
        } else {
            pins.retain(|id| id != account_id);
        }

        if let Err(error) = self.db.save_settings(&settings) {
            let label = strings(self.settings.locale).pin_sidebar_account_failed;
            self.show_toast(false, format!("{label}: {error}"), cx);
            return;
        }
        self.settings = settings;
        if pinning {
            self.sidebar_accounts_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        cx.notify();
    }

    fn render_sidebar_accounts(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = strings(self.settings.locale);
        let pins: HashMap<_, _> = self.settings.pinned_sidebar_accounts.iter().enumerate()
            .map(|(rank, id)| (id.as_str(), rank))
            .collect();
        // Keep each row's original account index so reordering never changes the active filter.
        let mut accounts: Vec<_> = self.accounts.iter().enumerate().collect();
        accounts.sort_unstable_by_key(|(index, account)| {
            (pins.get(account.id.as_str()).copied().unwrap_or(usize::MAX), *index)
        });
        let fade_scroll = self.sidebar_accounts_scroll.clone();
        let fade = linear_gradient(
            180.0,
            linear_color_stop(p.bg_rail.alpha(0.0), 0.0),
            linear_color_stop(p.bg_rail, 1.0),
        );

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .id("sidebar-account-scroll")
                    .size_full()
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .track_scroll(&self.sidebar_accounts_scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(accounts.into_iter().map(|(index, account)| {
                                let active = self.nav == NavSection::Account(index);
                                let pinned = pins.contains_key(account.id.as_str());
                                let app = cx.weak_entity();
                                let email = account.email.clone();
                                let tooltip_email = SharedString::from(email.clone());
                                let account_id = account.id.clone();
                                let filter_id = account_id.clone();
                                let pin_label = if pinned { s.unpin_sidebar_account } else { s.pin_sidebar_account };

                                div()
                                    .id(SharedString::from(format!("acc-nav-{}", account.id)))
                                    .h(px(32.0))
                                    .flex_shrink_0()
                                    .px(px(9.0))
                                    .rounded(px(7.0))
                                    .bg(if active { p.bg_selected } else { rgba(0x00000000) })
                                    .hover(|st| st.bg(if active { p.bg_selected } else { p.bg_hover }))
                                    .active(|st| st.bg(p.bg_selected))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .cursor_pointer()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .min_w_0()
                                            .child(sync_status_dot(&account.sync_state, p))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(if active { p.text_primary } else { p.text_secondary })
                                                    .truncate()
                                                    .child(account.email.clone()),
                                            ),
                                    )
                                    .when(pinned || account.unread_count > 0, |row| {
                                        row.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .flex_shrink_0()
                                                .gap(px(5.0))
                                                .when(pinned, |el| {
                                                    el.child(lucide_icon(IconName::Pin, 11.0, p.text_secondary))
                                                })
                                                .when(account.unread_count > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .text_size(px(10.5))
                                                            .text_color(p.text_muted)
                                                            .child(account.unread_count.to_string()),
                                                    )
                                                }),
                                        )
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(index) = this.accounts.iter().position(|account| account.id == filter_id) {
                                            this.nav = NavSection::Account(index);
                                            this.page = 0;
                                            this.reload_messages();
                                            this.list_scroll.reset_to_top();
                                            cx.notify();
                                        }
                                    }))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tooltip_email.clone())
                                            .max_w(px(460.0))
                                            .build(window, cx)
                                    })
                                    .tooltip_show_delay(Duration::from_millis(250))
                                    .context_menu(move |menu, _, _| {
                                        let copy_app = app.clone();
                                        let pin_app = app.clone();
                                        let email = email.clone();
                                        let account_id = account_id.clone();
                                        menu
                                            .item(PopupMenuItem::new(s.copy_account_email).on_click(move |_, _, cx| {
                                                let _ = copy_app.update(cx, |this, cx| {
                                                    this.copy_account_email(email.clone(), cx);
                                                });
                                            }))
                                            .item(PopupMenuItem::new(pin_label).on_click(move |_, _, cx| {
                                                let _ = pin_app.update(cx, |this, cx| {
                                                    this.toggle_sidebar_account_pin(&account_id, cx);
                                                });
                                            }))
                                    })
                            })),
                    ),
            )
            .child(
                // Draw over the clipped rows without intercepting clicks or wheel input.
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        if fade_scroll.max_offset().y + fade_scroll.offset().y > px(0.5) {
                            window.paint_quad(fill(bounds, fade));
                        }
                    },
                )
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(22.0)),
            )
    }

    fn render_sidebar(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = strings(self.settings.locale);
        let (inbox_cnt, unread_cnt, starred_cnt, all_cnt) = self.counts;

        let nav_items: Vec<(NavSection, IconName, &str, usize)> = vec![
            (NavSection::Inbox, IconName::Inbox, s.inbox, inbox_cnt),
            (NavSection::Unread, IconName::Mail, s.unread, unread_cnt),
            (NavSection::Starred, IconName::Star, s.starred, starred_cnt),
            (NavSection::Archive, IconName::Archive, s.archive, all_cnt - inbox_cnt),
            (NavSection::AllMail, IconName::Folder, s.all_mail, all_cnt),
        ];

        div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(p.bg_rail)
            .px(px(8.0))
            .pt(px(6.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(nav_items.into_iter().enumerate().map(|(i, (target, icon, label, count))| {
                        let active = self.nav == target;
                        div()
                            .id(SharedString::from(format!("nav-{i}")))
                            .h(px(33.0))
                            .flex_shrink_0()
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(if active { p.bg_selected } else { rgba(0x00000000) })
                            .hover(|st| st.bg(if active { p.bg_selected } else { p.bg_hover }))
                            .active(|st| st.bg(p.bg_selected))
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(lucide_icon(
                                        icon,
                                        15.0,
                                        if active { p.text_primary } else { p.text_secondary },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(if active { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                                            .text_color(if active { p.text_primary } else { p.text_secondary })
                                            .child(label),
                                    ),
                            )
                            .when(count > 0, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(p.text_muted)
                                        .child(count.to_string()),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.nav = target;
                                this.page = 0;
                                this.reload_messages();
                                this.list_scroll.reset_to_top();
                                cx.notify();
                            }))
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .mt(px(18.0))
                            .mb(px(4.0))
                            .px(px(9.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text_secondary)
                                    .child(s.accounts),
                            )
                            .child(
                                div()
                                    .id("sidebar-plus-acc")
                                    .size(px(22.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .child(lucide_icon(IconName::Plus, 13.5, p.text_secondary))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_add_dialog = true;
                                        this.dialog_status = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.accounts.is_empty(), |el| {
                        el.child(
                            div()
                                .id("sidebar-empty-add")
                                .flex_shrink_0()
                                .px(px(9.0))
                                .py(px(7.0))
                                .rounded(px(7.0))
                                .bg(p.bg_subtle)
                                .hover(|st| st.bg(p.bg_hover))
                                .active(|st| st.bg(p.bg_selected))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(lucide_icon(IconName::Plus, 13.5, p.text_secondary))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(p.text_secondary)
                                        .child(s.add_account),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_add_dialog = true;
                                    this.dialog_status = None;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!self.accounts.is_empty(), |el| {
                        el.child(self.render_sidebar_accounts(p, cx))
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child({
                        use chrono::{Duration as ChronoDuration, Local};
                        let zh = self.settings.locale == Locale::ZhCn;
                        let today = Local::now().date_naive();
                let today_count = self.mail_count_on(today);
                let mut max_7d = today_count.max(1);
                let mut week_count = 0usize;
                for d in 0..7 {
                    let c = self.mail_count_on(today - ChronoDuration::days(d));
                    week_count += c;
                    max_7d = max_7d.max(c);
                }
                let today_pct = if today_count == 0 {
                    0.0
                } else {
                    ((today_count as f32 / max_7d as f32) * 100.0).clamp(10.0, 100.0)
                };
                let unread_pct = if unread_cnt == 0 || inbox_cnt == 0 {
                    0.0
                } else {
                    ((unread_cnt as f32 / inbox_cnt as f32) * 100.0).clamp(8.0, 100.0)
                };
                let enabled_total = self.accounts.iter().filter(|a| a.enabled).count();
                let online_count = self
                    .accounts
                    .iter()
                    .filter(|a| {
                        a.enabled
                            && matches!(
                                a.sync_state,
                                SyncState::ConnectedIdle | SyncState::Idle | SyncState::Syncing
                            )
                    })
                    .count();
                let has_error = self
                    .accounts
                    .iter()
                    .any(|a| a.enabled && matches!(a.sync_state, SyncState::Error(_) | SyncState::AuthExpired));
                let (status_label, status_bg, status_fg, dot_color) = if self.accounts.is_empty() {
                    (
                        if zh { "未连接" } else { "Empty" },
                        p.bg_field,
                        p.text_muted,
                        p.text_muted,
                    )
                } else if self.sync_in_flight {
                    (
                        if zh { "同步中" } else { "Sync" },
                        p.bg_field,
                        p.accent_blue,
                        p.accent_blue,
                    )
                } else if has_error {
                    (
                        if zh { "异常" } else { "Error" },
                        p.danger_soft,
                        p.danger,
                        p.danger,
                    )
                } else {
                    (
                        if zh { "在线" } else { "Live" },
                        p.accent_green_soft,
                        p.accent_green,
                        p.accent_green,
                    )
                };

                div()
                    .id("sidebar-stats-card")
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(p.bg_surface)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    // Card header: live dot + title + status pill + quick sync
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .size(px(6.0))
                                            .rounded(px(999.0))
                                            .bg(dot_color)
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .truncate()
                                            .child(if zh { "收件概览" } else { "Overview" }),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.5))
                                            .py(px(1.0))
                                            .rounded(px(999.0))
                                            .bg(status_bg)
                                            .text_size(px(9.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(status_fg)
                                            .flex_shrink_0()
                                            .child(status_label),
                                    ),
                            )
                            .child(
                                div()
                                    .id("sidebar-card-sync")
                                    .size(px(20.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .child(lucide_icon(IconName::RefreshCw, 11.5, p.text_muted))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.trigger_sync_all(cx);
                                    })),
                            ),
                    )
                    // Subtle hairline divider
                    .child(div().h(px(1.0)).w_full().bg(p.bg_field))
                    // Row 1: Today's received emails + bar
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .w(px(26.0))
                                    .text_size(px(10.5))
                                    .text_color(p.text_muted)
                                    .flex_shrink_0()
                                    .child(if zh { "今日" } else { "Day" }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(4.5))
                                    .rounded(px(999.0))
                                    .bg(p.bg_field)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(today_pct / 100.0))
                                            .rounded(px(999.0))
                                            .bg(p.accent_green),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .flex_shrink_0()
                                    .child(if zh {
                                        format!("{today_count} 封")
                                    } else {
                                        today_count.to_string()
                                    }),
                            ),
                    )
                    // Row 2: Unread emails + bar (clickable -> jump to Unread)
                    .child(
                        div()
                            .id("sidebar-card-unread")
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .cursor_pointer()
                            .child(
                                div()
                                    .w(px(26.0))
                                    .text_size(px(10.5))
                                    .text_color(p.text_muted)
                                    .flex_shrink_0()
                                    .child(if zh { "未读" } else { "New" }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(4.5))
                                    .rounded(px(999.0))
                                    .bg(p.bg_field)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(unread_pct / 100.0))
                                            .rounded(px(999.0))
                                            .bg(p.accent_blue),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .flex_shrink_0()
                                    .child(if zh {
                                        format!("{unread_cnt} 封")
                                    } else {
                                        unread_cnt.to_string()
                                    }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.nav = NavSection::Unread;
                                this.page = 0;
                                this.reload_messages();
                                this.list_scroll.reset_to_top();
                                cx.notify();
                            })),
                    )
                    // Micro footer: online accounts & 7d total
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pt(px(1.0))
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(p.text_muted)
                                    .child(if zh {
                                        format!("账号 {online_count}/{enabled_total}")
                                    } else {
                                        format!("Acc {online_count}/{enabled_total}")
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(p.text_muted)
                                    .child(if zh {
                                        format!("7日 {week_count}")
                                    } else {
                                        format!("7d {week_count}")
                                    }),
                            ),
                    )
            })
            .child(
                div()
                    .id("sidebar-settings")
                    .h(px(33.0))
                    .px(px(9.0))
                    .rounded(px(7.0))
                    .bg(if self.nav == NavSection::Settings { p.bg_selected } else { rgba(0x00000000) })
                    .hover(|st| st.bg(if self.nav == NavSection::Settings { p.bg_selected } else { p.bg_hover }))
                    .active(|st| st.bg(p.bg_selected))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .child(lucide_icon(IconName::Settings, 15.0, p.text_secondary))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(if self.nav == NavSection::Settings { p.text_primary } else { p.text_secondary })
                            .child(s.settings),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nav = NavSection::Settings;
                        cx.notify();
                    })),
            )
            )
    }

    fn current_view_title(&self) -> String {
        let s = strings(self.settings.locale);
        match self.nav {
            NavSection::Inbox => s.inbox.into(),
            NavSection::Unread => s.unread.into(),
            NavSection::Starred => s.starred.into(),
            NavSection::Archive => s.archive.into(),
            NavSection::AllMail => s.all_mail.into(),
            NavSection::Account(idx) => self
                .accounts
                .get(idx)
                .map(|a| a.email.clone())
                .unwrap_or_else(|| s.inbox.into()),
            NavSection::Settings => s.settings_title.into(),
        }
    }

    fn render_mail_list(&self, p: Palette, is_dark: bool, compact: bool, viewport_height: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let s = strings(self.settings.locale);
        let total_pages = (self.total_messages + PAGE_SIZE - 1).max(1) / PAGE_SIZE;
        let title = self.current_view_title();
        let can_copy_title = matches!(self.nav, NavSection::Account(idx) if self.accounts.get(idx).is_some());

        let filters = [
            (QuickFilter::All, s.filter_all),
            (QuickFilter::Unread, s.filter_unread),
            (QuickFilter::Starred, s.filter_starred),
            (QuickFilter::HasAttachments, s.filter_attachments),
        ];

        let list_scrollbar = self.list_scroll.render_thin_scrollbar(is_dark);
        let row_count = self.messages.len();
        let (first_row, last_row) = if self.settings.low_performance_mode {
            // In Low Performance Mode, keep scroll extent while building only rows near the viewport.
            let visible_count = (viewport_height / MAIL_ROW_STRIDE).ceil() as usize + 4;
            let offset: f32 = self.list_scroll.handle.offset().y.into();
            let first = ((-offset / MAIL_ROW_STRIDE) as usize)
                .saturating_sub(2)
                .min(row_count.saturating_sub(visible_count));
            let last = (first + visible_count).min(row_count);
            (first, last)
        } else {
            (0, row_count)
        };
        let top_btn_opacity = if self.settings.low_performance_mode {
            if -self.list_scroll.current_y > 140.0 { 1.0 } else { 0.0 }
        } else {
            self.list_scroll.top_btn_opacity
        };

        div()
            .w(px(mail_list_width(compact)))
            .h_full()
            .flex_shrink_0()
            .bg(p.bg_list)
            .rounded(px(12.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(16.0))
                    .pt(px(16.0))
                    .pb(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .id("mail-list-title")
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .truncate()
                                    .child(title.clone())
                                    .when(can_copy_title, |el| {
                                        el.cursor_pointer()
                                            .hover(|style| style.text_color(p.accent_blue))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.copy_account_email(title.clone(), cx);
                                            }))
                                    }),
                            )
                            .when(self.total_messages > 0, |el| {
                                el.child(
                                    div()
                                        .id("mark-all-read")
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(p.bg_hover))
                                        .active(|st| st.bg(p.bg_selected))
                                        .text_size(px(11.5))
                                        .text_color(p.text_muted)
                                        .child(s.mark_all_read)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let aid = match this.nav {
                                                NavSection::Account(i) => this.accounts.get(i).map(|a| a.id.as_str()),
                                                _ => None,
                                            };
                                            let _ = this.db.mark_all_read(aid);
                                            this.reload_all();
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .p(px(2.0))
                            .rounded(px(8.0))
                            .bg(p.bg_subtle)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children(filters.into_iter().enumerate().map(|(ci, (qf, label))| {
                                let active = self.quick_filter == qf;
                                div()
                                    .id(SharedString::from(format!("qf-{ci}")))
                                    .flex_1()
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(if active { p.bg_surface } else { rgba(0x00000000) })
                                    .hover(|st| st.bg(if active { p.bg_surface } else { p.bg_hover }))
                                    .text_center()
                                    .text_size(px(11.5))
                                    .font_weight(if active { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                                    .text_color(if active { p.text_primary } else { p.text_muted })
                                    .cursor_pointer()
                                    .child(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.quick_filter = qf;
                                        this.page = 0;
                                        this.reload_messages();
                                        this.list_scroll.reset_to_top();
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            // Damped smooth-scroll container + auto-fading ultra-thin 4px scrollbar + scroll-to-top button
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("mail-list-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.list_scroll.handle)
                            .child(
                                // Inner full-bleed scroll interceptor: fires BEFORE #mail-list-scroll's built-in
                                // GPUI scroll jump in Bubble phase, stopping propagation so ONLY SmoothScroll drives offset.
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .px(px(8.0))
                                    .pb(px(10.0))
                                    .flex()
                                    .flex_col()
                                    .on_scroll(cx.listener(|this, event, _, cx| {
                                        this.scroll_wheel(ScrollPane::MailList, event, cx);
                                    }))
                            .when(self.messages.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_1()
                                        .py(px(64.0))
                                        .px(px(20.0))
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(8.0))
                                        .child(lucide_icon(IconName::Inbox, 24.0, p.text_muted))
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text_secondary)
                                                .child(s.empty_list_title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(p.text_muted)
                                                .text_center()
                                                .child(s.empty_list_desc),
                                        ),
                                )
                            })
                            .child(div().flex_shrink_0().h(px(first_row as f32 * MAIL_ROW_STRIDE)))
                            .children((first_row..last_row).map(|idx| {
                                let msg = &self.messages[idx];
                                let selected = self.selected_message_id.as_deref() == Some(msg.id.as_str());
                                let msg_id = msg.id.clone();
                                let star_id = msg.id.clone();
                                let starred = msg.is_starred;
                                let unread = !msg.is_read;

                                div()
                                    .id(SharedString::from(format!("mail-row-{}", msg.id)))
                                    .w_full()
                                    .h(px(MAIL_ROW_HEIGHT))
                                    .mb(px(2.0))
                                    .flex_shrink_0()
                                    .px(px(12.0))
                                    .py(px(10.0))
                                    .rounded(px(8.0))
                                    .bg(if selected { p.bg_selected } else { rgba(0x00000000) })
                                    .hover(|st| st.bg(if selected { p.bg_selected } else { p.bg_hover }))
                                    .active(|st| st.bg(p.bg_selected))
                                    .flex()
                                    .items_start()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_or_select_message(&msg_id, window, cx);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .mt(px(6.0))
                                            .size(px(6.0))
                                            .rounded(px(999.0))
                                            .flex_shrink_0()
                                            .bg(if unread { p.accent_blue } else { rgba(0x00000000) }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(5.5))
                                                            .min_w_0()
                                                            .when(!matches!(self.nav, NavSection::Account(_)), |el| {
                                                                el.child(provider_avatar(msg.account_provider, is_dark, p))
                                                            })
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.0))
                                                                    .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                                                    .text_color(p.text_primary)
                                                                    .truncate()
                                                                    .child(msg.from_name.clone()),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(p.text_muted)
                                                            .flex_shrink_0()
                                                            .child(format_mail_list_time(msg.date_ts)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .text_size(px(12.5))
                                                            .font_weight(if unread { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                                                            .text_color(if unread { p.text_primary } else { p.text_secondary })
                                                            .truncate()
                                                            .child(msg.subject.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(4.0))
                                                            .flex_shrink_0()
                                                            .when(msg.has_attachments, |el| {
                                                                el.child(lucide_icon(IconName::Paperclip, 12.0, p.text_muted))
                                                            })
                                                            .child(
                                                                div()
                                                                    .id(SharedString::from(format!("star-row-{}", msg.id)))
                                                                    .p(px(2.0))
                                                                    .rounded(px(4.0))
                                                                    .hover(|st| st.bg(p.bg_hover))
                                                                    .child(lucide_icon(
                                                                        IconName::Star,
                                                                        12.5,
                                                                        if starred { p.star_gold } else { p.text_muted },
                                                                    ))
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        let _ = this.db.set_starred(&star_id, !starred);
                                                                        this.reload_messages();
                                                                        if this.selected_message_id.as_deref() == Some(star_id.as_str()) {
                                                                            this.load_reader_detail(&star_id);
                                                                        }
                                                                        cx.notify();
                                                                    }))
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(p.text_muted)
                                                    .truncate()
                                                    .child(msg.snippet.clone()),
                                            ),
                                    )
                            }))
                            .child(div().flex_shrink_0().h(px((row_count - last_row) as f32 * MAIL_ROW_STRIDE))),
                            ),
                    )
                    .when_some(list_scrollbar, |el, bar| el.child(bar))
                    // Reveal the return-to-top button once the first few rows are off screen.
                    .when(top_btn_opacity > 0.01, |el| {
                        el.child(
                            div()
                                .id("inbox-scroll-top-btn")
                                .occlude()
                                .absolute()
                                .bottom(px(12.0))
                                .right(px(12.0))
                                .size(px(28.0))
                                .rounded(px(999.0))
                                .bg(p.bg_surface)
                                .hover(|st| st.bg(p.bg_hover))
                                .active(|st| st.bg(p.bg_selected))
                                .opacity(top_btn_opacity)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(p.text_secondary)
                                        .child("▲"),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.settings.low_performance_mode {
                                        this.list_scroll.target_y = 0.0;
                                        this.show_scrollbar(ScrollPane::MailList, cx);
                                        this.start_scroll_motion(ScrollPane::MailList, cx);
                                    } else {
                                        this.start_uncapped_scroll_to(ScrollPane::MailList, 0.0, cx);
                                    }
                                })),
                        )
                    }),
            )
            .when(total_pages > 1, |el| {
                el.child(
                    div()
                        .h(px(36.0))
                        .px(px(12.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .id("prev-page")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .hover(|st| st.bg(p.bg_hover))
                                .text_size(px(11.5))
                                .text_color(if self.page > 0 { p.text_primary } else { p.text_muted })
                                .cursor_pointer()
                                .child(s.prev_page)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.page > 0 {
                                        this.page -= 1;
                                        this.reload_messages();
                                        this.list_scroll.reset_to_top();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.text_muted)
                                .child(format!("{} / {}", self.page + 1, total_pages)),
                        )
                        .child(
                            div()
                                .id("next-page")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .hover(|st| st.bg(p.bg_hover))
                                .text_size(px(11.5))
                                .text_color(if self.page + 1 < total_pages { p.text_primary } else { p.text_muted })
                                .cursor_pointer()
                                .child(s.next_page)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.page + 1 < total_pages {
                                        this.page += 1;
                                        this.reload_messages();
                                        this.list_scroll.reset_to_top();
                                        cx.notify();
                                    }
                                })),
                        ),
                )
            })
    }

    fn render_empty_onboarding(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let s = strings(self.settings.locale);
        let zh = self.settings.locale == Locale::ZhCn;

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg_surface)
            .rounded(px(12.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(36.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(420.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(16.0))
                    .child(
                        img("imail/logo.png")
                            .size(px(46.0))
                            .rounded(px(12.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .child(s.no_accounts_title),
                            )
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .line_height(px(21.0))
                                    .text_color(p.text_secondary)
                                    .child(s.no_accounts_desc),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("empty-connect-cta")
                                    .px(px(16.0))
                                    .py(px(9.0))
                                    .rounded(px(8.0))
                                    .bg(p.accent_green)
                                    .hover(|st| st.bg(p.accent_green_hover))
                                    .active(|st| st.bg(p.accent_green_hover))
                                    .text_color(rgb(0xFFFFFF))
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child(s.connect_first_cta)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_add_dialog = true;
                                        this.dialog_status = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("empty-open-settings")
                                    .px(px(14.0))
                                    .py(px(9.0))
                                    .rounded(px(8.0))
                                    .bg(p.bg_subtle)
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .text_color(p.text_secondary)
                                    .text_size(px(13.0))
                                    .cursor_pointer()
                                    .child(s.settings)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.nav = NavSection::Settings;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(16.0))
                            .w_full()
                            .p(px(14.0))
                            .rounded(px(10.0))
                            .bg(p.bg_subtle)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.text_secondary)
                                    .child(if zh {
                                        "· 原生 Rust + GPUI 渲染，零浏览器内核"
                                    } else {
                                        "· Native Rust + GPUI rendering, zero WebView"
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.text_secondary)
                                    .child(if zh {
                                        "· 凭据加密存入 Windows 凭据管理器 / DPAPI"
                                    } else {
                                        "· Credentials encrypted in Windows Credential Manager"
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.text_secondary)
                                    .child(if zh {
                                        "· 数据独立持久化在非 C 盘根目录，软件升级/降级/卸载永不丢失"
                                    } else {
                                        "· Persistent non-C: storage — survives upgrades or uninstalls"
                                    }),
                            ),
                    ),
            )
    }

    fn render_reader(&self, p: Palette, is_dark: bool, body_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        if self.accounts.is_empty() {
            return self.render_empty_onboarding(p, cx).into_any_element();
        }

        let s = strings(self.settings.locale);

        let Some(ref detail) = self.selected_detail else {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(p.bg_surface)
                .rounded(px(12.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .p(px(32.0))
                .child(lucide_icon(IconName::MailOpen, 28.0, p.text_muted))
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text_secondary)
                        .child(s.empty_reader_title),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.text_muted)
                        .child(s.empty_reader_desc),
                )
                .into_any_element();
        };

        let msg = &detail.summary;
        let msg_id = msg.id.clone();
        let is_read = msg.is_read;
        let is_starred = msg.is_starred;
        let is_archived = msg.is_archived;
        let has_html = detail.body_html.is_some();
        let allow_remote = !self.reader_block_images;

        let safe_doc = if self.reader_plain_mode { None } else { self.safe_reader_document() };

        let remote_count = safe_doc.as_ref().map(|d| d.remote_image_count).unwrap_or(0);
        let stripped_count = safe_doc.as_ref().map(|d| d.stripped_unsafe_elements).unwrap_or(0);

        let id_read = msg_id.clone();
        let id_star = msg_id.clone();
        let id_arch = msg_id.clone();
        let reader_scrollbar = self.reader_scroll.render_thin_scrollbar(is_dark);
        let ep = self.reader_doc_epoch;
        let zh = self.settings.locale == Locale::ZhCn;
        let sel_color = if is_dark {
            hsla(212.0 / 360.0, 0.85, 0.56, 0.36)
        } else {
            hsla(212.0 / 360.0, 0.90, 0.54, 0.24)
        };

        div()
            .id("reader-panel")
            .track_focus(&self.reader_focus)
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg_surface)
            .rounded(px(12.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                if (ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform)
                    && key.eq_ignore_ascii_case("c")
                {
                    let selected = TextSelection::selected_text(window, cx).trim().to_string();
                    if !selected.is_empty() {
                        cx.stop_propagation();
                        this.copy_text_to_clipboard(
                            selected,
                            if zh { "已复制选中内容" } else { "Copied selection" },
                            cx,
                        );
                        cx.notify();
                    }
                } else if key == "escape" {
                    if this.reader_context_menu.is_some() {
                        this.reader_context_menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    } else if TextSelection::has_selection(window, cx) {
                        TextSelection::clear(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .child(
                div()
                    .h(px(40.0))
                    .px(px(18.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    // Left: compact HTML/Plain toggle + tiny shield pill (zero extra vertical space)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(has_html, |el| {
                                el.child(
                                    div()
                                        .id("tb-mode")
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(6.0))
                                        .bg(p.bg_subtle)
                                        .hover(|st| st.bg(p.bg_hover))
                                        .active(|st| st.bg(p.bg_selected))
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(p.text_secondary)
                                        .child(if self.reader_plain_mode { s.html_mode } else { s.plain_mode })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            TextSelection::clear(window, cx);
                                            this.reader_doc_epoch = this.reader_doc_epoch.wrapping_add(1);
                                            this.reader_context_menu = None;
                                            this.reader_plain_mode = !this.reader_plain_mode;
                                            if !this.reader_plain_mode {
                                                this.prefetch_reader_images(cx);
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(remote_count > 0 || stripped_count > 0, |el| {
                                el.child(
                                    div()
                                        .id("tb-shield")
                                        .h(px(24.0))
                                        .px(px(7.0))
                                        .rounded(px(6.0))
                                        .bg(if allow_remote { p.accent_green_soft } else { p.warning_soft })
                                        .hover(|st| st.bg(p.bg_hover))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .cursor_pointer()
                                        .child(lucide_icon(
                                            IconName::ShieldCheck,
                                            12.5,
                                            if allow_remote { p.accent_green } else { p.warning },
                                        ))
                                        .when(stripped_count > 0 || !allow_remote, |b| {
                                            b.child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if allow_remote { p.accent_green } else { p.warning })
                                                    .child(if !allow_remote {
                                                        if zh { "已拦截图" } else { "Muted" }.to_string()
                                                    } else if zh {
                                                        format!("已净化 {stripped_count}")
                                                    } else {
                                                        format!("Safe · {stripped_count}")
                                                    }),
                                            )
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if remote_count > 0 {
                                                this.reader_block_images = !this.reader_block_images;
                                                if !this.reader_block_images {
                                                    this.prefetch_reader_images(cx);
                                                }
                                            }
                                            let msg = if zh {
                                                if this.reader_block_images {
                                                    format!("已隐藏远程图片（{remote_count} 张）· 已剥离 {stripped_count} 个不安全元素")
                                                } else {
                                                    format!("安全阅读中 · 已剥离 {stripped_count} 个脚本，远程图片正常显示")
                                                }
                                            } else if this.reader_block_images {
                                                format!("Remote images hidden ({remote_count}) · {stripped_count} unsafe elements stripped")
                                            } else {
                                                format!("Safe reader active · {stripped_count} scripts stripped, images enabled")
                                            };
                                            this.show_toast(true, msg, cx);
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    // Right: quiet icon-only actions so content stays the hero
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("tb-read")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(lucide_icon(
                                        if is_read { IconName::Mail } else { IconName::MailOpen },
                                        14.0,
                                        p.text_secondary,
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.db.set_read(&id_read, !is_read);
                                        this.reload_messages();
                                        this.load_reader_detail(&id_read);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("tb-star")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(lucide_icon(
                                        IconName::Star,
                                        14.0,
                                        if is_starred { p.star_gold } else { p.text_secondary },
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.db.set_starred(&id_star, !is_starred);
                                        this.reload_messages();
                                        this.load_reader_detail(&id_star);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("tb-archive")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(lucide_icon(IconName::Archive, 14.0, p.text_secondary))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.db.set_archived(&id_arch, !is_archived);
                                        this.reload_messages();
                                        this.load_reader_detail(&id_arch);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("tb-copy")
                                    .keep_text_selection("tb-copy-keep")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(lucide_icon(IconName::Copy, 13.5, p.text_secondary))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let selected = TextSelection::selected_text(window, cx).trim().to_string();
                                        if !selected.is_empty() {
                                            this.copy_text_to_clipboard(
                                                selected,
                                                if zh { "已复制选中内容" } else { "Copied selection" },
                                                cx,
                                            );
                                        } else if let Some(full) = this.current_reader_full_text() {
                                            this.copy_text_to_clipboard(
                                                full,
                                                if zh { "已复制邮件正文" } else { "Copied message body" },
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("tb-close-reader")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .child(lucide_icon(IconName::X, 14.0, p.text_secondary))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        TextSelection::clear(window, cx);
                                        this.reader_doc_epoch = this.reader_doc_epoch.wrapping_add(1);
                                        this.reader_context_menu = None;
                                        this.selected_message_id = None;
                                        this.clear_reader_detail();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Smooth damped scrolling reader body + full drag-selection + right-click copy menu
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.reader_focus, cx);
                            if this.reader_context_menu.is_some() {
                                this.reader_context_menu = None;
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            window.focus(&this.reader_focus, cx);
                            let selected = TextSelection::selected_text(window, cx).trim().to_string();
                            this.reader_context_menu = Some(ReaderContextMenu {
                                position: ev.position,
                                selected_text: selected,
                                link_href: None,
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .id("reader-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.reader_scroll.handle)
                            .child(
                                // Inner full-bleed scroll interceptor: fires BEFORE #reader-scroll's built-in
                                // GPUI scroll jump in Bubble phase, stopping propagation so ONLY SmoothScroll drives offset.
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .px(px(READER_PADDING_X))
                                    .pt(px(12.0))
                                    .pb(px(28.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(16.0))
                                    .on_scroll(cx.listener(|this, event, _, cx| {
                                        this.scroll_wheel(ScrollPane::Reader, event, cx);
                                    }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.0))
                                    .pb(px(12.0))
                                    .child(
                                        div()
                                            .cursor_text()
                                            .text_size(px(20.0))
                                            .line_height(px(28.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(
                                                SelectableText::new(
                                                    SharedString::from(format!("r-{ep}-subj")),
                                                    msg.subject.clone(),
                                                )
                                                .document_order(0)
                                                .selection_color(sel_color),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .min_w_0()
                                                    .child(provider_avatar(msg.account_provider, is_dark, p))
                                                    .child(
                                                        div()
                                                            .cursor_text()
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_secondary)
                                                            .truncate()
                                                            .child(
                                                                SelectableText::new(
                                                                    SharedString::from(format!("r-{ep}-from")),
                                                                    format!("{} <{}>", msg.from_name, msg.from_addr),
                                                                )
                                                                .document_order(1)
                                                                .selection_color(sel_color),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .cursor_text()
                                                    .text_size(px(11.5))
                                                    .text_color(p.text_muted)
                                                    .flex_shrink_0()
                                                    .child(
                                                        SelectableText::new(
                                                            SharedString::from(format!("r-{ep}-date")),
                                                            format_full_time(msg.date_ts),
                                                        )
                                                        .document_order(3)
                                                        .selection_color(sel_color),
                                                    ),
                                            ),
                                    )
                                    .child(div().h(px(1.0)).w_full().bg(p.bg_field)),
                            )
                            .child({
                                let render_rich_spans = |id_key: String,
                                                         spans: &[InlineSpan],
                                                         base_size: f32,
                                                         base_weight: FontWeight,
                                                         default_color: Rgba,
                                                         order: u64,
                                                         cx: &mut Context<Self>|
                                 -> AnyElement {
                                    let (full_text, highlights, link_ranges) =
                                        build_rich_text_runs(spans, is_dark, p, default_color);
                                    if link_ranges.is_empty() {
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .cursor_text()
                                            .text_size(px(base_size))
                                            .line_height(px((base_size * 1.58).max(20.0)))
                                            .font_weight(base_weight)
                                            .text_color(default_color)
                                            .child(
                                                SelectableText::new(SharedString::from(id_key), full_text)
                                                    .highlights(highlights)
                                                    .document_order(order)
                                                    .selection_color(sel_color),
                                            )
                                            .into_any_element()
                                    } else {
                                        let ranges_only: Vec<Range<usize>> =
                                            link_ranges.iter().map(|(r, _, _)| r.clone()).collect();
                                        let link_targets: Vec<(String, String)> = link_ranges
                                            .iter()
                                            .map(|(_, href, domain)| (href.clone(), domain.clone()))
                                            .collect();
                                        let first_href = link_targets
                                            .first()
                                            .map(|(h, _)| h.clone());
                                        let entity = cx.entity().clone();
                                        let styled = StyledText::new(full_text).with_highlights(highlights);
                                        let interactive = InteractiveText::new(
                                            SharedString::from(id_key),
                                            styled,
                                        )
                                        .on_click(ranges_only, move |ix, _, cx| {
                                            if let Some((href, _)) = link_targets.get(ix) {
                                                let target = href.clone();
                                                entity.update(cx, |this, cx| {
                                                    this.request_open_email_link(target, cx);
                                                });
                                            }
                                        });
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .cursor_pointer()
                                            .text_size(px(base_size))
                                            .line_height(px((base_size * 1.58).max(20.0)))
                                            .font_weight(base_weight)
                                            .text_color(default_color)
                                            .on_mouse_down(
                                                MouseButton::Right,
                                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    window.focus(&this.reader_focus, cx);
                                                    let selected = TextSelection::selected_text(window, cx)
                                                        .trim()
                                                        .to_string();
                                                    this.reader_context_menu = Some(ReaderContextMenu {
                                                        position: ev.position,
                                                        selected_text: selected,
                                                        link_href: first_href.clone(),
                                                    });
                                                    cx.notify();
                                                }),
                                            )
                                            .child(interactive)
                                            .into_any_element()
                                    }
                                };

                                if let Some(doc) = safe_doc {

                                email_layout::render_document(&doc.blocks, body_width, p, |bi, block, available| {
                                        let order = 10 + bi as u64;
                                        match block {
                                            SafeBlock::Heading {
                                                level,
                                                spans,
                                                font_size_px,
                                                align,
                                            } => {
                                                let sz = font_size_px
                                                    .map(|fs| fs.clamp(17.0, 26.0))
                                                    .unwrap_or(if *level == 1 {
                                                        22.0
                                                    } else if *level == 2 {
                                                        18.0
                                                    } else {
                                                        15.5
                                                    });
                                                let el = render_rich_spans(
                                                    format!("r-{ep}-blk-{bi}"),
                                                    spans,
                                                    sz,
                                                    FontWeight::SEMIBOLD,
                                                    p.text_primary,
                                                    order,
                                                    cx,
                                                );
                                                let mut wrap = div().pt(px(4.0)).w_full();
                                                if *align == TextAlign::Center {
                                                    wrap = wrap.text_center();
                                                } else if *align == TextAlign::Right {
                                                    wrap = wrap.text_right();
                                                }
                                                wrap.child(el).into_any_element()
                                            }
                                            SafeBlock::Paragraph {
                                                spans,
                                                font_size_px,
                                                align,
                                            } => {
                                                let sz = font_size_px
                                                    .map(|fs| fs.clamp(12.0, 17.5))
                                                    .unwrap_or(14.0);
                                                let el = render_rich_spans(
                                                    format!("r-{ep}-blk-{bi}"),
                                                    spans,
                                                    sz,
                                                    FontWeight::NORMAL,
                                                    p.text_primary,
                                                    order,
                                                    cx,
                                                );
                                                let mut wrap = div().w_full();
                                                if *align == TextAlign::Center {
                                                    wrap = wrap.text_center();
                                                } else if *align == TextAlign::Right {
                                                    wrap = wrap.text_right();
                                                }
                                                wrap.child(el).into_any_element()
                                            }
                                            SafeBlock::BulletItem { spans } => {
                                                let el = render_rich_spans(
                                                    format!("r-{ep}-blk-{bi}"),
                                                    spans,
                                                    13.5,
                                                    FontWeight::NORMAL,
                                                    p.text_primary,
                                                    order,
                                                    cx,
                                                );
                                                div()
                                                    .pl(px(10.0))
                                                    .flex()
                                                    .items_start()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .mt(px(8.0))
                                                            .size(px(4.0))
                                                            .rounded(px(999.0))
                                                            .bg(p.text_muted)
                                                            .flex_shrink_0(),
                                                    )
                                                    .child(div().flex_1().min_w_0().child(el))
                                                    .into_any_element()
                                            }
                                            SafeBlock::Quote { spans } => {
                                                let el = render_rich_spans(
                                                    format!("r-{ep}-blk-{bi}"),
                                                    spans,
                                                    13.0,
                                                    FontWeight::NORMAL,
                                                    p.text_secondary,
                                                    order,
                                                    cx,
                                                );
                                                div()
                                                    .px(px(14.0))
                                                    .py(px(10.0))
                                                    .rounded(px(8.0))
                                                    .bg(p.bg_subtle)
                                                    .child(el)
                                                    .into_any_element()
                                            }
                                            SafeBlock::Code(text) => div()
                                                .px(px(12.0))
                                                .py(px(8.0))
                                                .rounded(px(8.0))
                                                .bg(p.bg_subtle)
                                                .cursor_text()
                                                .text_size(px(12.5))
                                                .line_height(px(19.0))
                                                .text_color(p.text_primary)
                                                .child(
                                                    SelectableText::new(
                                                        SharedString::from(format!("r-{ep}-blk-{bi}")),
                                                        text.clone(),
                                                    )
                                                    .document_order(order)
                                                    .selection_color(sel_color),
                                                )
                                                .into_any_element(),
                                            SafeBlock::Button {
                                                text,
                                                href,
                                                domain,
                                                bg_rgb,
                                                text_rgb,
                                                align,
                                            } => {
                                                let href_open = href.clone();
                                                let href_ctx = href.clone();
                                                let domain_toast = domain.clone();
                                                let btn_bg = rgb(*bg_rgb);
                                                let btn_fg = text_rgb
                                                    .map(rgb)
                                                    .unwrap_or_else(|| contrasting_button_text(*bg_rgb));
                                                let mut row = div().py(px(4.0)).w_full().flex();
                                                if *align == TextAlign::Center {
                                                    row = row.justify_center();
                                                } else if *align == TextAlign::Right {
                                                    row = row.justify_end();
                                                }
                                                row.child(
                                                    div()
                                                        .id(SharedString::from(format!("safe-btn-{bi}")))
                                                        .px(px(18.0))
                                                        .py(px(8.0))
                                                        .rounded(px(6.0))
                                                        .bg(btn_bg)
                                                        .hover(|st| st.opacity(0.9))
                                                        .active(|st| st.opacity(0.82))
                                                        .text_size(px(13.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(btn_fg)
                                                        .cursor_pointer()
                                                        .child(text.clone())
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            let _ = &domain_toast;
                                                            this.request_open_email_link(href_open.clone(), cx);
                                                        }))
                                                        .on_mouse_down(
                                                            MouseButton::Right,
                                                            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                                                cx.stop_propagation();
                                                                window.focus(&this.reader_focus, cx);
                                                                let selected = TextSelection::selected_text(window, cx)
                                                                    .trim()
                                                                    .to_string();
                                                                this.reader_context_menu = Some(ReaderContextMenu {
                                                                    position: ev.position,
                                                                    selected_text: selected,
                                                                    link_href: Some(href_ctx.clone()),
                                                                });
                                                                cx.notify();
                                                            }),
                                                        ),
                                                )
                                                .into_any_element()
                                            }
                                            SafeBlock::Divider => div()
                                                .my(px(4.0))
                                                .h(px(1.0))
                                                .w_full()
                                                .bg(p.bg_field)
                                                .into_any_element(),
                                            SafeBlock::RemoteImage {
                                                src, alt, domain, href, width, height, max_width, align, radius, margin_y,
                                            } => {
                                                let state = self.remote_image_cache.get(src);
                                                let compact = [width, height].iter().any(|value| {
                                                    matches!(value, Some(EmailLength::Pixels(size)) if *size <= 48.0)
                                                });
                                                let align_image = div().w_full().flex().min_w_0()
                                                    .mt(px(margin_y[0])).mb(px(margin_y[1]))
                                                    .when(*align == TextAlign::Center, |el| el.justify_center())
                                                    .when(*align == TextAlign::Right, |el| el.justify_end());

                                                if let Some(RemoteImageState::Ready(path, intrinsic)) = state {
                                                    if allow_remote {
                                                        if intrinsic.0 <= 2 && intrinsic.1 <= 2 {
                                                            return div().into_any_element();
                                                        }
                                                        let (w, h) = email_layout::image_size(
                                                            *width, *height, *max_width, *intrinsic, available,
                                                        );
                                                        let picture = img(path.clone())
                                                            .w(px(w))
                                                            .h(px(h))
                                                            .max_w_full()
                                                            .rounded(px(*radius))
                                                            .object_fit(ObjectFit::Fill);
                                                        return if let Some(href) = href {
                                                            let target = href.clone();
                                                            let entity = cx.entity().clone();
                                                            align_image.child(
                                                                div().id(SharedString::from(format!("r-{ep}-img-{bi}")))
                                                                    .w(px(w)).max_w_full().cursor_pointer()
                                                                    .child(picture)
                                                                    .on_click(move |_, _, cx| {
                                                                        let url = target.clone();
                                                                        entity.update(cx, |this, cx| {
                                                                            this.request_open_email_link(url, cx);
                                                                        });
                                                                    }),
                                                            ).into_any_element()
                                                        } else {
                                                            align_image.child(picture).into_any_element()
                                                        };
                                                    }
                                                }
                                                if compact {
                                                    let (w, h) = email_layout::image_size(
                                                        *width, *height, *max_width, (24, 24), available,
                                                    );
                                                    return align_image.child(div().w(px(w)).h(px(h)).max_w_full())
                                                        .into_any_element();
                                                }

                                                let label = if !allow_remote {
                                                    if zh { format!("已隐藏图片（{domain}）") }
                                                    else { format!("Image hidden ({domain})") }
                                                } else if matches!(state, Some(RemoteImageState::Failed)) {
                                                    if alt.trim().is_empty() || alt == "Remote Image" {
                                                        return div().into_any_element();
                                                    }
                                                    let target = href.as_ref().unwrap_or(src).clone();
                                                    let entity = cx.entity().clone();
                                                    return div()
                                                        .id(SharedString::from(format!("r-{ep}-img-fallback-{bi}")))
                                                        .py(px(2.0)).text_size(px(12.0)).text_color(p.text_muted)
                                                        .cursor_pointer()
                                                        .child(format!("[{alt}] ↗"))
                                                        .on_click(move |_, _, cx| {
                                                            let url = target.clone();
                                                            entity.update(cx, |this, cx| {
                                                                this.request_open_email_link(url, cx);
                                                            });
                                                        })
                                                        .into_any_element();
                                                } else if zh {
                                                    "加载图片中…".to_owned()
                                                } else {
                                                    "Loading image…".to_owned()
                                                };
                                                align_image.child(div().px(px(8.0)).py(px(4.0)).rounded(px(6.0))
                                                    .bg(p.bg_subtle).text_size(px(11.5)).text_color(p.text_secondary)
                                                    .min_w_0().max_w_full().child(label)).into_any_element()
                                            }
                                            SafeBlock::Layout { .. } => unreachable!("document renderer handles layout"),
                                        }
                                    })
                                    .into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .children(detail.body_text.lines().enumerate().map(|(li, line)| {
                                        if line.trim().is_empty() {
                                            return div().h(px(10.0)).into_any_element();
                                        }
                                        let is_quote = line.trim_start().starts_with('>');
                                        let line_color = if is_quote { p.text_muted } else { p.text_primary };
                                        if line.contains("http://") || line.contains("https://") {
                                            let spans: Vec<InlineSpan> = mime_reader::split_text_with_urls(line)
                                                .into_iter()
                                                .map(|(seg, href)| {
                                                    let mut sp = InlineSpan::plain(seg);
                                                    sp.href = href;
                                                    sp
                                                })
                                                .collect();
                                            return render_rich_spans(
                                                format!("r-{ep}-ln-{li}"),
                                                &spans,
                                                14.0,
                                                FontWeight::NORMAL,
                                                line_color,
                                                10 + li as u64,
                                                cx,
                                            );
                                        }
                                        div()
                                            .cursor_text()
                                            .text_size(px(14.0))
                                            .line_height(px(22.0))
                                            .text_color(line_color)
                                            .child(
                                                SelectableText::new(
                                                    SharedString::from(format!("r-{ep}-ln-{li}")),
                                                    line.to_string(),
                                                )
                                                .document_order(10 + li as u64)
                                                .selection_color(sel_color),
                                            )
                                            .into_any_element()
                                    }))
                                    .into_any_element()
                            }
                            })
                            .when(!detail.attachments.is_empty(), |el| {
                                el.child(
                                    div()
                                        .mt(px(8.0))
                                        .flex()
                                        .flex_col()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text_muted)
                                                .child(format!("{} ({})", s.attachments_label, detail.attachments.len())),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap(px(8.0))
                                                .children(detail.attachments.iter().enumerate().map(|(ai, att)| {
                                                    let att_id_open = att.id.clone();
                                                    let att_id_save = att.id.clone();
                                                    let fname = att.filename.clone();
                                                    let fname_save = att.filename.clone();
                                                    let size_str = format_bytes(att.size_bytes);
                                                    div()
                                                        .id(SharedString::from(format!("att-{ai}")))
                                                        .px(px(12.0))
                                                        .py(px(8.0))
                                                        .rounded(px(8.0))
                                                        .bg(p.bg_subtle)
                                                        .hover(|st| st.bg(p.bg_hover))
                                                        .active(|st| st.bg(p.bg_selected))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .cursor_pointer()
                                                        .child(lucide_icon(IconName::Paperclip, 14.0, p.text_secondary))
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .flex_col()
                                                                .child(
                                                                    div()
                                                                        .text_size(px(12.5))
                                                                        .font_weight(FontWeight::MEDIUM)
                                                                        .text_color(p.text_primary)
                                                                        .child(fname.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(11.0))
                                                                        .text_color(p.text_muted)
                                                                        .child(size_str.clone()),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!("att-dl-{ai}")))
                                                                .p(px(4.0))
                                                                .rounded(px(6.0))
                                                                .hover(|st| st.bg(p.bg_selected))
                                                                .child(lucide_icon(IconName::Download, 13.5, p.accent_green))
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    let db = this.db.clone();
                                                                    let creds = this.creds.clone();
                                                                    let att_id = att_id_save.clone();
                                                                    let safe_name = security::sanitize_filename(&fname_save);
                                                                    let dl_dir = this.data_dir.join("downloads");
                                                                    this.show_toast(true, format!("正在下载附件: {safe_name}"), cx);
                                                                    let task = this.rt.spawn(async move {
                                                                        let cached = sync_engine::ensure_attachment_downloaded(&db, &creds, &att_id).await?;
                                                                        std::fs::create_dir_all(&dl_dir)?;
                                                                        let dest = dl_dir.join(&safe_name);
                                                                        std::fs::copy(&cached, &dest)?;
                                                                        Ok::<_, anyhow::Error>(dest)
                                                                    });
                                                                    cx.spawn(async move |view, cx| {
                                                                        let res = task.await.map_err(anyhow::Error::from).and_then(|r| r);
                                                                        let _ = view.update(cx, |this, cx| {
                                                                            match res {
                                                                                Ok(dest) => {
                                                                                    let _ = platform_windows::reveal_in_explorer(&dest);
                                                                                    this.show_toast(true, format!("附件已保存: {}", dest.display()), cx);
                                                                                }
                                                                                Err(err) => this.show_toast(false, format!("下载附件失败: {err}"), cx),
                                                                            }
                                                                            cx.notify();
                                                                        });
                                                                    })
                                                                    .detach();
                                                                })),
                                                        )
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            let db = this.db.clone();
                                                            let creds = this.creds.clone();
                                                            let att_id = att_id_open.clone();
                                                            let safe_name = security::sanitize_filename(&fname);
                                                            this.show_toast(true, format!("正在打开附件: {safe_name}"), cx);
                                                            let task = this.rt.spawn(async move {
                                                                sync_engine::ensure_attachment_downloaded(&db, &creds, &att_id).await
                                                            });
                                                            cx.spawn(async move |view, cx| {
                                                                let res = task.await.map_err(anyhow::Error::from).and_then(|r| r);
                                                                let _ = view.update(cx, |this, cx| {
                                                                    match res {
                                                                        Ok(path) => {
                                                                            if let Err(err) = platform_windows::open_local_file(&path) {
                                                                                this.show_toast(false, format!("打开附件失败: {err}"), cx);
                                                                            }
                                                                        }
                                                                        Err(err) => this.show_toast(false, format!("获取附件失败: {err}"), cx),
                                                                    }
                                                                    cx.notify();
                                                                });
                                                            })
                                                            .detach();
                                                        }))
                                                })),
                                        ),
                                )
                            }),
                            ),
                    )
                    .when_some(reader_scrollbar, |el, bar| el.child(bar)),
            )
            .into_any_element()
    }

    fn render_reader_context_menu(
        &self,
        menu: &ReaderContextMenu,
        p: Palette,
        is_dark: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let s = strings(self.settings.locale);
        let zh = self.settings.locale == Locale::ZhCn;
        let has_sel = !menu.selected_text.is_empty();
        let selected_text = menu.selected_text.clone();
        let link_href = menu.link_href.clone();
        let subject_text = self
            .selected_detail
            .as_ref()
            .map(|d| d.summary.subject.clone())
            .unwrap_or_default();
        let sender_email = self
            .selected_detail
            .as_ref()
            .map(|d| d.summary.from_addr.clone())
            .unwrap_or_default();

        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let menu_w = 192.0_f32;
        let item_count = 3
            + usize::from(has_sel) * 2
            + usize::from(link_href.is_some());
        let menu_h = (item_count as f32) * 32.0 + 14.0;
        let raw_x: f32 = menu.position.x.into();
        let raw_y: f32 = menu.position.y.into();
        let left = raw_x.clamp(8.0, (vp_w - menu_w - 8.0).max(8.0));
        let top = raw_y.clamp(8.0, (vp_h - menu_h - 8.0).max(8.0));
        let menu_bg = if is_dark { rgb(0x1E1E22) } else { rgb(0xFFFFFF) };

        div()
            .id("reader-ctx-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.reader_context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.reader_context_menu = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("reader-ctx-menu")
                    .occlude()
                    .keep_text_selection("reader-ctx-keep")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(menu_w))
                    .p(px(5.0))
                    .rounded(px(10.0))
                    .bg(menu_bg)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .when(has_sel, |el| {
                        let sel_copy = selected_text.clone();
                        el.child(
                            div()
                                .id("ctx-copy-sel")
                                .h(px(30.0))
                                .px(px(9.0))
                                .rounded(px(6.0))
                                .hover(|st| st.bg(p.bg_hover))
                                .active(|st| st.bg(p.bg_selected))
                                .flex()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(lucide_icon(IconName::Copy, 13.0, p.accent_green))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text_primary)
                                                .child(s.copy_selection),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(p.text_muted)
                                        .child("Ctrl+C"),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reader_context_menu = None;
                                    this.copy_text_to_clipboard(
                                        sel_copy.clone(),
                                        if zh { "已复制选中内容" } else { "Copied selection" },
                                        cx,
                                    );
                                    cx.notify();
                                })),
                        )
                    })
                    .when_some(link_href, |el, href| {
                        el.child(
                            div()
                                .id("ctx-copy-link")
                                .h(px(30.0))
                                .px(px(9.0))
                                .rounded(px(6.0))
                                .hover(|st| st.bg(p.bg_hover))
                                .active(|st| st.bg(p.bg_selected))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .child(lucide_icon(IconName::Link, 13.0, p.accent_blue))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(p.text_primary)
                                        .child(s.copy_link),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reader_context_menu = None;
                                    this.copy_text_to_clipboard(
                                        href.clone(),
                                        if zh { "已复制链接地址" } else { "Link URL copied" },
                                        cx,
                                    );
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("ctx-copy-body")
                            .h(px(30.0))
                            .px(px(9.0))
                            .rounded(px(6.0))
                            .hover(|st| st.bg(p.bg_hover))
                            .active(|st| st.bg(p.bg_selected))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .child(lucide_icon(IconName::FileText, 13.0, p.text_secondary))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.text_primary)
                                    .child(s.copy_body),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reader_context_menu = None;
                                if let Some(full) = this.current_reader_full_text() {
                                    this.copy_text_to_clipboard(
                                        full,
                                        if zh { "已复制邮件正文" } else { "Copied message body" },
                                        cx,
                                    );
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("ctx-copy-subj")
                            .h(px(30.0))
                            .px(px(9.0))
                            .rounded(px(6.0))
                            .hover(|st| st.bg(p.bg_hover))
                            .active(|st| st.bg(p.bg_selected))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .child(lucide_icon(IconName::Mail, 13.0, p.text_secondary))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.text_primary)
                                    .child(s.copy_subject),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reader_context_menu = None;
                                this.copy_text_to_clipboard(
                                    subject_text.clone(),
                                    if zh { "已复制邮件主题" } else { "Copied subject" },
                                    cx,
                                );
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("ctx-copy-sender")
                            .h(px(30.0))
                            .px(px(9.0))
                            .rounded(px(6.0))
                            .hover(|st| st.bg(p.bg_hover))
                            .active(|st| st.bg(p.bg_selected))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .child(lucide_icon(IconName::User, 13.0, p.text_secondary))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.text_primary)
                                    .child(s.copy_sender),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reader_context_menu = None;
                                this.copy_text_to_clipboard(
                                    sender_email.clone(),
                                    if zh { "已复制发件人邮箱" } else { "Copied sender email" },
                                    cx,
                                );
                                cx.notify();
                            })),
                    )
                    .when(has_sel, |el| {
                        el.child(
                            div()
                                .id("ctx-clear-sel")
                                .h(px(30.0))
                                .px(px(9.0))
                                .rounded(px(6.0))
                                .hover(|st| st.bg(p.bg_hover))
                                .active(|st| st.bg(p.bg_selected))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .child(lucide_icon(IconName::X, 13.0, p.text_muted))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(p.text_secondary)
                                        .child(s.clear_selection),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    TextSelection::clear(window, cx);
                                    this.reader_context_menu = None;
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }

    fn render_flat_switch(id: &'static str, checked: bool, p: Palette) -> Stateful<Div> {
        div()
            .id(id)
            .w(px(38.0))
            .h(px(22.0))
            .px(px(3.0))
            .rounded(px(999.0))
            .bg(if checked { p.accent_green } else { p.bg_selected })
            .flex()
            .items_center()
            .justify_end()
            .when(!checked, |el| el.justify_start())
            .cursor_pointer()
            .child(
                div()
                    .size(px(16.0))
                    .rounded(px(999.0))
                    .bg(rgb(0xFFFFFF)),
            )
    }

    fn mail_count_on(&self, date: chrono::NaiveDate) -> usize {
        self.daily_mail_counts.get(&date).map_or(0, |day| day.total)
    }

    fn render_heatmap_grid(
        &self,
        start: chrono::NaiveDate,
        today: chrono::NaiveDate,
        weeks: usize,
        heat_color: impl Fn(usize) -> Rgba,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        use chrono::Days;
        const CELL: f32 = 12.0;
        const STRIDE: f32 = 15.0;

        let origin = Rc::new(Cell::new(point(px(0.0), px(0.0))));
        let paint_origin = origin.clone();
        let colors: Vec<_> = (0..weeks * 7)
            .map_while(|index| {
                let date = start + Days::new(index as u64);
                (date <= today).then(|| heat_color(self.mail_count_on(date)))
            })
            .collect();

        div()
            .id("heatmap-grid")
            .w(px(weeks as f32 * STRIDE - (STRIDE - CELL)))
            .h(px(7.0 * STRIDE - (STRIDE - CELL)))
            .child(
                canvas(
                    move |bounds, _, _| paint_origin.set(bounds.origin),
                    move |bounds, _, window, _| {
                        for (index, color) in colors.into_iter().enumerate() {
                            let cell_origin = bounds.origin
                                + point(px((index / 7) as f32 * STRIDE), px((index % 7) as f32 * STRIDE));
                            window.paint_quad(fill(Bounds::new(cell_origin, size(px(CELL), px(CELL))), color)
                                .corner_radii(Corners::all(px(2.5))));
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let local = event.position - origin.get();
                let x: f32 = local.x.into();
                let y: f32 = local.y.into();
                let index = (x / STRIDE) as u64 * 7 + (y / STRIDE) as u64;
                let date = start + Days::new(index);
                let hit = x >= 0.0 && y >= 0.0 && x % STRIDE < CELL && y % STRIDE < CELL && date <= today;
                let hovered = hit.then_some(date);
                if this.heatmap_hovered != hovered {
                    this.heatmap_hovered = hovered;
                    cx.notify();
                } else if hovered.is_some() {
                    if this.settings.low_performance_mode {
                        this.request_pointer_frame(cx);
                    } else {
                        cx.notify();
                    }
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.heatmap_hovered.take().is_some() {
                    cx.notify();
                }
            }))
    }

    fn render_heatmap_tooltip(
        &self,
        date: chrono::NaiveDate,
        p: Palette,
        window: &Window,
    ) -> impl IntoElement {
        let zh = self.settings.locale == Locale::ZhCn;
        let day = self.daily_mail_counts.get(&date);
        let total = day.map_or(0, |day| day.total);
        let date = date.format("%Y-%m-%d");
        let summary = if zh {
            format!("{date} · 共 {total} 条邮件")
        } else {
            format!("{date} · {total} {}", if total == 1 { "email" } else { "emails" })
        };
        let mut rows: Vec<_> = self
            .accounts
            .iter()
            .map(|account| {
                let count = day
                    .and_then(|day| day.by_account.get(&account.id))
                    .copied()
                    .unwrap_or(0);
                (account.email.as_str(), count)
            })
            .collect();
        rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        rows.truncate(5);

        let width = px(340.0);
        let height = px(37.0 + 22.0 * rows.len().max(1) as f32);
        let gap = px(14.0);
        let margin = px(8.0);
        let mouse = window.mouse_position();
        let viewport = window.viewport_size();
        let x = if mouse.x + gap + width + margin <= viewport.width {
            mouse.x + gap
        } else {
            (mouse.x - gap - width).max(margin)
        };
        let y = if mouse.y + gap + height + margin <= viewport.height {
            mouse.y + gap
        } else {
            (mouse.y - gap - height).max(margin)
        };

        div()
            .absolute()
            .left(x)
            .top(y)
            .w(width)
            .px(px(12.0))
            .py(px(9.0))
            .rounded(px(9.0))
            .bg(p.bg_surface)
            .shadow_md()
            .text_size(px(12.0))
            .child(
                div()
                    .h(px(19.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(summary),
            )
            .when(rows.is_empty(), |el| {
                el.child(div().h(px(22.0)).text_color(p.text_muted).child(
                    if zh { "暂无邮箱账号" } else { "No mail accounts" },
                ))
            })
            .children(rows.into_iter().map(|(email, count)| {
                div()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(div().min_w_0().truncate().child(email.to_owned()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(p.text_secondary)
                            .child(if zh {
                                format!("当日 {count} 条邮件")
                            } else {
                                format!("{count} {}", if count == 1 { "email" } else { "emails" })
                            }),
                    )
            }))
    }

    fn update_auto_start(&mut self, enabled: bool, silent: bool, cx: &mut Context<Self>) {
        let previous = &self.settings;
        let enabled_changed = enabled != previous.auto_start_enabled;
        let mode_changed = silent != previous.auto_start_silent;
        if !enabled_changed && !mode_changed {
            return;
        }
        let registry_changed = enabled_changed || enabled;
        let mut settings = previous.clone();
        settings.auto_start_enabled = enabled;
        settings.auto_start_silent = silent;
        let result = (|| {
            if registry_changed {
                platform_windows::set_auto_start_enabled(enabled, silent)?;
            }
            if let Err(error) = self.db.save_settings(&settings) {
                if registry_changed {
                    platform_windows::set_auto_start_enabled(
                        previous.auto_start_enabled,
                        previous.auto_start_silent,
                    )?;
                }
                return Err(error);
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.settings = settings,
            Err(error) => {
                let label = if self.settings.locale == Locale::ZhCn {
                    "开机自启设置失败"
                } else {
                    "Could not update startup settings"
                };
                self.show_toast(false, format!("{label}: {error}"), cx);
            }
        }
        cx.notify();
    }

    fn render_auto_start_mode(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let s = strings(self.settings.locale);
        let silent = self.settings.auto_start_silent;
        let selected = if silent { s.startup_silent } else { s.startup_normal };
        let app = cx.entity().downgrade();
        Button::new("startup-mode")
            .small()
            .label(selected)
            .child(lucide_icon(IconName::ChevronDown, 12.0, p.text_secondary))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                [(false, s.startup_normal), (true, s.startup_silent)]
                    .into_iter()
                    .fold(menu, |menu, (mode, label)| {
                        let app = app.clone();
                        menu.item(
                            PopupMenuItem::new(label)
                                .checked(mode == silent)
                                .on_click(move |_, _, cx| {
                                    let _ = app.update(cx, |this, cx| {
                                        this.update_auto_start(this.settings.auto_start_enabled, mode, cx);
                                    });
                                }),
                        )
                    })
            })
    }

    /// Streamlined modern settings: GitHub-style mail heatmap & stats, Account Manager entry,
    /// core runtime preferences, and persistent storage maintenance.
    fn render_settings(&self, p: Palette, is_dark: bool, cx: &mut Context<Self>) -> impl IntoElement {
        use chrono::{Datelike, Duration as ChronoDuration, Local};

        let s = strings(self.settings.locale);
        let zh = self.settings.locale == Locale::ZhCn;
        let settings_scrollbar = self.settings_scroll.render_thin_scrollbar(is_dark);
        #[cfg(windows)]
        let update_settings = Some(self.render_update_settings(p, zh, cx));
        #[cfg(not(windows))]
        let update_settings = None::<Div>;

        let today = Local::now().date_naive();
        let today_count = self.mail_count_on(today);
        let week_count: usize = (0..7)
            .map(|d| {
                let day = today - ChronoDuration::days(d);
                self.mail_count_on(day)
            })
            .sum();
        let enabled_accounts = self.accounts.iter().filter(|a| a.enabled).count();

        // Build 34-week GitHub-style contribution grid (Mon..Sun rows, newest week on right)
        const HEATMAP_WEEKS: usize = 34;
        let days_since_monday = today.weekday().num_days_from_monday() as i64;
        let current_week_monday = today - ChronoDuration::days(days_since_monday);
        let start_monday = current_week_monday - ChronoDuration::weeks((HEATMAP_WEEKS - 1) as i64);

        let heat_color = |count: usize| -> Rgba {
            match (count, is_dark) {
                (0, _) => p.bg_field,
                (1..=2, false) => rgb(0xC6EED8),
                (3..=6, false) => rgb(0x7AD8A8),
                (7..=14, false) => rgb(0x34B577),
                (_, false) => rgb(0x168A5B),
                (1..=2, true) => rgb(0x133A29),
                (3..=6, true) => rgb(0x195B3D),
                (7..=14, true) => rgb(0x1F8554),
                (_, true) => rgb(0x22B573),
            }
        };

        let month_label = |m: u32| -> &'static str {
            if zh {
                match m {
                    1 => "1月", 2 => "2月", 3 => "3月", 4 => "4月",
                    5 => "5月", 6 => "6月", 7 => "7月", 8 => "8月",
                    9 => "9月", 10 => "10月", 11 => "11月", _ => "12月",
                }
            } else {
                match m {
                    1 => "Jan", 2 => "Feb", 3 => "Mar", 4 => "Apr",
                    5 => "May", 6 => "Jun", 7 => "Jul", 8 => "Aug",
                    9 => "Sep", 10 => "Oct", 11 => "Nov", _ => "Dec",
                }
            }
        };

        let today_summary = if zh {
            format!("{} · 今日收到 {} 封邮件", today.format("%Y-%m-%d"), today_count)
        } else {
            format!("{} · {today_count} today", today.format("%Y-%m-%d"))
        };

        let interval_options: [(u64, &str); 4] = if zh {
            [(15, "15秒"), (30, "30秒"), (60, "60秒"), (180, "3分钟")]
        } else {
            [(15, "15s"), (30, "30s"), (60, "60s"), (180, "3m")]
        };
        let active_secs = self.settings.default_poll_interval_secs;

        let metric_card = |label: &'static str, value: String, sub: Option<String>| {
            div()
                .flex_1()
                .min_w_0()
                .px(px(14.0))
                .py(px(12.0))
                .rounded(px(10.0))
                .bg(p.bg_subtle)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.text_muted)
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(20.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(value),
                        )
                        .when_some(sub, |el, s_txt| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.text_muted)
                                    .child(s_txt),
                            )
                        }),
                )
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .relative()
            .bg(p.bg_surface)
            .rounded(px(12.0))
            .overflow_hidden()
            .child(
                div()
                    .id("settings-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll.handle)
                    .child(
                        div()
                            .w_full()
                            .min_h_full()
                            .px(px(36.0))
                            .py(px(28.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .on_scroll(cx.listener(|this, event, _, cx| {
                                this.scroll_wheel(ScrollPane::Settings, event, cx);
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(660.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(18.0))
                                    // Top Header + Manage Accounts CTA
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(20.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.text_primary)
                                                    .child(s.settings_title),
                                            )
                                            .child(
                                                div()
                                                    .id("btn-open-accounts-mgr")
                                                    .px(px(12.0))
                                                    .py(px(7.0))
                                                    .rounded(px(8.0))
                                                    .bg(p.bg_subtle)
                                                    .hover(|st| st.bg(p.bg_hover))
                                                    .active(|st| st.bg(p.bg_selected))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .cursor_pointer()
                                                    .child(lucide_icon(IconName::Mail, 14.0, p.text_secondary))
                                                    .child(
                                                        div()
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_primary)
                                                            .child(if zh { "管理账号" } else { "Manage Accounts" }),
                                                    )
                                                    .child(
                                                        div()
                                                            .px(px(6.0))
                                                            .py(px(1.5))
                                                            .rounded(px(999.0))
                                                            .bg(p.bg_field)
                                                            .text_size(px(11.0))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_secondary)
                                                            .child(self.accounts.len().to_string()),
                                                    )
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.show_accounts_dialog = true;
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                    .children(update_settings)
                                    // Section 1: KPI Metrics Strip
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(10.0))
                                            .child(metric_card(
                                                if zh { "已连接账号" } else { "Accounts" },
                                                self.accounts.len().to_string(),
                                                Some(if zh {
                                                    format!("{enabled_accounts} 启用")
                                                } else {
                                                    format!("{enabled_accounts} active")
                                                }),
                                            ))
                                            .child(metric_card(
                                                if zh { "今日收件" } else { "Today" },
                                                today_count.to_string(),
                                                None,
                                            ))
                                            .child(metric_card(
                                                if zh { "近 7 天" } else { "Last 7d" },
                                                week_count.to_string(),
                                                None,
                                            ))
                                            .child(metric_card(
                                                if zh { "全部邮件" } else { "Total Mail" },
                                                self.counts.3.to_string(),
                                                None,
                                            )),
                                    )
                                    // Section 2: GitHub-Style Mail Activity Heatmap
                                    .child(
                                        div()
                                            .p(px(16.0))
                                            .rounded(px(12.0))
                                            .bg(p.bg_subtle)
                                            .flex()
                                            .flex_col()
                                            .gap(px(10.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_primary)
                                                            .child(if zh { "收件热力图" } else { "Mail Activity" }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(p.text_muted)
                                                            .child(today_summary),
                                                    ),
                                            )
                                            // Month headers row
                                            .child(
                                                div()
                                                    .pl(px(24.0))
                                                    .flex()
                                                    .gap(px(3.0))
                                                    .children((0..HEATMAP_WEEKS).map(|w| {
                                                        let week_start = start_monday + ChronoDuration::weeks(w as i64);
                                                        let prev_week_start = start_monday + ChronoDuration::weeks(w as i64 - 1);
                                                        let show_month = w == 0 || week_start.month() != prev_week_start.month();
                                                        div()
                                                            .w(px(12.0))
                                                            .h(px(14.0))
                                                            .text_size(px(10.0))
                                                            .text_color(p.text_muted)
                                                            .whitespace_nowrap()
                                                            .child(if show_month {
                                                                month_label(week_start.month())
                                                            } else {
                                                                ""
                                                            })
                                                    })),
                                            )
                                            // Heatmap grid: weekday labels + 34 week columns
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .w(px(18.0))
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(3.0))
                                                            .children((0..7).map(|r| {
                                                                let lbl = match (r, zh) {
                                                                    (0, true) => "一",
                                                                    (2, true) => "三",
                                                                    (4, true) => "五",
                                                                    (0, false) => "M",
                                                                    (2, false) => "W",
                                                                    (4, false) => "F",
                                                                    _ => "",
                                                                };
                                                                div()
                                                                    .h(px(12.0))
                                                                    .flex()
                                                                    .items_center()
                                                                    .text_size(px(9.5))
                                                                    .text_color(p.text_muted)
                                                                    .child(lbl)
                                                            })),
                                                    )
                                                    .child(
                                                        self.render_heatmap_grid(
                                                            start_monday, today, HEATMAP_WEEKS, heat_color, cx,
                                                        ),
                                                    ),
                                            )
                                            // Legend row
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_end()
                                                    .gap(px(4.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .text_color(p.text_muted)
                                                            .mr(px(2.0))
                                                            .child(if zh { "少" } else { "Less" }),
                                                    )
                                                    .children([0usize, 1, 4, 10, 16].into_iter().map(|lvl| {
                                                        div()
                                                            .size(px(10.0))
                                                            .rounded(px(2.0))
                                                            .bg(heat_color(lvl))
                                                    }))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .text_color(p.text_muted)
                                                            .ml(px(2.0))
                                                            .child(if zh { "多" } else { "More" }),
                                                    ),
                                            ),
                                    )
                                    // Section 3: Compact Preferences
                                    .child(
                                        div()
                                            .px(px(16.0))
                                            .py(px(12.0))
                                            .rounded(px(12.0))
                                            .bg(p.bg_subtle)
                                            .flex()
                                            .flex_col()
                                            .gap(px(12.0))
                                            // Poll fallback interval
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_primary)
                                                            .child(if zh { "轮询保底频率" } else { "Fallback Sync Interval" }),
                                                    )
                                                    .child(
                                                        div()
                                                            .p(px(2.5))
                                                            .rounded(px(7.0))
                                                            .bg(p.bg_field)
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(2.0))
                                                            .children(interval_options.into_iter().enumerate().map(|(ii, (secs, label))| {
                                                                let active = active_secs == secs;
                                                                div()
                                                                    .id(SharedString::from(format!("set-poll-{ii}")))
                                                                    .px(px(9.0))
                                                                    .py(px(4.0))
                                                                    .rounded(px(5.0))
                                                                    .bg(if active { p.bg_surface } else { rgba(0x00000000) })
                                                                    .hover(|st| st.bg(if active { p.bg_surface } else { p.bg_hover }))
                                                                    .text_color(if active { p.text_primary } else { p.text_secondary })
                                                                    .text_size(px(11.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .cursor_pointer()
                                                                    .child(label)
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        this.settings.default_poll_interval_secs = secs;
                                                                        let _ = this.db.save_settings(&this.settings);
                                                                        this.sync_manager.set_poll_interval_secs(secs);
                                                                        cx.notify();
                                                                    }))
                                                            })),
                                                    ),
                                            )
                                            // Auto-start
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_primary)
                                                            .child(s.auto_start_label),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(10.0))
                                                            .child(self.render_auto_start_mode(p, cx))
                                                            .child(
                                                                Self::render_flat_switch(
                                                                    "toggle-autostart",
                                                                    self.settings.auto_start_enabled,
                                                                    p,
                                                                )
                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                    this.update_auto_start(
                                                                        !this.settings.auto_start_enabled,
                                                                        this.settings.auto_start_silent,
                                                                        cx,
                                                                    );
                                                                })),
                                                            ),
                                                    ),
                                            )
                                            // Tray on close
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_primary)
                                                            .child(s.tray_on_close_label),
                                                    )
                                                    .child(
                                                        Self::render_flat_switch(
                                                            "toggle-tray-close",
                                                            self.settings.minimize_to_tray_on_close,
                                                            p,
                                                        )
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            let next = !this.settings.minimize_to_tray_on_close;
                                                            this.settings.minimize_to_tray_on_close = next;
                                                            this.minimize_to_tray_flag.store(next, Ordering::Relaxed);
                                                            let _ = this.db.save_settings(&this.settings);
                                                            cx.notify();
                                                        })),
                                                    ),
                                            )
                                            // Low performance mode (OFF by default -> uncapped native FPS; ON -> frame rate caps & low-end optimizations)
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(2.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.0))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .child(s.low_perf_mode_label),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(p.text_muted)
                                                                    .child(s.low_perf_mode_desc),
                                                            ),
                                                    )
                                                    .child(
                                                        Self::render_flat_switch(
                                                            "toggle-low-perf-mode",
                                                            self.settings.low_performance_mode,
                                                            p,
                                                        )
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.set_low_performance_mode(
                                                                !this.settings.low_performance_mode,
                                                                cx,
                                                            );
                                                        })),
                                                    ),
                                            ),
                                    )
                                    // Section 3.4: Desktop Notification Card (Independent from Windows Toast)
                                    .child({
                                        let card_on = self.settings.desktop_notification_enabled;
                                        let card_sound_on =
                                            self.settings.desktop_notification_sound_enabled;
                                        div()
                                            .px(px(16.0))
                                            .py(px(14.0))
                                            .rounded(px(12.0))
                                            .bg(p.bg_subtle)
                                            .flex()
                                            .flex_col()
                                            .gap(px(12.0))
                                            // Row 1: Main toggle + Preview button
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(2.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.0))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .child(if zh {
                                                                        "桌面通知卡片"
                                                                    } else {
                                                                        "Desktop Notification Card"
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(p.text_muted)
                                                                    .child(if zh {
                                                                        "忽略系统免打扰与通知权限，收到邮件时在右下角弹出（独立于系统 Toast，自动避让全屏应用）"
                                                                    } else {
                                                                        "Pops up in bottom-right ignoring system DND & limits (independent of Windows Toast, yields to fullscreen apps)"
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .flex_shrink_0()
                                                            .child(
                                                                div()
                                                                    .id("btn-preview-desktop-notif")
                                                                    .px(px(9.0))
                                                                    .py(px(4.0))
                                                                    .rounded(px(6.0))
                                                                    .bg(p.bg_field)
                                                                    .hover(|st| st.bg(p.bg_hover))
                                                                    .active(|st| st.bg(p.bg_selected))
                                                                    .text_size(px(11.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .cursor_pointer()
                                                                    .child(if zh { "预览" } else { "Preview" })
                                                                    .on_click(cx.listener(
                                                                        |this, _, _, cx| {
                                                                            this.preview_desktop_notification_card(cx);
                                                                        },
                                                                    )),
                                                            )
                                                            .child(
                                                                Self::render_flat_switch(
                                                                    "toggle-desktop-notif",
                                                                    card_on,
                                                                    p,
                                                                )
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        let next = !this
                                                                            .settings
                                                                            .desktop_notification_enabled;
                                                                        this.settings
                                                                            .desktop_notification_enabled =
                                                                            next;
                                                                        let _ = this
                                                                            .db
                                                                            .save_settings(
                                                                                &this.settings,
                                                                            );
                                                                        if !next {
                                                                            this.close_all_desktop_notifications(cx);
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                            ),
                                                    ),
                                            )
                                            // Row 2: Shared notification sound toggle for Desktop Card
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .opacity(if card_on { 1.0 } else { 0.45 })
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(2.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .child(if zh {
                                                                        "桌面通知播放提示音"
                                                                    } else {
                                                                        "Play Alert Sound with Card"
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(p.text_muted)
                                                                    .child(if zh {
                                                                        "与系统 Toast 共用下方已选的新邮件提示音与音量"
                                                                    } else {
                                                                        "Shares the selected alert sound & volume below with Windows Toast"
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        Self::render_flat_switch(
                                                            "toggle-desktop-notif-sound",
                                                            card_sound_on,
                                                            p,
                                                        )
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            let next = !this
                                                                .settings
                                                                .desktop_notification_sound_enabled;
                                                            this.settings
                                                                .desktop_notification_sound_enabled =
                                                                next;
                                                            let _ = this
                                                                .db
                                                                .save_settings(&this.settings);
                                                            cx.notify();
                                                        })),
                                                    ),
                                            )
                                    })
                                    // Section 3.5: Global New Mail Notification Sound
                                    .child({
                                        let sound_on = self.settings.notification_sound_enabled;
                                        let cur_vol = self.settings.notification_sound_volume.min(100);
                                        let cur_sound_id = self.settings.notification_sound_id.clone();
                                        div()
                                            .px(px(16.0))
                                            .py(px(14.0))
                                            .rounded(px(12.0))
                                            .bg(p.bg_subtle)
                                            .flex()
                                            .flex_col()
                                            .gap(px(12.0))
                                            // Header row: toggle + preview button
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(2.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.0))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .child(if zh {
                                                                        "全局新邮件提示音"
                                                                    } else {
                                                                        "New Mail Alert Sound"
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(p.text_muted)
                                                                    .child(if zh {
                                                                        "程序在前台或后台托盘运行时收到新邮件均会自动播放"
                                                                    } else {
                                                                        "Plays in foreground or system tray whenever new mail arrives"
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .child(
                                                                div()
                                                                    .id("btn-preview-sound")
                                                                    .px(px(9.0))
                                                                    .py(px(4.0))
                                                                    .rounded(px(6.0))
                                                                    .bg(p.bg_field)
                                                                    .hover(|st| st.bg(p.bg_hover))
                                                                    .active(|st| st.bg(p.bg_selected))
                                                                    .text_size(px(11.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .cursor_pointer()
                                                                    .child(if zh { "试听" } else { "Preview" })
                                                                    .on_click(cx.listener(|this, _, _, _| {
                                                                        let vol = this.settings.notification_sound_volume.max(10);
                                                                        platform_windows::play_notification_sound(
                                                                            &this.settings.notification_sound_id,
                                                                            vol,
                                                                        );
                                                                    })),
                                                            )
                                                            .child(
                                                                Self::render_flat_switch(
                                                                    "toggle-notif-sound",
                                                                    sound_on,
                                                                    p,
                                                                )
                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                    let next = !this.settings.notification_sound_enabled;
                                                                    this.settings.notification_sound_enabled = next;
                                                                    let _ = this.db.save_settings(&this.settings);
                                                                    if next && this.settings.notification_sound_volume > 0 {
                                                                        platform_windows::play_notification_sound(
                                                                            &this.settings.notification_sound_id,
                                                                            this.settings.notification_sound_volume,
                                                                        );
                                                                    }
                                                                    cx.notify();
                                                                })),
                                                            ),
                                                    ),
                                            )
                                            // Official platform sound selector
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .gap(px(6.0))
                                                    .opacity(if sound_on { 1.0 } else { 0.45 })
                                                    .children(
                                                        platform_windows::NOTIFICATION_SOUNDS
                                                            .iter()
                                                            .enumerate()
                                                            .map(|(si, preset)| {
                                                                let active = cur_sound_id == preset.id;
                                                                let pid = preset.id;
                                                                div()
                                                                    .id(SharedString::from(format!("sound-preset-{si}")))
                                                                    .px(px(10.0))
                                                                    .py(px(5.0))
                                                                    .rounded(px(7.0))
                                                                    .bg(if active {
                                                                        p.accent_green_soft
                                                                    } else {
                                                                        p.bg_field
                                                                    })
                                                                    .hover(|st| {
                                                                        st.bg(if active {
                                                                            p.accent_green_soft
                                                                        } else {
                                                                            p.bg_hover
                                                                        })
                                                                    })
                                                                    .text_size(px(11.5))
                                                                    .font_weight(if active {
                                                                        FontWeight::MEDIUM
                                                                    } else {
                                                                        FontWeight::NORMAL
                                                                    })
                                                                    .text_color(if active {
                                                                        p.accent_green
                                                                    } else {
                                                                        p.text_secondary
                                                                    })
                                                                    .cursor_pointer()
                                                                    .child(if zh {
                                                                        preset.label_zh
                                                                    } else {
                                                                        preset.label_en
                                                                    })
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        this.settings.notification_sound_id =
                                                                            pid.to_string();
                                                                        let _ = this.db.save_settings(&this.settings);
                                                                        let vol = this
                                                                            .settings
                                                                            .notification_sound_volume
                                                                            .max(10);
                                                                        platform_windows::play_notification_sound(
                                                                            pid, vol,
                                                                        );
                                                                        cx.notify();
                                                                    }))
                                                            }),
                                                    ),
                                            )
                                            // Volume bar (0% - 100%, 10% increments + fine -/+ buttons)
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .opacity(if sound_on { 1.0 } else { 0.45 })
                                                    .child(
                                                        div()
                                                            .text_size(px(12.0))
                                                            .text_color(p.text_secondary)
                                                            .child(if zh { "提示音量" } else { "Volume" }),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .child(
                                                                div()
                                                                    .id("btn-vol-down")
                                                                    .size(px(24.0))
                                                                    .rounded(px(6.0))
                                                                    .bg(p.bg_field)
                                                                    .hover(|st| st.bg(p.bg_hover))
                                                                    .active(|st| st.bg(p.bg_selected))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .text_size(px(13.0))
                                                                    .text_color(p.text_primary)
                                                                    .cursor_pointer()
                                                                    .child("−")
                                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                                        let next = this
                                                                            .settings
                                                                            .notification_sound_volume
                                                                            .saturating_sub(10);
                                                                        this.settings.notification_sound_volume = next;
                                                                        let _ = this.db.save_settings(&this.settings);
                                                                        if next > 0 {
                                                                            platform_windows::play_notification_sound(
                                                                                &this.settings.notification_sound_id,
                                                                                next,
                                                                            );
                                                                        }
                                                                        cx.notify();
                                                                    })),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(3.0))
                                                                    .children((1u8..=10u8).map(|step| {
                                                                        let pct = step * 10;
                                                                        let filled = cur_vol >= pct;
                                                                        div()
                                                                            .id(SharedString::from(format!(
                                                                                "vol-step-{pct}"
                                                                            )))
                                                                            .w(px(16.0))
                                                                            .h(px(10.0))
                                                                            .rounded(px(3.0))
                                                                            .bg(if filled {
                                                                                p.accent_green
                                                                            } else {
                                                                                p.bg_field
                                                                            })
                                                                            .hover(|st| {
                                                                                st.bg(if filled {
                                                                                    p.accent_green_hover
                                                                                } else {
                                                                                    p.bg_hover
                                                                                })
                                                                            })
                                                                            .cursor_pointer()
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    this.settings
                                                                                        .notification_sound_volume =
                                                                                        pct;
                                                                                    let _ = this
                                                                                        .db
                                                                                        .save_settings(&this.settings);
                                                                                    platform_windows::play_notification_sound(
                                                                                        &this.settings.notification_sound_id,
                                                                                        pct,
                                                                                    );
                                                                                    cx.notify();
                                                                                },
                                                                            ))
                                                                    })),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id("btn-vol-up")
                                                                    .size(px(24.0))
                                                                    .rounded(px(6.0))
                                                                    .bg(p.bg_field)
                                                                    .hover(|st| st.bg(p.bg_hover))
                                                                    .active(|st| st.bg(p.bg_selected))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .text_size(px(13.0))
                                                                    .text_color(p.text_primary)
                                                                    .cursor_pointer()
                                                                    .child("+")
                                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                                        let next = (this
                                                                            .settings
                                                                            .notification_sound_volume
                                                                            + 10)
                                                                            .min(100);
                                                                        this.settings.notification_sound_volume = next;
                                                                        let _ = this.db.save_settings(&this.settings);
                                                                        platform_windows::play_notification_sound(
                                                                            &this.settings.notification_sound_id,
                                                                            next,
                                                                        );
                                                                        cx.notify();
                                                                    })),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w(px(36.0))
                                                                    .text_size(px(11.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_secondary)
                                                                    .child(format!("{cur_vol}%")),
                                                            ),
                                                    ),
                                            )
                                    })
                                    // Section 4: Compact Data & Maintenance
                                    .child(
                                        div()
                                            .px(px(16.0))
                                            .py(px(12.0))
                                            .rounded(px(12.0))
                                            .bg(p.bg_subtle)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .flex_wrap()
                                            .gap(px(12.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.0))
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text_primary)
                                                            .truncate()
                                                            .child(format!("{}", self.data_dir.display())),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(p.text_muted)
                                                            .child(if zh {
                                                                format!("本地数据库 {}", format_bytes(self.db.db_size_bytes()))
                                                            } else {
                                                                format!("Local DB {}", format_bytes(self.db.db_size_bytes()))
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .flex_shrink_0()
                                                    .child(
                                                        div()
                                                            .id("btn-export-diag")
                                                            .px(px(10.0))
                                                            .py(px(6.0))
                                                            .rounded(px(7.0))
                                                            .bg(p.bg_field)
                                                            .hover(|st| st.bg(p.bg_hover))
                                                            .active(|st| st.bg(p.bg_selected))
                                                            .text_color(p.text_primary)
                                                            .text_size(px(11.5))
                                                            .cursor_pointer()
                                                            .child(s.export_diagnostics)
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.export_redacted_diagnostics(cx);
                                                                cx.notify();
                                                            })),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("btn-clear-mail-cache")
                                                            .px(px(10.0))
                                                            .py(px(6.0))
                                                            .rounded(px(7.0))
                                                            .bg(p.bg_field)
                                                            .hover(|st| st.bg(p.bg_hover))
                                                            .active(|st| st.bg(p.bg_selected))
                                                            .text_color(p.text_primary)
                                                            .text_size(px(11.5))
                                                            .cursor_pointer()
                                                            .child(s.clear_mail_cache)
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.confirm_modal = Some(ConfirmModalKind::ClearMailCache);
                                                                this.confirm_checked = false;
                                                                cx.notify();
                                                            })),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("btn-reset-defaults")
                                                            .px(px(10.0))
                                                            .py(px(6.0))
                                                            .rounded(px(7.0))
                                                            .bg(p.danger_soft)
                                                            .hover(|st| st.bg(p.danger_soft))
                                                            .text_color(p.danger)
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .cursor_pointer()
                                                            .child(s.reset_defaults)
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.confirm_modal = Some(ConfirmModalKind::ResetToDefaults);
                                                                this.confirm_checked = false;
                                                                cx.notify();
                                                            })),
                                                    ),
                                            ),
                                    ),
                            ),
                    ),
            )
            .when_some(settings_scrollbar, |el, bar| el.child(bar))
    }

    /// Dedicated large scrollable Account Manager modal (scales smoothly to 99+ accounts).
    fn render_accounts_dialog(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let s = strings(self.settings.locale);
        let zh = self.settings.locale == Locale::ZhCn;

        div()
            .id("accounts-modal-backdrop")
            .occlude()
            .absolute()
            .top(px(40.0))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(p.bg_modal_scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.show_accounts_dialog = false;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .id("accounts-modal-card")
                    .occlude()
                    .w_full()
                    .max_w(px(640.0))
                    .h_full()
                    .max_h(px(560.0))
                    .p(px(22.0))
                    .rounded(px(14.0))
                    .bg(p.bg_surface)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    // Header
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(if zh { "管理邮箱账号" } else { "Manage Accounts" }),
                                    )
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(1.5))
                                            .rounded(px(999.0))
                                            .bg(p.bg_field)
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text_secondary)
                                            .child(self.accounts.len().to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("accounts-modal-add")
                                            .px(px(12.0))
                                            .py(px(6.0))
                                            .rounded(px(7.0))
                                            .bg(p.accent_green)
                                            .hover(|st| st.bg(p.accent_green_hover))
                                            .active(|st| st.bg(p.accent_green_hover))
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .text_color(rgb(0xFFFFFF))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .cursor_pointer()
                                            .child(lucide_icon(IconName::Plus, 13.0, rgb(0xFFFFFF)))
                                            .child(s.add_account)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.show_add_dialog = true;
                                                this.dialog_status = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("close-accounts-modal")
                                            .size(px(28.0))
                                            .rounded(px(7.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(|st| st.bg(p.bg_hover))
                                            .active(|st| st.bg(p.bg_selected))
                                            .child(lucide_icon(IconName::X, 15.0, p.text_secondary))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.show_accounts_dialog = false;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    // Scrollable account list body
                    .child(
                        div()
                            .id("accounts-modal-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .when(self.accounts.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .p(px(28.0))
                                                .rounded(px(10.0))
                                                .bg(p.bg_subtle)
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(lucide_icon(IconName::Mail, 22.0, p.text_muted))
                                                .child(
                                                    div()
                                                        .text_size(px(13.0))
                                                        .text_color(p.text_muted)
                                                        .child(if zh {
                                                            "尚未连接任何邮箱账号，点击右上角「添加邮箱」开始。"
                                                        } else {
                                                            "No accounts connected yet. Click Add Account above."
                                                        }),
                                                ),
                                        )
                                    })
                                    .children(self.accounts.iter().enumerate().map(|(ai, acc)| {
                                        let aid_toggle = acc.id.clone();
                                        let aid_del = acc.id.clone();
                                        let enabled = acc.enabled;
                                        let cred_ref = acc.credential_ref.clone();
                                        div()
                                            .px(px(14.0))
                                            .py(px(11.0))
                                            .rounded(px(10.0))
                                            .bg(p.bg_subtle)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(10.0))
                                                    .min_w_0()
                                                    .child(sync_status_dot(&acc.sync_state, p))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .min_w_0()
                                                            .gap(px(2.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.0))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text_primary)
                                                                    .truncate()
                                                                    .child(acc.email.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(p.text_muted)
                                                                    .truncate()
                                                                    .child(format!(
                                                                        "{} · {}:{}",
                                                                        acc.provider.display_name(zh),
                                                                        acc.server.imap_host,
                                                                        acc.server.imap_port
                                                                    )),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .flex_shrink_0()
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!("acc-en-{ai}")))
                                                            .px(px(10.0))
                                                            .py(px(4.5))
                                                            .rounded(px(6.0))
                                                            .bg(if enabled { p.accent_green_soft } else { p.bg_field })
                                                            .text_color(if enabled { p.accent_green } else { p.text_muted })
                                                            .text_size(px(11.5))
                                                            .cursor_pointer()
                                                            .child(if enabled {
                                                                if zh { "已启用" } else { "Active" }
                                                            } else if zh {
                                                                "已停用"
                                                            } else {
                                                                "Paused"
                                                            })
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                let next_enabled = !enabled;
                                                                let _ = this.db.set_account_enabled(&aid_toggle, next_enabled);
                                                                this.reload_all();
                                                                if next_enabled {
                                                                    if let Some(acc) = this.accounts.iter().find(|a| a.id == aid_toggle).cloned() {
                                                                        this.sync_manager.spawn_account_actor(
                                                                            &this.rt,
                                                                            acc,
                                                                            this.db.clone(),
                                                                            this.creds.clone(),
                                                                        );
                                                                    }
                                                                } else {
                                                                    this.sync_manager.stop_account_actor(&aid_toggle);
                                                                }
                                                                cx.notify();
                                                            })),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!("acc-del-{ai}")))
                                                            .px(px(10.0))
                                                            .py(px(4.5))
                                                            .rounded(px(6.0))
                                                            .bg(p.danger_soft)
                                                            .text_color(p.danger)
                                                            .text_size(px(11.5))
                                                            .cursor_pointer()
                                                            .child(if zh { "删除" } else { "Remove" })
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                this.sync_manager.stop_account_actor(&aid_del);
                                                                let _ = this.creds.delete(&cred_ref);
                                                                if this.db.delete_account(&aid_del).is_ok() {
                                                                    let pins = &mut this.settings.pinned_sidebar_accounts;
                                                                    let count = pins.len();
                                                                    pins.retain(|id| id != &aid_del);
                                                                    if pins.len() != count {
                                                                        let _ = this.db.save_settings(&this.settings);
                                                                    }
                                                                }
                                                                this.selected_message_id = None;
                                                                this.clear_reader_detail();
                                                                this.reload_all();
                                                                this.show_toast(true, "已移除账号与本地凭据", cx);
                                                                cx.notify();
                                                            })),
                                                    ),
                                            )
                                    })),
                            ),
                    ),
            )
    }

    fn request_open_email_link(&mut self, raw_url: String, cx: &mut Context<Self>) {
        let trimmed = raw_url.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.link_safety_seq = self.link_safety_seq.wrapping_add(1);
        let req_id = self.link_safety_seq;
        self.link_safety_modal = Some(LinkSafetyModalState {
            request_id: req_id,
            url: trimmed.clone(),
            checking: true,
            report: None,
        });
        cx.notify();

        let runtime = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let report = match runtime.spawn(check_link_safety(trimmed)).await {
                Ok(report) => report,
                Err(_) => return,
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(modal) = this.link_safety_modal.as_mut() {
                    if modal.request_id == req_id {
                        modal.checking = false;
                        modal.report = Some(report);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Link security review modal: displays full URL, runs local + online safety checks,
    /// shows verdict & details, and asks the user to Cancel or Confirm opening in default browser.
    fn render_link_safety_modal(
        &self,
        modal: &LinkSafetyModalState,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let zh = self.settings.locale == Locale::ZhCn;
        let url_for_copy = modal.url.clone();
        let url_for_open = modal.url.clone();

        let (badge_bg, badge_fg, header_icon, status_title) = if modal.checking {
            (
                p.bg_subtle,
                p.accent_blue,
                IconName::Shield,
                if zh { "正在审查链接安全性…" } else { "Checking link safety…" },
            )
        } else if let Some(ref rep) = modal.report {
            match rep.level {
                LinkSafetyLevel::Safe => (
                    p.accent_green_soft,
                    p.accent_green,
                    IconName::ShieldCheck,
                    if zh { "安全审查通过" } else { "Link Looks Safe" },
                ),
                LinkSafetyLevel::Caution => (
                    p.warning_soft,
                    p.warning,
                    IconName::TriangleAlert,
                    if zh { "存在需要注意的风险" } else { "Proceed With Caution" },
                ),
                LinkSafetyLevel::Dangerous => (
                    p.danger_soft,
                    p.danger,
                    IconName::ShieldAlert,
                    if zh { "检测到高危安全风险" } else { "High Security Risk Detected" },
                ),
            }
        } else {
            (
                p.bg_subtle,
                p.text_secondary,
                IconName::Shield,
                if zh { "链接安全审查" } else { "Link Security Check" },
            )
        };

        let is_dangerous = modal
            .report
            .as_ref()
            .is_some_and(|r| r.level == LinkSafetyLevel::Dangerous);

        div()
            .id("link-safety-modal-backdrop")
            .occlude()
            .absolute()
            .top(px(40.0))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(p.bg_modal_scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.0))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.link_safety_modal = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .id("link-safety-modal-card")
                    .occlude()
                    .w_full()
                    .max_w(px(520.0))
                    .p(px(22.0))
                    .rounded(px(14.0))
                    .bg(p.bg_surface)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    // Header
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(
                                        div()
                                            .size(px(28.0))
                                            .rounded(px(8.0))
                                            .bg(badge_bg)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(lucide_icon(header_icon, 15.0, badge_fg)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(if zh { "外部链接安全审查" } else { "External Link Security Check" }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("link-safety-close-btn")
                                    .size(px(26.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(lucide_icon(IconName::X, 14.0, p.text_secondary))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.link_safety_modal = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    // Full URL box
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text_muted)
                                            .child(if zh { "完整目标链接" } else { "Full Destination URL" }),
                                    )
                                    .child(
                                        div()
                                            .id("link-safety-copy-btn")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(6.0))
                                            .bg(p.bg_subtle)
                                            .hover(|st| st.bg(p.bg_hover))
                                            .text_size(px(11.0))
                                            .text_color(p.text_secondary)
                                            .cursor_pointer()
                                            .child(if zh { "复制链接" } else { "Copy URL" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    url_for_copy.clone(),
                                                ));
                                                this.show_toast(
                                                    true,
                                                    if zh { "已复制完整链接" } else { "URL copied" },
                                                    cx,
                                                );
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .max_h(px(108.0))
                                    .overflow_hidden()
                                    .p(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(p.bg_subtle)
                                    .text_size(px(12.0))
                                    .line_height(px(18.0))
                                    .text_color(p.text_primary)
                                    .whitespace_normal()
                                    .child(modal.url.clone()),
                            ),
                    )
                    // Safety status & details
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(badge_bg)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(badge_fg)
                                            .child(status_title),
                                    )
                                    .when_some(modal.report.as_ref(), |el, rep| {
                                        el.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(p.text_muted)
                                                .child(format!("{} ms", rep.elapsed_ms)),
                                        )
                                    }),
                            )
                            .child(if modal.checking {
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(18.0))
                                    .text_color(p.text_secondary)
                                    .child(if zh {
                                        "正在并行检测：本地钓鱼特征 · 阿里 DNS 解析 · 安全 DNS 拦截库 · URLhaus 威胁情报…"
                                    } else {
                                        "Running local heuristics, AliDNS, Security DNS filter, and URLhaus threat intel…"
                                    })
                                    .into_any_element()
                            } else if let Some(ref rep) = modal.report {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .line_height(px(18.0))
                                            .text_color(p.text_primary)
                                            .child(if zh {
                                                rep.summary_zh.clone()
                                            } else {
                                                rep.summary_en.clone()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .pt(px(2.0))
                                            .children(rep.items.iter().map(|item| {
                                                let dot_color = match item.severity {
                                                    LinkSafetyLevel::Safe => p.accent_green,
                                                    LinkSafetyLevel::Caution => p.warning,
                                                    LinkSafetyLevel::Dangerous => p.danger,
                                                };
                                                div()
                                                    .flex()
                                                    .items_start()
                                                    .gap(px(7.0))
                                                    .text_size(px(11.5))
                                                    .line_height(px(17.0))
                                                    .child(
                                                        div()
                                                            .mt(px(6.0))
                                                            .size(px(6.0))
                                                            .rounded_full()
                                                            .flex_shrink_0()
                                                            .bg(dot_color),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .text_color(p.text_secondary)
                                                            .child(format!(
                                                                "{}：{}",
                                                                if zh { &item.label_zh } else { &item.label_en },
                                                                if zh { &item.detail_zh } else { &item.detail_en },
                                                            )),
                                                    )
                                            })),
                                    )
                                    .into_any_element()
                            } else {
                                div().into_any_element()
                            }),
                    )
                    // Ask user confirmation
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text_secondary)
                            .child(if zh {
                                "确认使用系统默认浏览器前往该链接吗？"
                            } else {
                                "Do you want to open this link in your default browser?"
                            }),
                    )
                    // Action buttons: Cancel & Confirm
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(10.0))
                            .pt(px(2.0))
                            .child(
                                div()
                                    .id("link-safety-cancel-btn")
                                    .px(px(16.0))
                                    .py(px(8.0))
                                    .rounded(px(8.0))
                                    .bg(p.bg_subtle)
                                    .hover(|st| st.bg(p.bg_hover))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text_primary)
                                    .cursor_pointer()
                                    .child(if zh { "取消" } else { "Cancel" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.link_safety_modal = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("link-safety-confirm-btn")
                                    .px(px(18.0))
                                    .py(px(8.0))
                                    .rounded(px(8.0))
                                    .bg(if is_dangerous {
                                        p.danger
                                    } else {
                                        p.accent_green
                                    })
                                    .hover(|st| {
                                        st.bg(if is_dangerous {
                                            p.danger
                                        } else {
                                            p.accent_green_hover
                                        })
                                        .opacity(0.92)
                                    })
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(0xFFFFFF))
                                    .cursor_pointer()
                                    .child(if zh { "确定" } else { "Open Link" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target = url_for_open.clone();
                                        this.link_safety_modal = None;
                                        match platform_windows::open_external_url(&target) {
                                            Ok(_) => {
                                                let host = mime_reader::extract_safe_http_domain(&target)
                                                    .unwrap_or_else(|| target.clone());
                                                this.show_toast(
                                                    true,
                                                    if zh {
                                                        format!("已在默认浏览器打开: {host}")
                                                    } else {
                                                        format!("Opened in browser: {host}")
                                                    },
                                                    cx,
                                                );
                                            }
                                            Err(e) => {
                                                this.show_toast(
                                                    false,
                                                    if zh {
                                                        format!("链接打开失败: {e}")
                                                    } else {
                                                        format!("Failed to open link: {e}")
                                                    },
                                                    cx,
                                                );
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    /// High-risk & cache-clear confirmation modal with mandatory double-confirmation checkbox for factory reset.
    fn render_confirm_modal(
        &self,
        kind: ConfirmModalKind,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let zh = self.settings.locale == Locale::ZhCn;
        let is_reset = kind == ConfirmModalKind::ResetToDefaults;
        let can_execute = !is_reset || self.confirm_checked;

        let title = match (kind, zh) {
            (ConfirmModalKind::ClearMailCache, true) => "清理本地邮件缓存",
            (ConfirmModalKind::ClearMailCache, false) => "Clear Local Mail Cache",
            (ConfirmModalKind::ResetToDefaults, true) => "恢复默认设置（高危操作）",
            (ConfirmModalKind::ResetToDefaults, false) => "Reset to Defaults (High Risk)",
        };

        let intro = match (kind, zh) {
            (ConfirmModalKind::ClearMailCache, true) => {
                "此操作仅清理本地缓存的邮件正文、附件记录与搜索索引，不会删除你已配置好的任何邮箱账号。"
            }
            (ConfirmModalKind::ClearMailCache, false) => {
                "This only clears locally cached email bodies, attachments metadata, and search index. Your configured accounts stay untouched."
            }
            (ConfirmModalKind::ResetToDefaults, true) => {
                "此操作会将 iMail 彻底重置回首次安装状态，并清空本机保存的所有账号与数据，执行后不可撤销："
            }
            (ConfirmModalKind::ResetToDefaults, false) => {
                "This resets iMail to factory defaults and permanently wipes all local accounts and data. This action cannot be undone:"
            }
        };

        let bullets: Vec<&'static str> = match (kind, zh) {
            (ConfirmModalKind::ClearMailCache, true) => vec![
                "保留所有已添加的邮箱账号、服务器配置与加密凭据",
                "保留当前外观主题、语言、侧边栏与开机自启等全部设置",
                "清空本地邮件缓存并重置同步游标，下次同步将重新拉取最新邮件",
            ],
            (ConfirmModalKind::ClearMailCache, false) => vec![
                "Keeps all connected accounts, server settings, and encrypted credentials",
                "Keeps theme, language, sidebar, and startup preferences",
                "Clears local cached messages and re-syncs fresh mail on next sync",
            ],
            (ConfirmModalKind::ResetToDefaults, true) => vec![
                "删除全部已配置的邮箱账号，并清除本机 Windows 凭据管理器 / DPAPI 中的授权码与令牌",
                "清空本地数据库中的所有邮件与全文搜索索引",
                "将外观、语言、侧栏折叠与后台托盘等设置全部恢复为初始默认值",
                "云端邮箱服务器上的原始邮件不受影响，但需要重新添加邮箱账号",
            ],
            (ConfirmModalKind::ResetToDefaults, false) => vec![
                "Deletes all configured accounts and removes saved auth codes / tokens",
                "Wipes all locally cached messages and search indexes",
                "Restores theme, language, sidebar, and system preferences to defaults",
                "Emails on your mail server remain safe, but accounts must be re-added",
            ],
        };

        let confirm_checkbox_label = if zh {
            "我已清楚了解上述后果，确认清空所有已配置邮箱账号并恢复默认设置"
        } else {
            "I understand the consequences and want to wipe all accounts and reset to defaults"
        };

        let confirm_btn_label = match (kind, zh) {
            (ConfirmModalKind::ClearMailCache, true) => "确认清理缓存",
            (ConfirmModalKind::ClearMailCache, false) => "Clear Cache",
            (ConfirmModalKind::ResetToDefaults, true) => "确认恢复默认",
            (ConfirmModalKind::ResetToDefaults, false) => "Reset Everything",
        };

        div()
            .id("confirm-modal-backdrop")
            .occlude()
            .absolute()
            .top(px(40.0))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(p.bg_modal_scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.0))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.confirm_modal = None;
                this.confirm_checked = false;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .id("confirm-modal-card")
                    .occlude()
                    .w_full()
                    .max_w(px(460.0))
                    .p(px(22.0))
                    .rounded(px(14.0))
                    .bg(p.bg_surface)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(
                                        div()
                                            .size(px(28.0))
                                            .rounded(px(8.0))
                                            .bg(if is_reset { p.danger_soft } else { p.bg_subtle })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(lucide_icon(
                                                if is_reset {
                                                    IconName::TriangleAlert
                                                } else {
                                                    IconName::Database
                                                },
                                                15.0,
                                                if is_reset { p.danger } else { p.text_secondary },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(15.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if is_reset { p.danger } else { p.text_primary })
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .id("confirm-modal-close")
                                    .size(px(26.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .child(lucide_icon(IconName::X, 14.0, p.text_secondary))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_modal = None;
                                        this.confirm_checked = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .text_color(p.text_primary)
                            .child(intro),
                    )
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(9.0))
                            .bg(if is_reset { p.danger_soft } else { p.bg_subtle })
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .children(bullets.into_iter().map(|line| {
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(18.0))
                                    .text_color(if is_reset { p.text_primary } else { p.text_secondary })
                                    .child(format!("· {line}"))
                            })),
                    )
                    // Mandatory double-confirmation checkbox for factory reset
                    .when(is_reset, |el| {
                        let checked = self.confirm_checked;
                        el.child(
                            div()
                                .id("confirm-reset-checkbox")
                                .px(px(12.0))
                                .py(px(10.0))
                                .rounded(px(8.0))
                                .bg(p.bg_field)
                                .hover(|st| st.bg(p.bg_hover))
                                .flex()
                                .items_start()
                                .gap(px(9.0))
                                .cursor_pointer()
                                .child(
                                    div()
                                        .mt(px(1.5))
                                        .size(px(16.0))
                                        .rounded(px(4.0))
                                        .flex_shrink_0()
                                        .bg(if checked { p.danger } else { p.bg_selected })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(checked, |c| {
                                            c.child(lucide_icon(IconName::Check, 11.0, rgb(0xFFFFFF)))
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text_primary)
                                        .child(confirm_checkbox_label),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.confirm_checked = !this.confirm_checked;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("confirm-modal-cancel")
                                    .px(px(12.0))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .text_size(px(12.5))
                                    .text_color(p.text_secondary)
                                    .cursor_pointer()
                                    .child(if zh { "取消" } else { "Cancel" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_modal = None;
                                        this.confirm_checked = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("confirm-modal-exec")
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .bg(if !can_execute {
                                        p.bg_field
                                    } else if is_reset {
                                        p.danger
                                    } else {
                                        p.accent_green
                                    })
                                    .text_color(if can_execute {
                                        rgb(0xFFFFFF)
                                    } else {
                                        p.text_muted
                                    })
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(can_execute, |b| b.cursor_pointer())
                                    .child(confirm_btn_label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if is_reset && !this.confirm_checked {
                                            return;
                                        }
                                        match kind {
                                            ConfirmModalKind::ClearMailCache => {
                                                TextSelection::clear(window, cx);
                                                let _ = this.db.clear_mail_cache();
                                                this.selected_message_id = None;
                                                this.clear_reader_detail();
                                                this.reader_doc_epoch = this.reader_doc_epoch.wrapping_add(1);
                                                this.reader_context_menu = None;
                                                this.page = 0;
                                                this.list_scroll.reset_to_top();
                                                this.confirm_modal = None;
                                                this.confirm_checked = false;
                                                this.reload_all();
                                                this.sync_manager.trigger_sync_now();
                                                this.show_toast(true, "已清理本地邮件缓存，正在自动重新拉取最新邮件", cx);
                                            }
                                            ConfirmModalKind::ResetToDefaults => {
                                                TextSelection::clear(window, cx);
                                                this.sync_manager.stop_all_actors();
                                                for acc in &this.accounts {
                                                    let _ = this.creds.delete(&acc.credential_ref);
                                                }
                                                let _ = this.db.reset_to_defaults();
                                                this.settings = AppSettings::default();
                                                this.sync_manager.set_poll_interval_secs(this.settings.default_poll_interval_secs);
                                                this.settings.auto_start_enabled =
                                                    platform_windows::is_auto_start_enabled();
                                                if this.settings.auto_start_enabled {
                                                    let _ = platform_windows::set_auto_start_enabled(true, false);
                                                }
                                                this.minimize_to_tray_flag.store(
                                                    this.settings.minimize_to_tray_on_close,
                                                    Ordering::Relaxed,
                                                );
                                                this.shared_low_perf.store(
                                                    this.settings.low_performance_mode,
                                                    Ordering::Relaxed,
                                                );
                                                this.sidebar_collapsed = this.settings.sidebar_collapsed;
                                                sync_component_theme(this.settings.theme, window, cx);
                                                this.selected_message_id = None;
                                                this.clear_reader_detail();
                                                this.reader_doc_epoch = this.reader_doc_epoch.wrapping_add(1);
                                                this.reader_context_menu = None;
                                                this.page = 0;
                                                this.list_scroll.reset_to_top();
                                                this.confirm_modal = None;
                                                this.confirm_checked = false;
                                                this.reload_all();
                                                this.show_toast(true, "已恢复默认设置并清空所有本地数据", cx);
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    fn render_add_account_dialog(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let s = strings(self.settings.locale);
        let zh = self.settings.locale == Locale::ZhCn;
        let tpl = providers::template_for(self.new_provider);
        let is_outlook_direct = self.new_provider == ProviderKind::Outlook;
        let is_netease = self.new_provider == ProviderKind::NetEase163;
        let verifying_netease = self.netease_verification.is_some();
        let is_oauth = self.new_auth_kind == AuthKind::OAuth2XOAuth2;
        let needs_oauth_secret = is_oauth && providers::oauth_requires_client_secret(self.new_provider);
        let suffix_opt = tpl.default_email_suffix;

        let ms_logo_mark = |tile_sz: f32, gap_sz: f32| {
            div()
                .flex()
                .flex_col()
                .gap(px(gap_sz))
                .child(
                    div()
                        .flex()
                        .gap(px(gap_sz))
                        .child(div().size(px(tile_sz)).rounded(px(1.0)).bg(rgb(0xF25022)))
                        .child(div().size(px(tile_sz)).rounded(px(1.0)).bg(rgb(0x7FBA00))),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(gap_sz))
                        .child(div().size(px(tile_sz)).rounded(px(1.0)).bg(rgb(0x00A4EF)))
                        .child(div().size(px(tile_sz)).rounded(px(1.0)).bg(rgb(0xFFB900))),
                )
        };

        let all_providers = [
            ProviderKind::QqMail,
            ProviderKind::Gmail,
            ProviderKind::Outlook,
            ProviderKind::NetEase163,
            ProviderKind::ICloud,
            ProviderKind::CustomImap,
        ];

        let field_tag = |label: &'static str| {
            div()
                .px(px(5.5))
                .py(px(1.5))
                .rounded(px(4.0))
                .bg(p.bg_field)
                .text_size(px(10.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text_secondary)
                .line_height(px(13.0))
                .child(label)
        };

        div()
            .id("modal-backdrop")
            .occlude()
            .absolute()
            .top(px(40.0))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(p.bg_modal_scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.0))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.close_add_account_dialog(window, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("add-account-modal-scroll")
                    .occlude()
                    .w_full()
                    .max_w(px(510.0))
                    .max_h_full()
                    .overflow_y_scroll()
                    .p(px(24.0))
                    .rounded(px(14.0))
                    .bg(p.bg_surface)
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .child(s.dialog_add_title),
                            )
                            .child(
                                div()
                                    .id("close-modal")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .child(lucide_icon(IconName::X, 15.0, p.text_secondary))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_add_account_dialog(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .p(px(3.0))
                            .rounded(px(9.0))
                            .bg(p.bg_subtle)
                            .flex()
                            .flex_wrap()
                            .gap(px(3.0))
                            .children(all_providers.into_iter().enumerate().map(|(pi, kind)| {
                                let active = self.new_provider == kind;
                                div()
                                    .id(SharedString::from(format!("prov-{pi}")))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(if active { p.bg_selected } else { rgba(0x00000000) })
                                    .hover(|st| st.bg(if active { p.bg_selected } else { p.bg_hover }))
                                    .text_color(if active { p.text_primary } else { p.text_secondary })
                                    .text_size(px(12.0))
                                    .font_weight(if active { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                                    .cursor_pointer()
                                    .child(kind.display_name(zh))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.apply_provider_template(kind, window, cx);
                                    }))
                            })),
                    )
                    .when(is_outlook_direct, |el| {
                        el.child(
                            div()
                                .p(px(18.0))
                                .rounded(px(12.0))
                                .bg(p.bg_subtle)
                                .flex()
                                .flex_col()
                                .gap(px(14.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(12.0))
                                        .child(
                                            div()
                                                .size(px(38.0))
                                                .rounded(px(10.0))
                                                .bg(p.bg_surface)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flex_shrink_0()
                                                .child(ms_logo_mark(8.0, 2.0)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .child(
                                                    div()
                                                        .text_size(px(14.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.text_primary)
                                                        .child(if zh {
                                                            "Microsoft 账户一键登录"
                                                        } else {
                                                            "Sign in with Microsoft"
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(p.text_muted)
                                                        .child("Outlook · Hotmail · Live · MSN · Microsoft 365"),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(18.5))
                                        .text_color(p.text_secondary)
                                        .child(if zh { tpl.help_zh } else { tpl.help_en }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .child(field_tag(if zh { "微软官方授权" } else { "Official Sign-In" }))
                                        .child(field_tag(if zh { "本机加密存储" } else { "Encrypted Locally" }))
                                        .child(field_tag(if zh { "自动静默续期" } else { "Auto Token Refresh" })),
                                )
                                .child(
                                    div()
                                        .id("btn-microsoft-signin")
                                        .h(px(40.0))
                                        .px(px(16.0))
                                        .rounded(px(9.0))
                                        .bg(p.accent_green)
                                        .hover(|st| st.bg(p.accent_green_hover))
                                        .active(|st| st.bg(p.accent_green_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(9.0))
                                        .cursor_pointer()
                                        .child(
                                            div()
                                                .size(px(20.0))
                                                .rounded(px(4.5))
                                                .bg(rgb(0xFFFFFF))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flex_shrink_0()
                                                .child(ms_logo_mark(5.5, 1.5)),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(0xFFFFFF))
                                                .child(if self.oauth_authorizing {
                                                    if zh {
                                                        "正在等待 Microsoft 账户登录…"
                                                    } else {
                                                        "Waiting for Microsoft sign-in…"
                                                    }
                                                } else if zh {
                                                    "使用 Microsoft 账户登录"
                                                } else {
                                                    "Sign in with Microsoft Account"
                                                }),
                                        )
                                        .child(lucide_icon(IconName::ArrowUpRight, 14.0, rgb(0xFFFFFF)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if this.oauth_authorizing {
                                                return;
                                            }
                                            let zh = this.settings.locale == Locale::ZhCn;
                                            this.oauth_authorizing = true;
                                            this.dialog_status = Some((
                                                true,
                                                if zh {
                                                    "已在系统浏览器打开微软官方登录页，请完成登录后返回 iMail…".into()
                                                } else {
                                                    "Opened Microsoft sign-in in your browser. Complete sign-in to return to iMail…".into()
                                                },
                                            ));
                                            cx.notify();

                                            let rt = this.rt.clone();
                                            let hwnd = this.hwnd;
                                            cx.spawn_in(window, async move |this, cx| {
                                                let auth_res = rt
                                                    .spawn(async move {
                                                        sync_engine::oauth::run_microsoft_account_login().await
                                                    })
                                                    .await;

                                                if let Some(h) = hwnd {
                                                    platform_windows::show_window_by_hwnd(h);
                                                }

                                                let tok = match auth_res {
                                                    Ok(Ok(tok)) => tok,
                                                    Ok(Err(e)) => {
                                                        let _ = this.update_in(cx, |this, _, cx| {
                                                            this.oauth_authorizing = false;
                                                            this.dialog_status = Some((
                                                                false,
                                                                format!("Microsoft 登录失败: {e}"),
                                                            ));
                                                            cx.notify();
                                                        });
                                                        return;
                                                    }
                                                    Err(e) => {
                                                        let _ = this.update_in(cx, |this, _, cx| {
                                                            this.oauth_authorizing = false;
                                                            this.dialog_status = Some((
                                                                false,
                                                                format!("登录任务异常: {e}"),
                                                            ));
                                                            cx.notify();
                                                        });
                                                        return;
                                                    }
                                                };

                                                let (mut resolved_email, mut resolved_name) =
                                                    (tok.account_email.clone(), tok.account_name.clone());
                                                if resolved_email.is_none() {
                                                    let token_for_me = tok.access_token.clone();
                                                    if let Ok(Ok((me_email, me_name))) = rt
                                                        .spawn(async move {
                                                            sync_engine::microsoft_graph::fetch_profile_email(
                                                                &token_for_me,
                                                            )
                                                            .await
                                                        })
                                                        .await
                                                    {
                                                        resolved_email = me_email;
                                                        if resolved_name.is_none() {
                                                            resolved_name = me_name;
                                                        }
                                                    }
                                                }

                                                let Some(email) = resolved_email.filter(|e| !e.is_empty()) else {
                                                    let _ = this.update_in(cx, |this, _, cx| {
                                                        this.oauth_authorizing = false;
                                                        this.dialog_status = Some((
                                                            false,
                                                            "未能从微软登录响应中读取邮箱地址，请确认已同意邮箱权限后重试".into(),
                                                        ));
                                                        cx.notify();
                                                    });
                                                    return;
                                                };

                                                let _ = this.update_in(cx, |this, _, cx| {
                                                    this.dialog_status = Some((
                                                        true,
                                                        format!("已获取 {email}，正在验证 Outlook 收件箱访问…"),
                                                    ));
                                                    cx.notify();
                                                });

                                                let server = providers::default_server_config(ProviderKind::Outlook);
                                                let token_for_test = tok.access_token.clone();
                                                let test_res = rt
                                                    .spawn(async move {
                                                        sync_engine::microsoft_graph::test_graph_connection(
                                                            &token_for_test,
                                                        )
                                                        .await
                                                    })
                                                    .await;

                                                let _ = this.update_in(cx, |this, _, cx| {
                                                    this.oauth_authorizing = false;
                                                    match test_res {
                                                        Ok(Ok(_)) => {}
                                                        Ok(Err(e)) => {
                                                            this.dialog_status = Some((
                                                                false,
                                                                format!("已登录 {email}，但验证 Outlook 收件箱失败: {e}"),
                                                            ));
                                                            cx.notify();
                                                            return;
                                                        }
                                                        Err(e) => {
                                                            this.dialog_status = Some((
                                                                false,
                                                                format!("验证连接任务异常: {e}"),
                                                            ));
                                                            cx.notify();
                                                            return;
                                                        }
                                                    }

                                                    let existing = this.accounts.iter().find(|a| {
                                                        a.provider == ProviderKind::Outlook
                                                            && a.email.eq_ignore_ascii_case(&email)
                                                    });
                                                    let (acc_id, cred_ref) = if let Some(ex) = existing {
                                                        this.sync_manager.stop_account_actor(&ex.id);
                                                        (ex.id.clone(), ex.credential_ref.clone())
                                                    } else {
                                                        let id = format!("acc-{}", uuid::Uuid::new_v4());
                                                        let cref = format!("cred-{id}");
                                                        (id, cref)
                                                    };

                                                    let stored = StoredSecret {
                                                        username: email.clone(),
                                                        secret: tok.access_token,
                                                        refresh_token: tok.refresh_token,
                                                        expires_at_ts: tok.expires_at_ts,
                                                        oauth_client_id: Some(
                                                            providers::DEFAULT_OUTLOOK_CLIENT_ID.to_string(),
                                                        ),
                                                        oauth_client_secret: None,
                                                    };
                                                    if let Err(e) = this.creds.save(&cred_ref, &stored) {
                                                        this.dialog_status = Some((
                                                            false,
                                                            format!("凭据加密保存失败: {e}"),
                                                        ));
                                                        cx.notify();
                                                        return;
                                                    }

                                                    let display_name = resolved_name
                                                        .filter(|n| !n.is_empty())
                                                        .unwrap_or_else(|| {
                                                            ProviderKind::Outlook
                                                                .display_name(this.settings.locale == Locale::ZhCn)
                                                                .into()
                                                        });
                                                    let account = Account {
                                                        id: acc_id,
                                                        provider: ProviderKind::Outlook,
                                                        email: email.clone(),
                                                        display_name,
                                                        auth_kind: AuthKind::OAuth2XOAuth2,
                                                        server,
                                                        sync_state: SyncState::Idle,
                                                        enabled: true,
                                                        notifications_enabled: true,
                                                        credential_ref: cred_ref,
                                                        unread_count: 0,
                                                        last_sync_at: None,
                                                    };
                                                    if let Err(e) = this.db.upsert_account(&account) {
                                                        this.dialog_status = Some((
                                                            false,
                                                            format!("保存账号失败: {e}"),
                                                        ));
                                                        cx.notify();
                                                        return;
                                                    }

                                                    this.sync_in_flight = true;
                                                    this.sync_anim_epoch += 1;
                                                    this.sync_manager.spawn_account_actor(
                                                        &this.rt,
                                                        account,
                                                        this.db.clone(),
                                                        this.creds.clone(),
                                                    );
                                                    this.show_add_dialog = false;
                                                    this.dialog_status = None;
                                                    this.reload_all();
                                                    this.show_toast(
                                                        true,
                                                        format!("已连接 {email}，正在自动拉取邮件…"),
                                                        cx,
                                                    );
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        })),
                                ),
                        )
                    })
                    .when(!is_outlook_direct, |el| {
                        el.child(
                            div()
                                .p(px(12.0))
                                .rounded(px(9.0))
                                .bg(p.bg_subtle)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(p.text_secondary)
                                        .child(if zh { tpl.help_zh } else { tpl.help_en }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .children(tpl.action_links.iter().enumerate().map(|(li, link)| {
                                            let url = link.url;
                                            let label = if zh { link.label_zh } else { link.label_en };
                                            div()
                                                .id(SharedString::from(format!("prov-link-{li}")))
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(px(6.0))
                                                .bg(p.bg_field)
                                                .hover(|st| st.bg(p.bg_hover))
                                                .active(|st| st.bg(p.bg_selected))
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .cursor_pointer()
                                                .child(
                                                    div()
                                                        .text_size(px(12.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(p.accent_blue)
                                                        .truncate()
                                                        .child(label),
                                                )
                                                .child(lucide_icon(IconName::ArrowUpRight, 13.5, p.accent_blue))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    match platform_windows::open_external_url(url) {
                                                        Ok(_) => this.show_toast(true, format!("已在默认浏览器打开: {url}"), cx),
                                                        Err(e) => this.show_toast(false, format!("无法打开浏览器: {e}"), cx),
                                                    }
                                                    cx.notify();
                                                }))
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text_muted)
                                        .child(if zh { "邮箱账号" } else { "Email" }),
                                )
                                .child(
                                    div()
                                        .h(px(34.0))
                                        .pl(px(10.0))
                                        .pr(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(p.bg_field)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(div().flex_1().min_w_0().child(Input::new(&self.email_input).appearance(false).disabled(verifying_netease)))
                                        .when_some(suffix_opt, |el, suffix| {
                                            let typed = self.email_input.read(cx).value();
                                            let hide_suffix = typed.contains('@');
                                            el.when(!hide_suffix, |el2| {
                                                el2.child(
                                                    div()
                                                        .px(px(8.0))
                                                        .py(px(3.0))
                                                        .rounded(px(5.0))
                                                        .bg(p.bg_subtle)
                                                        .text_size(px(12.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(p.text_secondary)
                                                        .flex_shrink_0()
                                                        .child(suffix),
                                                )
                                            })
                                        }),
                                ),
                        )
                        .when(!is_netease, |el| el.child(
                            div()
                                .flex()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .h(px(16.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(p.text_muted)
                                                        .child(if zh { "IMAP 服务器" } else { "IMAP Server" }),
                                                )
                                                .child(field_tag("TLS")),
                                        )
                                        .child(
                                            div()
                                                .h(px(34.0))
                                                .px(px(10.0))
                                                .rounded(px(8.0))
                                                .bg(p.bg_field)
                                                .flex()
                                                .items_center()
                                                .child(div().flex_1().child(Input::new(&self.host_input).appearance(false))),
                                        ),
                                )
                                .child(
                                    div()
                                        .w(px(88.0))
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .h(px(16.0))
                                                .flex()
                                                .items_center()
                                                .text_size(px(11.5))
                                                .text_color(p.text_muted)
                                                .child(if zh { "端口" } else { "Port" }),
                                        )
                                        .child(
                                            div()
                                                .h(px(34.0))
                                                .px(px(10.0))
                                                .rounded(px(8.0))
                                                .bg(p.bg_field)
                                                .flex()
                                                .items_center()
                                                .child(div().flex_1().child(Input::new(&self.port_input).appearance(false))),
                                        ),
                                ),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .h(px(16.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(p.text_muted)
                                                .child(match (self.new_provider, self.new_auth_kind, zh) {
                                                    (_, AuthKind::OAuth2XOAuth2, _) => "OAuth Access Token",
                                                    (_, AuthKind::ImapAuthCode, true) => "授权码",
                                                    (_, AuthKind::ImapAuthCode, false) => "Auth Code",
                                                    (ProviderKind::CustomImap, _, true) => "密码 / 授权码",
                                                    (ProviderKind::CustomImap, _, false) => "Password / Auth Code",
                                                    (_, AuthKind::AppPassword, true) => "应用专用密码",
                                                    (_, AuthKind::AppPassword, false) => "App Password",
                                                }),
                                        )
                                        .child(field_tag(if zh { "本机加密" } else { "Encrypted" })),
                                )
                                .child(
                                    div()
                                        .h(px(34.0))
                                        .px(px(10.0))
                                        .rounded(px(8.0))
                                        .bg(p.bg_field)
                                        .flex()
                                        .items_center()
                                        .child(div().flex_1().child(Input::new(&self.secret_input).appearance(false).disabled(verifying_netease))),
                                ),
                        )
                    })
                    .when(!is_outlook_direct && tpl.supported_auth_kinds.len() > 1, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text_muted)
                                        .child(if zh { "认证方式" } else { "Auth Method" }),
                                )
                                .child(
                                    div()
                                        .p(px(2.5))
                                        .rounded(px(7.0))
                                        .bg(p.bg_subtle)
                                        .flex()
                                        .gap(px(3.0))
                                        .children(tpl.supported_auth_kinds.iter().enumerate().map(|(ai, &ak)| {
                                            let active = self.new_auth_kind == ak;
                                            let label = match (ak, zh) {
                                                (AuthKind::AppPassword, true) => "应用专用密码",
                                                (AuthKind::AppPassword, false) => "App Password",
                                                (AuthKind::OAuth2XOAuth2, _) => "OAuth 2.0",
                                                (AuthKind::ImapAuthCode, true) => "授权码",
                                                (AuthKind::ImapAuthCode, false) => "Auth Code",
                                            };
                                            div()
                                                .id(SharedString::from(format!("auth-mode-{ai}")))
                                                .px(px(9.0))
                                                .py(px(3.5))
                                                .rounded(px(5.0))
                                                .bg(if active { p.bg_selected } else { rgba(0x00000000) })
                                                .hover(|st| st.bg(if active { p.bg_selected } else { p.bg_hover }))
                                                .text_size(px(11.5))
                                                .font_weight(if active { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                                                .text_color(if active { p.text_primary } else { p.text_secondary })
                                                .cursor_pointer()
                                                .child(label)
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.set_dialog_auth_kind(ak, window, cx);
                                                }))
                                        })),
                                ),
                        )
                    })
                    .when(!is_outlook_direct && is_oauth, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .h(px(34.0))
                                                .px(px(10.0))
                                                .rounded(px(8.0))
                                                .bg(p.bg_field)
                                                .flex()
                                                .items_center()
                                                .child(div().flex_1().child(Input::new(&self.oauth_client_input).appearance(false))),
                                        )
                                        .child(
                                            div()
                                                .id("launch-oauth")
                                                .h(px(34.0))
                                                .px(px(12.0))
                                                .rounded(px(8.0))
                                                .bg(p.bg_field)
                                                .hover(|st| st.bg(p.bg_hover))
                                                .active(|st| st.bg(p.bg_selected))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_color(p.text_primary)
                                                .text_size(px(12.0))
                                                .cursor_pointer()
                                                .child(if self.oauth_authorizing {
                                                    if zh { "等待授权…" } else { "Authorizing…" }
                                                } else {
                                                    s.oauth_browser_btn
                                                })
                                                .child(lucide_icon(IconName::ArrowUpRight, 13.0, p.text_secondary))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    if this.oauth_authorizing {
                                                        return;
                                                    }
                                                    let cid = this.oauth_client_input.read(cx).value().trim().to_string();
                                                    let csec = this.oauth_secret_input.read(cx).value().trim().to_string();
                                                    if cid.is_empty() {
                                                        this.dialog_status = Some((
                                                            false,
                                                            "请先填写有效的 OAuth 2.0 Client ID（不可留空）".into(),
                                                        ));
                                                        cx.notify();
                                                        return;
                                                    }
                                                    if providers::oauth_requires_client_secret(this.new_provider)
                                                        && csec.is_empty()
                                                    {
                                                        this.dialog_status = Some((
                                                            false,
                                                            "Google 桌面端 OAuth 2.0 需要同时填写 Client Secret".into(),
                                                        ));
                                                        cx.notify();
                                                        return;
                                                    }
                                                    this.oauth_authorizing = true;
                                                    this.dialog_status = Some((
                                                        true,
                                                        "已在系统浏览器打开 OAuth 2.0 授权页，请在浏览器完成登录后返回…".into(),
                                                    ));
                                                    cx.notify();

                                                    let provider = this.new_provider;
                                                    let rt = this.rt.clone();
                                                    let csec_opt = if csec.is_empty() { None } else { Some(csec) };
                                                    let secret_input = this.secret_input.clone();
                                                    cx.spawn_in(window, async move |this, cx| {
                                                        let res = rt
                                                            .spawn(async move {
                                                                sync_engine::oauth::run_oauth_pkce_flow(
                                                                    provider,
                                                                    &cid,
                                                                    csec_opt.as_deref(),
                                                                )
                                                                .await
                                                            })
                                                            .await;
                                                        let _ = this.update_in(cx, |this, window, cx| {
                                                            this.oauth_authorizing = false;
                                                            match res {
                                                                Ok(Ok(tok)) => {
                                                                    this.oauth_pending_refresh = tok.refresh_token;
                                                                    this.oauth_pending_expires = tok.expires_at_ts;
                                                                    secret_input.update(cx, |s, cx| {
                                                                        s.set_value(tok.access_token, window, cx);
                                                                    });
                                                                    this.dialog_status = Some((
                                                                        true,
                                                                        "OAuth 2.0 授权成功，已自动填入 Access Token".into(),
                                                                    ));
                                                                }
                                                                Ok(Err(e)) => {
                                                                    this.dialog_status = Some((false, format!("OAuth 授权失败: {e}")));
                                                                }
                                                                Err(e) => {
                                                                    this.dialog_status = Some((false, format!("授权任务异常: {e}")));
                                                                }
                                                            }
                                                            cx.notify();
                                                        });
                                                    })
                                                    .detach();
                                                })),
                                        ),
                                )
                                .when(needs_oauth_secret, |el2| {
                                    el2.child(
                                        div()
                                            .h(px(34.0))
                                            .px(px(10.0))
                                            .rounded(px(8.0))
                                            .bg(p.bg_field)
                                            .flex()
                                            .items_center()
                                            .child(div().flex_1().child(Input::new(&self.oauth_secret_input).appearance(false))),
                                    )
                                }),
                        )
                    })
                    .when_some(self.dialog_status.clone(), |el, (ok, msg)| {
                        el.child(
                            div()
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(8.0))
                                .bg(if ok { p.accent_green_soft } else { p.danger_soft })
                                .text_color(if ok { p.accent_green } else { p.danger })
                                .text_size(px(12.0))
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("btn-cancel-modal")
                                    .px(px(12.0))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .hover(|st| st.bg(p.bg_hover))
                                    .active(|st| st.bg(p.bg_selected))
                                    .text_color(p.text_secondary)
                                    .text_size(px(12.5))
                                    .cursor_pointer()
                                    .child(s.cancel)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_add_account_dialog(window, cx);
                                    })),
                            )
                            .when(!is_outlook_direct, |el| {
                                el.child(
                                    div()
                                        .id("btn-test-imap")
                                        .px(px(12.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(p.bg_field)
                                        .hover(|st| st.bg(p.bg_hover))
                                        .active(|st| st.bg(p.bg_selected))
                                        .text_color(p.text_primary)
                                        .text_size(px(12.5))
                                        .cursor_pointer()
                                        .child(if verifying_netease { if zh { "验证中…" } else { "Verifying…" } } else if self.testing_connection { "测试中…" } else { s.test_connection })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if is_netease {
                                                this.verify_netease_account(false, window, cx);
                                                return;
                                            }
                                            let raw_email = this.email_input.read(cx).value().to_string();
                                            let email = providers::resolve_full_email(&raw_email, suffix_opt);
                                            let host = this.host_input.read(cx).value().trim().to_string();
                                            let port: u16 = this.port_input.read(cx).value().trim().parse().unwrap_or(993);
                                            let auth_kind = this.new_auth_kind;
                                            let raw_secret = this.secret_input.read(cx).value().to_string();
                                            let secret = providers::normalize_imap_secret(this.new_provider, auth_kind, &raw_secret);
                                            if email.is_empty() || host.is_empty() || secret.is_empty() {
                                                this.dialog_status = Some((false, "请填写完整的邮箱账号、服务器与授权码/令牌".into()));
                                                cx.notify();
                                                return;
                                            }
                                            let server = ServerConfig {
                                                imap_host: host,
                                                imap_port: port,
                                                ..Default::default()
                                            };
                                            this.testing_connection = true;
                                            this.dialog_status = Some((true, format!("正在验证 {email} 的 TLS 与 IMAP 登录…")));
                                            cx.notify();

                                            let rt = this.rt.clone();
                                            cx.spawn(async move |this, cx| {
                                                let res = rt
                                                    .spawn(async move {
                                                        sync_engine::test_imap_connection(&server, &email, auth_kind, &secret).await
                                                    })
                                                    .await;
                                                let _ = this.update(cx, |this, cx| {
                                                    this.testing_connection = false;
                                                    match res {
                                                        Ok(Ok(ok_msg)) => this.dialog_status = Some((true, ok_msg)),
                                                        Ok(Err(e)) => this.dialog_status = Some((false, format!("连接失败: {e}"))),
                                                        Err(e) => this.dialog_status = Some((false, format!("任务异常: {e}"))),
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("btn-save-acc")
                                        .px(px(15.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(p.accent_green)
                                        .hover(|st| st.bg(p.accent_green_hover))
                                        .active(|st| st.bg(p.accent_green_hover))
                                        .text_color(rgb(0xFFFFFF))
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .cursor_pointer()
                                        .when(verifying_netease, |el| el.opacity(0.5))
                                        .child(if is_netease { if zh { "连接邮箱" } else { "Connect" } } else { s.save_account })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if is_netease {
                                                this.verify_netease_account(true, window, cx);
                                                return;
                                            }
                                            let raw_email = this.email_input.read(cx).value().to_string();
                                            let email = providers::resolve_full_email(&raw_email, suffix_opt);
                                            let host = this.host_input.read(cx).value().trim().to_string();
                                            let port: u16 = this.port_input.read(cx).value().trim().parse().unwrap_or(993);
                                            let auth_kind = this.new_auth_kind;
                                            let raw_secret = this.secret_input.read(cx).value().to_string();
                                            let secret = providers::normalize_imap_secret(this.new_provider, auth_kind, &raw_secret);
                                            if email.is_empty() || host.is_empty() || secret.is_empty() {
                                                this.dialog_status = Some((false, "请填写邮箱账号、服务器与授权码/令牌".into()));
                                                cx.notify();
                                                return;
                                            }
                                            let acc_id = format!("acc-{}", uuid::Uuid::new_v4());
                                            let cred_ref = format!("cred-{acc_id}");
                                            let oauth_cid = this.oauth_client_input.read(cx).value().trim().to_string();
                                            let oauth_csec = this.oauth_secret_input.read(cx).value().trim().to_string();
                                            let stored = StoredSecret {
                                                username: email.clone(),
                                                secret,
                                                refresh_token: if auth_kind == AuthKind::OAuth2XOAuth2 {
                                                    this.oauth_pending_refresh.clone()
                                                } else {
                                                    None
                                                },
                                                expires_at_ts: if auth_kind == AuthKind::OAuth2XOAuth2 {
                                                    this.oauth_pending_expires
                                                } else {
                                                    None
                                                },
                                                oauth_client_id: if auth_kind == AuthKind::OAuth2XOAuth2 && !oauth_cid.is_empty() {
                                                    Some(oauth_cid)
                                                } else {
                                                    None
                                                },
                                                oauth_client_secret: if auth_kind == AuthKind::OAuth2XOAuth2 && !oauth_csec.is_empty() {
                                                    Some(oauth_csec)
                                                } else {
                                                    None
                                                },
                                            };
                                            if let Err(e) = this.creds.save(&cred_ref, &stored) {
                                                this.dialog_status = Some((false, format!("凭据保存失败: {e}")));
                                                cx.notify();
                                                return;
                                            }
                                            let detected = if this.new_provider == ProviderKind::CustomImap {
                                                providers::detect_provider_from_email(&email)
                                            } else {
                                                this.new_provider
                                            };
                                            let account = Account {
                                                id: acc_id,
                                                provider: detected,
                                                email: email.clone(),
                                                display_name: detected.display_name(this.settings.locale == Locale::ZhCn).into(),
                                                auth_kind,
                                                server: ServerConfig {
                                                    imap_host: host,
                                                    imap_port: port,
                                                    ..Default::default()
                                                },
                                                sync_state: SyncState::Idle,
                                                enabled: true,
                                                notifications_enabled: true,
                                                credential_ref: cred_ref,
                                                unread_count: 0,
                                                last_sync_at: None,
                                            };
                                            if let Err(e) = this.db.upsert_account(&account) {
                                                this.dialog_status = Some((false, format!("保存账号失败: {e}")));
                                                cx.notify();
                                                return;
                                            }
                                            this.sync_in_flight = true;
                                            this.sync_anim_epoch += 1;
                                            this.sync_manager.spawn_account_actor(
                                                &this.rt,
                                                account,
                                                this.db.clone(),
                                                this.creds.clone(),
                                            );
                                            this.show_add_dialog = false;
                                            this.reload_all();
                                            this.show_toast(true, format!("已连接 {email}，正在自动拉取邮件…"), cx);
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
    }
}

impl Render for IMailApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.uncapped_frame_scheduled = false;
        self.scale_factor = window.scale_factor();
        let low_perf = self.settings.low_performance_mode;
        if !low_perf {
            let now = Instant::now();
            let mut needs_next_frame = false;

            let (list_active, list_stopped) = self.list_scroll.step_uncapped_frame(now, true);
            needs_next_frame |= list_active;
            if list_stopped {
                self.arm_uncapped_scrollbar_hold(ScrollPane::MailList, cx);
            }

            let (reader_active, reader_stopped) = self.reader_scroll.step_uncapped_frame(now, false);
            needs_next_frame |= reader_active;
            if reader_stopped {
                self.arm_uncapped_scrollbar_hold(ScrollPane::Reader, cx);
            }

            let (settings_active, settings_stopped) =
                self.settings_scroll.step_uncapped_frame(now, false);
            needs_next_frame |= settings_active;
            if settings_stopped {
                self.arm_uncapped_scrollbar_hold(ScrollPane::Settings, cx);
            }

            if let Some(ref mut toast) = self.toast {
                let elapsed = now.saturating_duration_since(toast.started_at).as_secs_f32();
                if elapsed < 0.18 {
                    toast.opacity = (elapsed / 0.18).clamp(0.0, 1.0);
                    needs_next_frame = true;
                } else if elapsed < 2.38 {
                    toast.opacity = 1.0;
                } else if elapsed < 2.62 {
                    toast.opacity = (1.0 - (elapsed - 2.38) / 0.24).clamp(0.0, 1.0);
                    needs_next_frame = true;
                } else {
                    self.toast = None;
                }
            }

            if needs_next_frame && !self.uncapped_frame_scheduled {
                self.uncapped_frame_scheduled = true;
                let entity_id = cx.entity_id();
                window.on_next_frame(move |_, cx| {
                    cx.notify(entity_id);
                });
            }
        }

        let (p, is_dark) = Palette::resolve(self.settings.theme, window.appearance());
        let vp_width: f32 = window.viewport_size().width.into();
        let compact = vp_width < 1080.0;
        let collapsed = self.sidebar_collapsed;
        let reader_body_width = (vp_width
            - if collapsed { 8.0 } else { SIDEBAR_WIDTH }
            - mail_list_width(compact)
            - 16.0
            - READER_PADDING_X * 2.0).max(0.0);
        if self.nav != NavSection::Settings
            || self.show_accounts_dialog
            || self.show_add_dialog
            || self.confirm_modal.is_some()
        {
            self.heatmap_hovered = None;
        }

        let sidebar_visible = self.sidebar_anim_started
            .is_some_and(|started| started.elapsed() < SIDEBAR_TRANSITION + Duration::from_millis(40));
        let animated_sidebar = if sidebar_visible {
            if low_perf {
                div()
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(self.render_sidebar(p, cx))
                    .with_animation(
                        ElementId::Name(format!("sb-slide-{}", self.sidebar_anim_epoch).into()),
                        Animation::new(SIDEBAR_TRANSITION)
                            .with_max_fps(60.0)
                            .with_easing(ease_out_quint()),
                        move |el, progress| {
                            let visible = if collapsed { 1.0 - progress } else { progress };
                            el.w(px(SIDEBAR_WIDTH * visible)).opacity(visible)
                        },
                    )
                    .into_any_element()
            } else {
                let sliding_child = div()
                    .w(px(SIDEBAR_WIDTH))
                    .h_full()
                    .child(self.render_sidebar(p, cx))
                    .with_animation(
                        ElementId::Name(format!("sb-inner-{}", self.sidebar_anim_epoch).into()),
                        Animation::new(SIDEBAR_TRANSITION).with_easing(ease_out_quint()),
                        move |el, progress| {
                            let visible = if collapsed { 1.0 - progress } else { progress };
                            el.ml(px(-20.0 * (1.0 - visible))).opacity(visible)
                        },
                    );
                div()
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(sliding_child)
                    .with_animation(
                        ElementId::Name(format!("sb-slide-{}", self.sidebar_anim_epoch).into()),
                        Animation::new(SIDEBAR_TRANSITION).with_easing(ease_out_quint()),
                        move |el, progress| {
                            let visible = if collapsed { 1.0 - progress } else { progress };
                            el.w(px(SIDEBAR_WIDTH * visible))
                        },
                    )
                    .into_any_element()
            }
        } else {
            div()
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .w(px(if collapsed { 0.0 } else { SIDEBAR_WIDTH }))
                .when(!collapsed, |el| el.child(self.render_sidebar(p, cx)))
                .into_any_element()
        };

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg_rail)
            .text_color(p.text_primary)
            .child(self.render_titlebar(p, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(animated_sidebar)
                    .child(if self.nav == NavSection::Settings {
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .pr(px(8.0))
                            .pb(px(8.0))
                            .pl(if collapsed { px(8.0) } else { px(0.0) })
                            .flex()
                            .child(self.render_settings(p, is_dark, cx))
                            .into_any_element()
                    } else if self.accounts.is_empty() {
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pr(px(8.0))
                            .pb(px(8.0))
                            .pl(if collapsed { px(8.0) } else { px(0.0) })
                            .flex()
                            .child(self.render_empty_onboarding(p, cx))
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pr(px(8.0))
                            .pb(px(8.0))
                            .pl(if collapsed { px(8.0) } else { px(0.0) })
                            .gap(px(8.0))
                            .flex()
                            .child(self.render_mail_list(p, is_dark, compact, window.viewport_size().height.into(), cx))
                            .child(self.render_reader(p, is_dark, reader_body_width, cx))
                            .into_any_element()
                    }),
            )
            .when_some(self.toast.clone(), |el, toast| {
                let slide_y = (1.0 - toast.opacity) * 6.0;
                el.child(
                    div()
                        .id("toast-pill")
                        .occlude()
                        .absolute()
                        .bottom(px(12.0 - slide_y))
                        .right(px(14.0))
                        .px(px(10.0))
                        .py(px(5.5))
                        .rounded(px(8.0))
                        .bg(if is_dark { rgb(0x27272B) } else { rgb(0x18181B) })
                        .opacity(toast.opacity)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .size(px(6.0))
                                .rounded(px(999.0))
                                .flex_shrink_0()
                                .bg(if toast.ok { p.accent_green } else { p.danger }),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(0xF4F4F6))
                                .child(toast.msg),
                        )
                        .child(
                            div()
                                .id("dismiss-toast")
                                .size(px(16.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|st| st.bg(rgba(0xFFFFFF1A)))
                                .child(lucide_icon(IconName::X, 11.0, rgb(0xA1A1AA)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toast = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(self.reader_context_menu.clone(), |el, menu| {
                el.child(self.render_reader_context_menu(&menu, p, is_dark, window, cx))
            })
            .when_some(self.heatmap_hovered, |el, date| {
                el.child(self.render_heatmap_tooltip(date, p, window))
            })
            .when(self.show_accounts_dialog, |el| {
                el.child(self.render_accounts_dialog(p, cx))
            })
            .when(self.show_add_dialog, |el| {
                el.child(self.render_add_account_dialog(p, cx))
            })
            .when_some(self.confirm_modal, |el, kind| {
                el.child(self.render_confirm_modal(kind, p, cx))
            })
            .when_some(self.link_safety_modal.clone(), |el, modal| {
                el.child(self.render_link_safety_modal(&modal, p, cx))
            })
    }
}

/// Adapts an inline email RGB color (`0xRRGGBB`) for crisp readability on the active theme.
/// In dark mode, dark charcoal/black text maps to `p.text_primary`, muted grays map to `p.text_secondary`,
/// and chromatic accent colors (e.g. Microsoft blue `#2672ec`) are gently lifted if too dark.
fn adapt_email_color(rgb_val: u32, is_dark: bool, p: Palette) -> Hsla {
    let r = ((rgb_val >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb_val >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb_val & 0xFF) as f32 / 255.0;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let chroma = r.max(g).max(b) - r.min(g).min(b);

    if is_dark {
        if chroma < 0.12 {
            if luma < 0.30 {
                return p.text_primary.into();
            }
            if luma < 0.62 {
                return p.text_secondary.into();
            }
            return rgb(rgb_val).into();
        }
        let mut hsla: Hsla = rgb(rgb_val).into();
        if hsla.l < 0.58 {
            hsla.l = (hsla.l + 0.16).min(0.72);
        }
        hsla
    } else {
        if chroma < 0.12 && luma > 0.80 {
            return p.text_secondary.into();
        }
        let mut hsla: Hsla = rgb(rgb_val).into();
        if chroma >= 0.12 && hsla.l > 0.68 {
            hsla.l = 0.45;
        }
        hsla
    }
}

/// Picks crisp white or dark text for a solid CTA button background.
fn contrasting_button_text(bg_rgb: u32) -> Rgba {
    let r = ((bg_rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((bg_rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (bg_rgb & 0xFF) as f32 / 255.0;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if luma > 0.62 {
        rgb(0x141416)
    } else {
        rgb(0xFFFFFF)
    }
}

/// Builds concatenated plain text, non-overlapping UTF-8 highlight ranges, and clickable link ranges
/// from sanitized HTML `InlineSpan`s so rich text flows naturally on single lines without awkward wraps.
fn build_rich_text_runs(
    spans: &[InlineSpan],
    is_dark: bool,
    p: Palette,
    _default_color: Rgba,
) -> (
    String,
    Vec<(Range<usize>, HighlightStyle)>,
    Vec<(Range<usize>, String, String)>,
) {
    let mut full = String::new();
    let mut highlights = Vec::new();
    let mut links = Vec::new();

    for sp in spans {
        if sp.text.is_empty() {
            continue;
        }
        let start = full.len();
        full.push_str(&sp.text);
        let end = full.len();
        let range = start..end;

        let mut hl = HighlightStyle::default();
        let mut has_style = false;

        if let Some(ref href) = sp.href {
            let color = sp
                .color_rgb
                .map(|c| adapt_email_color(c, is_dark, p))
                .unwrap_or_else(|| p.accent_blue.into());
            hl.color = Some(color);
            hl.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(color),
                wavy: false,
            });
            has_style = true;
            let domain = mime_reader::extract_safe_http_domain(href)
                .unwrap_or_else(|| "link".to_string());
            links.push((range.clone(), href.clone(), domain));
        } else if let Some(c) = sp.color_rgb {
            hl.color = Some(adapt_email_color(c, is_dark, p));
            has_style = true;
        }

        if sp.bold {
            hl.font_weight = Some(FontWeight::SEMIBOLD);
            has_style = true;
        }
        if sp.italic {
            hl.font_style = Some(FontStyle::Italic);
            has_style = true;
        }
        if sp.underline && hl.underline.is_none() {
            hl.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: hl.color,
                wavy: false,
            });
            has_style = true;
        }
        if sp.strikethrough {
            hl.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: hl.color,
            });
            has_style = true;
        }
        if sp.code {
            hl.background_color = Some(p.bg_field.into());
            has_style = true;
        }

        if has_style {
            highlights.push((range, hl));
        }
    }

    (full, highlights, links)
}
