#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod updater;

mod i18n;
mod link_safety;
mod ui;

use domain::ThemeMode;
use gpui_kit::assets::AllAssets;
use gpui_kit::component::Root;
use gpui_kit::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use security::CredentialStore;
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use storage::MailDatabase;
use sync_engine::SyncManager;
use tracing::info;
use ui::shell::IMailApp;

const IMAIL_LOGO_PNG: &[u8] = include_bytes!("../assets/imail-icon-64.png");
const PROVIDER_GOOGLE_SVG: &[u8] = include_bytes!("../assets/providers/google.svg");
const PROVIDER_QQ_SVG: &[u8] = include_bytes!("../assets/providers/qq.svg");
const PROVIDER_OUTLOOK_SVG: &[u8] = include_bytes!("../assets/providers/outlook.svg");
const PROVIDER_NETEASE_SVG: &[u8] = include_bytes!("../assets/providers/netease.svg");
const PROVIDER_ICLOUD_SVG: &[u8] = include_bytes!("../assets/providers/icloud.svg");
const PROVIDER_CHINA_MOBILE_SVG: &[u8] = include_bytes!("../assets/providers/china_mobile.svg");
const PROVIDER_IMAP_SVG: &[u8] = include_bytes!("../assets/providers/imap.svg");

/// Single-file embedded asset source: serves custom iMail brand icon, provider SVGs, + bundled Lucide icons.
struct IMailAssets;

impl AssetSource for IMailAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let embedded = match path {
            "imail/logo.png" => Some(IMAIL_LOGO_PNG),
            "providers/google.svg" => Some(PROVIDER_GOOGLE_SVG),
            "providers/qq.svg" => Some(PROVIDER_QQ_SVG),
            "providers/outlook.svg" => Some(PROVIDER_OUTLOOK_SVG),
            "providers/netease.svg" => Some(PROVIDER_NETEASE_SVG),
            "providers/icloud.svg" => Some(PROVIDER_ICLOUD_SVG),
            "providers/china_mobile.svg" => Some(PROVIDER_CHINA_MOBILE_SVG),
            "providers/imap.svg" => Some(PROVIDER_IMAP_SVG),
            _ => None,
        };
        if let Some(bytes) = embedded {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

struct LaunchArgs {
    width: f32,
    height: f32,
    theme: Option<ThemeMode>,
    view: Option<String>,
    open_msg_id: Option<String>,
    allow_multi: bool,
    silent_startup: bool,
}

fn parse_args() -> LaunchArgs {
    let mut args = LaunchArgs {
        width: 1280.0,
        height: 820.0,
        theme: None,
        view: None,
        open_msg_id: None,
        allow_multi: false,
        silent_startup: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--width" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<f32>().ok()) {
                    args.width = v.max(900.0);
                }
            }
            "--height" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<f32>().ok()) {
                    args.height = v.max(620.0);
                }
            }
            "--theme" => {
                if let Some(v) = it.next() {
                    args.theme = match v.to_ascii_lowercase().as_str() {
                        "auto" => Some(ThemeMode::Auto),
                        "dark" => Some(ThemeMode::Dark),
                        "light" => Some(ThemeMode::Light),
                        _ => None,
                    };
                }
            }
            "--view" => {
                args.view = it.next();
            }
            "--open-url" => {
                if let Some(raw_url) = it.next() {
                    args.open_msg_id = platform_windows::parse_open_msg_id_from_url(&raw_url);
                }
            }
            "--allow-multi" => {
                args.allow_multi = true;
            }
            "--silent-startup" => {
                args.silent_startup = true;
            }
            other if other.starts_with("imail://") => {
                args.open_msg_id = platform_windows::parse_open_msg_id_from_url(other);
            }
            _ => {}
        }
    }
    args
}

fn extract_win32_hwnd(window: &Window) -> Option<isize> {
    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        if let RawWindowHandle::Win32(h) = handle.as_raw() {
            return Some(h.hwnd.get());
        }
    }
    None
}

