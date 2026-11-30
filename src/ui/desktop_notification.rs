use crate::ui::UI_FRAME_INTERVAL;
use crate::ui::components::provider_avatar;
use crate::ui::shell::IMailApp;
use crate::ui::theme::{Palette, lucide_icon};
use domain::{Locale, ProviderKind, ThemeMode};
use gpui_kit::assets::IconName;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

#[inline]
pub fn encode_theme_mode(mode: ThemeMode) -> u8 {
    match mode {
        ThemeMode::Auto => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    }
}

#[inline]
fn decode_theme_mode(v: u8) -> ThemeMode {
    match v {
        1 => ThemeMode::Light,
        2 => ThemeMode::Dark,
        _ => ThemeMode::Auto,
    }
}

#[inline]
pub fn encode_locale(locale: Locale) -> u8 {
    match locale {
        Locale::ZhCn => 0,
        Locale::EnUs => 1,
    }
}

#[inline]
fn decode_locale(v: u8) -> Locale {
    match v {
        1 => Locale::EnUs,
        _ => Locale::ZhCn,
    }
}

pub const NOTIF_CARD_W: f32 = 348.0;
pub const NOTIF_CARD_H: f32 = 98.0;
pub const NOTIF_PAD_LEFT: f32 = 18.0;
pub const NOTIF_PAD_RIGHT: f32 = 16.0;
pub const NOTIF_PAD_TOP: f32 = 8.0;
pub const NOTIF_PAD_BOTTOM: f32 = 14.0;
pub const NOTIF_CANVAS_W: f32 = NOTIF_PAD_LEFT + NOTIF_CARD_W + NOTIF_PAD_RIGHT;
pub const NOTIF_CANVAS_H: f32 = NOTIF_PAD_TOP + NOTIF_CARD_H + NOTIF_PAD_BOTTOM;
/// Slot stride equals `NOTIF_CARD_H + NOTIF_PAD_BOTTOM` so stacked cards have a crisp 14px gap
/// and ZERO hit-test overlap between adjacent transparent DirectComposition windows.
pub const NOTIF_SLOT_STRIDE: f32 = NOTIF_CARD_H + NOTIF_PAD_BOTTOM;

const ENTER_DURATION_SECS: f32 = 0.42;
const HOLD_DURATION_SECS: f32 = 5.0;
const EXIT_DURATION_SECS: f32 = 0.32;
const ENTER_SLIDE_X: f32 = 52.0;
const ENTER_SLIDE_Y: f32 = 8.0;
const EXIT_SLIDE_X: f32 = 56.0;
const EXIT_SLIDE_Y: f32 = 4.0;

#[derive(Debug, Clone)]
pub struct DesktopNotificationPayload {
    pub msg_id: Option<String>,
    pub provider: ProviderKind,
    pub account_email: String,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub snippet: String,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum AnimPhase {
    Entering {
        started_at: Instant,
    },
    Holding {
        accumulated_secs: f32,
        last_tick: Instant,
    },
    Exiting {
        started_at: Instant,
        start_alpha: f32,
        start_dx: f32,
        start_dy: f32,
    },
    Done,
}

#[inline]
fn ease_out_quint(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv * inv
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

#[inline]
fn ease_in_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * x
}

#[inline]
fn ease_in_quad(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x
}

/// Evaluates `(opacity, dx, dy, hold_remaining_ratio)` for the current frame.
fn sample_phase(phase: AnimPhase, now: Instant, hovered: bool) -> (f32, f32, f32, f32) {
    match phase {
        AnimPhase::Entering { started_at } => {
            let t = (now.saturating_duration_since(started_at).as_secs_f32() / ENTER_DURATION_SECS)
                .clamp(0.0, 1.0);
            let alpha = ease_out_cubic(t);
            let dx = (1.0 - ease_out_quint(t)) * ENTER_SLIDE_X;
            let dy = (1.0 - ease_out_cubic(t)) * ENTER_SLIDE_Y;
            (alpha, dx, dy, 1.0)
        }
        AnimPhase::Holding {
            accumulated_secs,
            last_tick,
        } => {
            let extra = if hovered {
                0.0
            } else {
                now.saturating_duration_since(last_tick).as_secs_f32()
            };
            let elapsed = (accumulated_secs + extra).clamp(0.0, HOLD_DURATION_SECS);
            let remaining = (1.0 - elapsed / HOLD_DURATION_SECS).clamp(0.0, 1.0);
            (1.0, 0.0, 0.0, remaining)
        }
        AnimPhase::Exiting {
            started_at,
            start_alpha,
            start_dx,
            start_dy,
        } => {
            let t = (now.saturating_duration_since(started_at).as_secs_f32() / EXIT_DURATION_SECS)
                .clamp(0.0, 1.0);
            let alpha = (start_alpha * (1.0 - ease_in_quad(t))).clamp(0.0, 1.0);
            let dx = start_dx + ease_in_cubic(t) * EXIT_SLIDE_X;
            let dy = start_dy + ease_in_quad(t) * EXIT_SLIDE_Y;
            (alpha, dx, dy, 0.0)
        }
        AnimPhase::Done => (0.0, EXIT_SLIDE_X, EXIT_SLIDE_Y, 0.0),
    }
}

fn sender_initial(from_name: &str, from_addr: &str) -> String {
    let source = if !from_name.trim().is_empty() {
        from_name.trim()
    } else {
        from_addr.trim()
    };
    source
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "M".to_string())
}

