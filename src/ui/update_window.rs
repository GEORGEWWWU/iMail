use crate::ui::theme::{Palette, lucide_icon};
use crate::updater::{self, Progress, Update};
use domain::{Locale, ThemeMode};
use gpui_kit::assets::IconName;
use gpui_kit::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(super) struct UpdateWindow {
    release: Update,
    locale: Locale,
    theme: ThemeMode,
    runtime: tokio::runtime::Handle,
    quit: Arc<AtomicBool>,
    ignore: Box<dyn Fn(&mut App) -> bool>,
    cancelled: Arc<AtomicBool>,
    state: State,
}

enum State {
    Available,
    Downloading(Progress),
    Cancelled,
    Failed,
    Restarting,
}

impl Drop for UpdateWindow {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl UpdateWindow {
    pub(super) fn new(
        release: Update,
        locale: Locale,
        theme: ThemeMode,
        runtime: tokio::runtime::Handle,
        quit: Arc<AtomicBool>,
        ignore: impl Fn(&mut App) -> bool + 'static,
    ) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        Self {
            release,
            locale,
            theme,
            runtime,
            quit,
            ignore: Box::new(ignore),
            cancelled,
            state: State::Available,
        }
    }

    fn text(&self, chinese: &'static str, english: &'static str) -> &'static str {
        if self.locale == Locale::ZhCn {
            chinese
        } else {
            english
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Downloading(_) | State::Restarting) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancelled = cancelled.clone();
        self.state = State::Downloading(Progress::default());
        let release = self.release.clone();
        let worker_cancelled = cancelled.clone();
        let (tx, mut rx) = tokio::sync::watch::channel(Progress::default());
        let worker = self.runtime.spawn_blocking(move || {
            updater::download(&release, &worker_cancelled, |progress| {
                let _ = tx.send(progress);
            })
        });
        cx.spawn(async move |view, cx| {
            loop {
                if worker.is_finished() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if rx.has_changed().unwrap_or(false) {
                    let progress = *rx.borrow_and_update();
                    let _ = view.update(cx, |this, cx| {
                        if Arc::ptr_eq(&this.cancelled, &cancelled)
                            && !cancelled.load(Ordering::Relaxed)
                        {
                            this.state = State::Downloading(progress);
                            cx.notify();
                        }
                    });
                }
            }
            let outcome = worker
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update(cx, |this, cx| {
                if !Arc::ptr_eq(&this.cancelled, &cancelled) || cancelled.load(Ordering::Relaxed) {
                    return;
                }
                match outcome.and_then(|staged| staged.start_installer()) {
                    Ok(()) => {
                        this.state = State::Restarting;
                        this.quit.store(true, Ordering::Relaxed);
                        cx.quit();
                    }
                    Err(error) => {
                        tracing::warn!(%error, "iMail update failed");
                        this.state = State::Failed;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.state = State::Cancelled;
        cx.notify();
    }
}

fn button(id: &'static str, label: &'static str, primary: bool, palette: Palette) -> Stateful<Div> {
    let background = if primary {
        palette.accent_green
    } else {
        palette.bg_field
    };
    let hover = if primary {
        palette.accent_green_hover
    } else {
        palette.bg_hover
    };
    div()
        .id(id)
        .h(px(38.0))
        .px(px(15.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(background)
        .hover(move |style| style.bg(hover))
        .cursor_pointer()
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if primary {
            rgb(0xFFFFFF)
        } else {
            palette.text_primary
        })
        .child(label)
}

fn file_size(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

impl Render for UpdateWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, _) = Palette::resolve(self.theme, window.appearance());
        let title = match self.state {
            State::Available => self.text("发现 iMail 新版本", "An iMail update is available"),
            State::Downloading(progress) if progress.verifying => {
                self.text("正在验证更新", "Verifying the update")
            }
            State::Downloading(_) => self.text("正在下载更新", "Downloading the update"),
            State::Cancelled => self.text("更新已取消", "Update cancelled"),
            State::Failed => self.text("更新未能完成", "The update could not finish"),
            State::Restarting => self.text("正在重启 iMail", "Restarting iMail"),
        };
        let version = format!(
            "v{}  →  v{}",
            updater::display_version(),
            self.release.version
        );
        let description = match self.state {
            State::Available => self.text("从 GitHub 下载并安装。完成后 iMail 会自动打开。", "Download and install from GitHub. iMail will reopen automatically."),
            State::Cancelled => self.text("你可以继续使用当前版本，或重新下载更新。", "Keep using this version or download the update again."),
            State::Failed => self.text("当前版本仍可使用。请检查网络和安装目录权限后重试。", "Your current version is available. Check the connection and install directory permissions, then retry."),
            State::Downloading(_) | State::Restarting => "",
        };
        let progress = if let State::Downloading(progress) = self.state {
            let ratio = progress.downloaded as f32 / self.release.size as f32;
            let speed = if progress.verifying {
                self.text("校验 SHA-256", "Checking SHA-256").to_owned()
            } else {
                format!("{}/s", file_size(progress.bytes_per_second))
            };
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(12.0))
                            .text_color(p.text_secondary)
                            .child(format!(
                                "{} / {}",
                                file_size(progress.downloaded),
                                file_size(self.release.size)
                            ))
                            .child(format!("{:.0}%  ·  {speed}", ratio * 100.0)),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(p.bg_field)
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(relative(ratio.min(1.0)))
                                    .h_full()
                                    .bg(p.accent_green),
                            ),
                    ),
            )
        } else {
            None
        };
        let mut actions = div().flex().items_center().justify_end().gap(px(8.0));
        match self.state {
            State::Downloading(_) => {
                actions = actions.child(
                    button(
                        "cancel-update",
                        self.text("取消更新", "Cancel update"),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                );
            }
            State::Restarting => {}
            _ => {
                if matches!(self.state, State::Available) {
                    actions = actions.child(
                        button(
                            "skip-update",
                            self.text("忽略此版本", "Skip this version"),
                            false,
                            p,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if (this.ignore)(cx) {
                                window.remove_window();
                            }
                        })),
                    );
                }
                actions = actions
                    .child(
                        button("close-update", self.text("关闭", "Close"), false, p)
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        button(
                            "install-update",
                            if matches!(self.state, State::Available) {
                                self.text("一键更新", "Update now")
                            } else {
                                self.text("重新下载", "Download again")
                            },
                            true,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    );
            }
        }
        div()
            .size_full()
            .bg(p.bg_surface)
            .text_color(p.text_primary)
            .flex()
            .flex_col()
            .justify_between()
            .px(px(24.0))
            .pt(px(22.0))
            .pb(px(20.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .size(px(43.0))
                                    .rounded(px(11.0))
                                    .bg(p.accent_green_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(lucide_icon(IconName::Download, 21.0, p.accent_green)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(p.text_secondary)
                                            .child(version),
                                    ),
                            ),
                    )
                    .children(progress)
                    .children((!description.is_empty()).then(|| {
                        div()
                            .text_size(px(13.0))
                            .text_color(p.text_secondary)
                            .child(description)
                    })),
            )
            .child(actions)
    }
}