fn main() {
    #[cfg(windows)]
    let (update_ready, update_failed) = {
        let mut args = std::env::args_os().skip(1);
        match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
            Some("--install-update") => {
                if let Err(error) = updater::run_installer(args) {
                    eprintln!("{error:#}");
                }
                return;
            }
            Some(mode @ ("--update-ready" | "--update-failed")) => (
                args.next().map(std::path::PathBuf::from).zip(
                    args.next()
                        .and_then(|arg| arg.to_str()?.parse::<u32>().ok()),
                ),
                mode == "--update-failed",
            ),
            _ => (None, false),
        }
    };
    let launch = parse_args();
    let silent_startup = launch.silent_startup && launch.open_msg_id.is_none();

    let data_dir = platform_windows::resolve_persistent_data_dir()
        .expect("Failed to initialize persistent data directory");
    platform_windows::warn_if_on_c_drive(&data_dir);

    let _ = tracing_subscriber::fmt()
        .with_env_filter("imail=info,sync=info,warn")
        .try_init();

    // If invoked via Windows Notification Center click (`imail://open?msg=...`),
    // write pending message ID BEFORE single-instance wakeup so the running window opens it directly!
    if let Some(ref msg_id) = launch.open_msg_id {
        platform_windows::write_pending_open_msg(&data_dir, msg_id);
    }

    #[cfg(windows)]
    let _single_instance = match platform_windows::SingleInstanceGuard::acquire(
        launch.allow_multi,
        !silent_startup,
    ) {
        Ok(Some(g)) => Some(g),
        Ok(None) if !launch.allow_multi => {
            info!("iMail is already running.");
            return;
        }
        _ => None,
    };

    // Consume our own pending IPC file on cold start so we handle it via `initial_open_msg` once
    let _ = platform_windows::consume_pending_open_msg(&data_dir);

    // Register AUMID (with iMail AppIcon) and `imail://` protocol handler in HKCU (zero admin needed)
    if !launch.allow_multi {
        let _ = platform_windows::register_windows_toast_and_protocol(&data_dir);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("imail-sync")
        .build()
        .expect("Failed to build Tokio runtime");
    let rt_handle = rt.handle().clone();

    let db = MailDatabase::open(data_dir.join("imail.sqlite"))
        .expect("Failed to open local SQLite FTS5 database");

    let init_settings = db.load_settings().unwrap_or_default();
    let minimize_to_tray = Arc::new(AtomicBool::new(init_settings.minimize_to_tray_on_close));
    let quit_requested = Arc::new(AtomicBool::new(false));

    let initial_poll_secs = if init_settings.default_poll_interval_secs >= 300 {
        30
    } else {
        init_settings.default_poll_interval_secs
    };
    let creds = Arc::new(CredentialStore::new(&data_dir));
    let sync_manager = Arc::new(SyncManager::with_poll_interval(initial_poll_secs));

    #[cfg(windows)]
    let tray = platform_windows::SystemTrayHandle::create().ok().map(Arc::new);
    #[cfg(not(windows))]
    let tray: Option<Arc<()>> = None;
    let start_hidden = silent_startup && tray.is_some();

    let sync_for_shutdown = sync_manager.clone();

    gpui_kit::application()
        .with_assets(IMailAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let bounds = Bounds::centered(None, size(px(launch.width), px(launch.height)), cx);
            let db_clone = db.clone();
            let creds_clone = creds.clone();
            let sync_clone = sync_manager.clone();
            let rt_clone = rt_handle.clone();
            let data_dir_clone = data_dir.clone();
            let init_theme = launch.theme;
            let init_view = launch.view.clone();
            let init_open_msg = launch.open_msg_id.clone();
            let tray_flag = minimize_to_tray.clone();
            let quit_flag = quit_requested.clone();
            let tray_handle = tray.clone();
            #[cfg(windows)]
            let update_ready = update_ready.clone();

            cx.spawn(async move |cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: !start_hidden,
                        focus: !start_hidden,
                        window_min_size: Some(size(px(900.0), px(620.0))),
                        titlebar: Some(TitlebarOptions {
                            title: None,
                            appears_transparent: true,
                            traffic_light_position: None,
                        }),
                        ..Default::default()
                    },
                    |window, cx| {
                        let hwnd = extract_win32_hwnd(window);
                        if let Some(h) = hwnd {
                            platform_windows::set_window_title_by_hwnd(h, "iMail");
                        }

                        let tray_flag_close = tray_flag.clone();
                        let quit_flag_close = quit_flag.clone();
                        window.on_window_should_close(cx, move |_window, _cx| {
                            if quit_flag_close.load(Ordering::Relaxed) {
                                return true;
                            }
                            if tray_flag_close.load(Ordering::Relaxed) {
                                if let Some(h) = hwnd {
                                    platform_windows::hide_window_by_hwnd(h);
                                    return false;
                                }
                            }
                            true
                        });

                        let view = cx.new(|cx| {
                            if start_hidden {
                                // The first native tray restore must apply GPUI's saved window placement.
                                let mut initial_restore = true;
                                cx.observe_window_activation(window, move |_, window, _| {
                                    if initial_restore && window.is_window_active() {
                                        initial_restore = false;
                                        window.activate_window();
                                    }
                                })
                                .detach();
                            }
                            let mut app = IMailApp::new(
                                db_clone,
                                creds_clone,
                                sync_clone,
                                rt_clone,
                                data_dir_clone,
                                init_theme,
                                init_view,
                                init_open_msg,
                                hwnd,
                                tray_flag,
                                quit_flag,
                                tray_handle,
                                window,
                                cx,
                            );
                            #[cfg(windows)]
                            if update_ready.is_some() || update_failed {
                                app.show_update_result(!update_failed, cx);
                            }
                            app
                        });
                        cx.new(|cx| Root::new(view, window, cx))
                    },
                )
                .expect("failed to open iMail window");
                #[cfg(windows)]
                if let Some((directory, installer_pid)) = update_ready {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                    updater::finish_restart(directory, installer_pid, !update_failed);
                }
            })
            .detach();
        });

    sync_for_shutdown.shutdown();
    drop(rt);
}