fn clamp_chars(s: &str, max_chars: usize) -> String {
    let cleaned: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = cleaned.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

/// GPU-accelerated (DirectX 11 + DirectComposition) desktop notification card
/// anchored in the bottom-right corner of the primary work area.
pub struct DesktopNotificationCard {
    slot: usize,
    card_id: u64,
    payload: DesktopNotificationPayload,
    shared_theme_mode: Arc<AtomicU8>,
    shared_locale: Arc<AtomicU8>,
    shared_low_perf: Arc<AtomicBool>,
    main_app: WeakEntity<IMailApp>,
    main_hwnd: Option<isize>,
    is_topmost: Arc<AtomicBool>,
    phase: AnimPhase,
    hold_timer_epoch: u64,
    hovered: bool,
    closed: bool,
    frame_pending: bool,
}

impl DesktopNotificationCard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        slot: usize,
        card_id: u64,
        payload: DesktopNotificationPayload,
        shared_theme_mode: Arc<AtomicU8>,
        shared_locale: Arc<AtomicU8>,
        shared_low_perf: Arc<AtomicBool>,
        main_app: WeakEntity<IMailApp>,
        main_hwnd: Option<isize>,
        self_hwnd: Option<isize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_topmost = Arc::new(AtomicBool::new(true));

        // Lightweight dynamic fullscreen guard (every 250ms while card is alive):
        // yields Z-order immediately if user enters a fullscreen app mid-notification.
        if let Some(hwnd) = self_hwnd {
            let topmost_flag = is_topmost.clone();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let still_alive = this
                        .update(cx, |this, _| !this.closed && this.phase != AnimPhase::Done)
                        .unwrap_or(false);
                    if !still_alive {
                        break;
                    }
                    let cur = topmost_flag.load(Ordering::Relaxed);
                    let next = platform_windows::sync_desktop_notification_zorder(hwnd, cur);
                    topmost_flag.store(next, Ordering::Relaxed);
                }
            })
            .detach();
        }

        if !shared_low_perf.load(Ordering::Relaxed) {
            Self::schedule_uncapped_frame(window, cx);
        }

        Self {
            slot,
            card_id,
            payload,
            shared_theme_mode,
            shared_locale,
            shared_low_perf,
            main_app,
            main_hwnd,
            is_topmost,
            phase: AnimPhase::Entering {
                started_at: Instant::now(),
            },
            hold_timer_epoch: 0,
            hovered: false,
            closed: false,
            frame_pending: false,
        }
    }

    fn arm_hold_dismiss_timer(&mut self, remaining_secs: f32, cx: &mut Context<Self>) {
        self.hold_timer_epoch = self.hold_timer_epoch.wrapping_add(1);
        let epoch = self.hold_timer_epoch;
        let wait = Duration::from_secs_f32(remaining_secs.max(0.01));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if this.hold_timer_epoch != epoch || this.hovered || this.closed {
                    return;
                }
                if matches!(this.phase, AnimPhase::Holding { .. }) {
                    this.phase = AnimPhase::Exiting {
                        started_at: Instant::now(),
                        start_alpha: 1.0,
                        start_dx: 0.0,
                        start_dy: 0.0,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Updates the initial topmost state and restarts the enter clock right after
    /// the HWND has been safely configured and revealed outside `App::open_window`.
    pub fn mark_revealed(&mut self, initially_topmost: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_topmost.store(initially_topmost, Ordering::Relaxed);
        self.hold_timer_epoch = self.hold_timer_epoch.wrapping_add(1);
        self.phase = AnimPhase::Entering {
            started_at: Instant::now(),
        };
        if !self.shared_low_perf.load(Ordering::Relaxed) {
            Self::schedule_uncapped_frame(window, cx);
        }
        cx.notify();
    }

    #[inline]
    fn schedule_uncapped_frame(window: &Window, cx: &Context<Self>) {
        let entity_id = cx.entity_id();
        window.on_next_frame(move |_, cx| cx.notify(entity_id));
    }

    fn schedule_next_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.shared_low_perf.load(Ordering::Relaxed) {
            Self::schedule_uncapped_frame(window, cx);
            return;
        }
        if self.frame_pending {
            return;
        }
        self.frame_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UI_FRAME_INTERVAL).await;
            let _ = this.update(cx, |this, cx| {
                this.frame_pending = false;
                if matches!(this.phase, AnimPhase::Entering { .. } | AnimPhase::Exiting { .. }) {
                    cx.notify();
                }
            });
        }).detach();
    }

    fn begin_exit(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, AnimPhase::Exiting { .. } | AnimPhase::Done) {
            return;
        }
        let now = Instant::now();
        let (alpha, dx, dy, _) = sample_phase(self.phase, now, self.hovered);
        self.phase = AnimPhase::Exiting {
            started_at: now,
            start_alpha: alpha,
            start_dx: dx,
            start_dy: dy,
        };
        cx.notify();
    }

    fn finish_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.phase = AnimPhase::Done;
        let slot = self.slot;
        let card_id = self.card_id;
        let main_app = self.main_app.clone();
        window.defer(cx, move |window, cx| {
            let _ = main_app.update(cx, |app, _cx| {
                app.release_desktop_notification_slot(slot, card_id);
            });
            window.remove_window();
        });
    }

    fn advance_animation(&mut self, now: Instant, cx: &mut Context<Self>) -> (f32, f32, f32, bool) {
        match self.phase {
            AnimPhase::Entering { started_at } => {
                let elapsed = now.saturating_duration_since(started_at).as_secs_f32();
                if elapsed >= ENTER_DURATION_SECS {
                    self.phase = AnimPhase::Holding {
                        accumulated_secs: 0.0,
                        last_tick: now,
                    };
                    if !self.hovered {
                        self.arm_hold_dismiss_timer(HOLD_DURATION_SECS, cx);
                    }
                    // Static during 5s hold -> 0% GPU/CPU until dismiss timer fires!
                    (1.0, 0.0, 0.0, false)
                } else {
                    let (a, dx, dy, _) = sample_phase(self.phase, now, self.hovered);
                    (a, dx, dy, true)
                }
            }
            AnimPhase::Holding {
                mut accumulated_secs,
                last_tick,
            } => {
                if !self.hovered {
                    accumulated_secs += now.saturating_duration_since(last_tick).as_secs_f32();
                }
                if accumulated_secs >= HOLD_DURATION_SECS {
                    self.phase = AnimPhase::Exiting {
                        started_at: now,
                        start_alpha: 1.0,
                        start_dx: 0.0,
                        start_dy: 0.0,
                    };
                    (1.0, 0.0, 0.0, true)
                } else {
                    self.phase = AnimPhase::Holding {
                        accumulated_secs,
                        last_tick: now,
                    };
                    (1.0, 0.0, 0.0, false)
                }
            }
            AnimPhase::Exiting { started_at, .. } => {
                let elapsed = now.saturating_duration_since(started_at).as_secs_f32();
                if elapsed >= EXIT_DURATION_SECS {
                    self.phase = AnimPhase::Done;
                    (0.0, EXIT_SLIDE_X, EXIT_SLIDE_Y, false)
                } else {
                    let (a, dx, dy, _) = sample_phase(self.phase, now, self.hovered);
                    (a, dx, dy, true)
                }
            }
            AnimPhase::Done => (0.0, EXIT_SLIDE_X, EXIT_SLIDE_Y, false),
        }
    }
}

impl Render for DesktopNotificationCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let (alpha, dx, dy, keep_animating) = self.advance_animation(now, cx);

        if self.phase == AnimPhase::Done {
            self.finish_and_close(window, cx);
            return div().size_full().into_any_element();
        }

        if keep_animating {
            self.schedule_next_frame(window, cx);
        }

        // Lock-free theme & locale sync (never borrows IMailApp during render/open_window)
        let theme_mode = decode_theme_mode(self.shared_theme_mode.load(Ordering::Relaxed));
        let locale = decode_locale(self.shared_locale.load(Ordering::Relaxed));

        let (p, is_dark) = Palette::resolve(theme_mode, window.appearance());
        let zh = locale == Locale::ZhCn;

        let sender_display = if !self.payload.from_name.trim().is_empty() {
            self.payload.from_name.trim().to_string()
        } else if !self.payload.from_addr.trim().is_empty() {
            self.payload.from_addr.trim().to_string()
        } else if zh {
            "新邮件".to_string()
        } else {
            "New Mail".to_string()
        };

        let subject_display = if !self.payload.subject.trim().is_empty() {
            self.payload.subject.trim().to_string()
        } else if zh {
            "（无主题）".to_string()
        } else {
            "(No Subject)".to_string()
        };

        let snippet_display = if !self.payload.snippet.trim().is_empty() {
            clamp_chars(&self.payload.snippet, 88)
        } else {
            self.payload.account_email.clone()
        };

        let avatar_path = self
            .payload
            .avatar_path
            .as_ref()
            .filter(|path| path.exists())
            .cloned();
        let initial = sender_initial(&self.payload.from_name, &self.payload.from_addr);

        let shadow_ambient_a = (if is_dark { 0.42 } else { 0.12 }) * alpha;
        let shadow_key_a = (if is_dark { 0.28 } else { 0.08 }) * alpha;
        let hairline = if is_dark {
            rgba(0xFFFFFF18)
        } else {
            rgba(0x00000010)
        };

        let avatar_widget = div()
            .relative()
            .size(px(38.0))
            .flex_shrink_0()
            .child(if let Some(path) = avatar_path {
                img(path)
                    .size(px(38.0))
                    .rounded(px(999.0))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                div()
                    .size(px(38.0))
                    .rounded(px(999.0))
                    .bg(p.bg_field)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_primary)
                    .child(initial)
                    .into_any_element()
            })
            .child(
                div()
                    .absolute()
                    .right(px(-2.0))
                    .bottom(px(-2.0))
                    .size(px(17.0))
                    .rounded(px(999.0))
                    .bg(p.bg_surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(provider_avatar(self.payload.provider, is_dark, p)),
            );

        let card = div()
            .id("desktop-notif-card")
            .absolute()
            .left(px(NOTIF_PAD_LEFT + dx))
            .top(px(NOTIF_PAD_TOP + dy))
            .w(px(NOTIF_CARD_W))
            .h(px(NOTIF_CARD_H))
            .rounded(px(14.0))
            .bg(p.bg_surface)
            .border_1()
            .border_color(hairline)
            .shadow(vec![
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, shadow_ambient_a),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(12.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, shadow_key_a),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(4.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ])
            .opacity(alpha)
            .overflow_hidden()
            .cursor_pointer()
            .flex()
            .flex_col()
            .justify_between()
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                if this.hovered != *hovered {
                    let now = Instant::now();
                    let mut resume_remaining: Option<f32> = None;
                    if let AnimPhase::Holding {
                        accumulated_secs,
                        last_tick,
                    } = this.phase
                    {
                        let acc = if !this.hovered {
                            (accumulated_secs
                                + now.saturating_duration_since(last_tick).as_secs_f32())
                            .min(HOLD_DURATION_SECS)
                        } else {
                            accumulated_secs
                        };
                        this.phase = AnimPhase::Holding {
                            accumulated_secs: acc,
                            last_tick: now,
                        };
                        if *hovered {
                            // Cancel pending dismiss timer while hovered
                            this.hold_timer_epoch = this.hold_timer_epoch.wrapping_add(1);
                        } else {
                            resume_remaining = Some((HOLD_DURATION_SECS - acc).max(0.05));
                        }
                    }
                    this.hovered = *hovered;
                    if let Some(rem) = resume_remaining {
                        this.arm_hold_dismiss_timer(rem, cx);
                    }
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                let msg_id = this.payload.msg_id.clone();
                if let Some(h) = this.main_hwnd {
                    platform_windows::show_window_by_hwnd(h);
                }
                if let Some(id) = msg_id {
                    let _ = this.main_app.update(cx, |app, cx| {
                        app.open_message_from_notification(&id, cx);
                    });
                }
                this.begin_exit(cx);
            }))
            // Main body (clean planar card without progress bar)
            .child(
                div()
                    .size_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .flex()
                    .items_start()
                    .gap(px(11.0))
                    .child(div().pt(px(2.0)).child(avatar_widget))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            // Row 1: unread dot + sender name + time + close
                            .child(
                                div()
                                    .h(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .size(px(6.0))
                                                    .rounded(px(999.0))
                                                    .bg(p.accent_green)
                                                    .flex_shrink_0(),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.text_primary)
                                                    .truncate()
                                                    .child(sender_display),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .flex_shrink_0()
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(p.text_muted)
                                                    .child(if zh { "刚刚" } else { "Just now" }),
                                            )
                                            .child(
                                                div()
                                                    .id("desktop-notif-close")
                                                    .size(px(20.0))
                                                    .rounded(px(6.0))
                                                    .hover(|st| st.bg(p.bg_hover))
                                                    .active(|st| st.bg(p.bg_selected))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .child(lucide_icon(
                                                        IconName::X,
                                                        11.5,
                                                        p.text_muted,
                                                    ))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, _, cx| {
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(
                                                        |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.begin_exit(cx);
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            // Row 2: Subject
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text_primary)
                                    .truncate()
                                    .child(subject_display),
                            )
                            // Row 3: Compact 2-line preview snippet
                            .child(
                                div()
                                    .w_full()
                                    .h(px(30.0))
                                    .overflow_hidden()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .text_color(p.text_secondary)
                                    .child(snippet_display),
                            ),
                    ),
            );

        // Fully transparent DirectComposition canvas hosting the GPU-animated card
        div()
            .relative()
            .size_full()
            .bg(rgba(0x00000000))
            .overflow_hidden()
            .child(card)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn nonlinear_easing_endpoints_and_monotonicity() {
        assert!((ease_out_quint(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out_quint(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out_quint(0.25) > 0.70); // fast initial arrival, smooth deceleration
        assert!((ease_in_cubic(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_in_cubic(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_in_cubic(0.5) < 0.2); // smooth slow departure, fast finish
    }

    #[::core::prelude::v1::test]
    fn hold_duration_is_exactly_five_seconds() {
        assert!((HOLD_DURATION_SECS - 5.0).abs() < 1e-6);
        let t0 = Instant::now();
        let phase = AnimPhase::Holding {
            accumulated_secs: 2.5,
            last_tick: t0,
        };
        let (alpha, dx, dy, rem) = sample_phase(phase, t0, false);
        assert!((alpha - 1.0).abs() < 1e-6);
        assert!(dx.abs() < 1e-6);
        assert!(dy.abs() < 1e-6);
        assert!((rem - 0.5).abs() < 1e-6);
    }
}
