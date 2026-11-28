#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod i18n;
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

/// Single-file embedded asset source: serves custom iMail brand icon + all bundled Lucide icons.
struct IMailAssets;

impl AssetSource for IMailAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "imail/logo.png" {
            return Ok(Some(Cow::Borrowed(IMAIL_LOGO_PNG)));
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
    allow_multi: bool,
}

fn parse_args() -> LaunchArgs {
    let mut args = LaunchArgs {
        width: 1280.0,
        height: 820.0,
        theme: None,
        view: None,
        allow_multi: false,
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
            "--allow-multi" => {
                args.allow_multi = true;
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
    let launch = parse_args();

    let data_dir = platform_windows::resolve_persistent_data_dir()
        .expect("Failed to initialize persistent data directory");
    platform_windows::warn_if_on_c_drive(&data_dir);

    let _ = tracing_subscriber::fmt()
        .with_env_filter("imail=info,sync=info,warn")
        .try_init();

    #[cfg(windows)]
    let _single_instance = match platform_windows::SingleInstanceGuard::acquire(launch.allow_multi) {
        Ok(Some(g)) => Some(g),
        Ok(None) if !launch.allow_multi => {
            info!("iMail is already running; restored existing window.");
            return;
        }
        _ => None,
    };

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

    let creds = Arc::new(CredentialStore::new(&data_dir));
    let sync_manager = Arc::new(SyncManager::new());

    if let Ok(accounts) = db.list_accounts() {
        for acc in accounts {
            sync_manager.spawn_account_actor(&rt_handle, acc, db.clone(), creds.clone());
        }
    }

    #[cfg(windows)]
    let tray = platform_windows::SystemTrayHandle::create().ok().map(Arc::new);
    #[cfg(not(windows))]
    let tray: Option<Arc<()>> = None;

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
            let tray_flag = minimize_to_tray.clone();
            let quit_flag = quit_requested.clone();
            let tray_handle = tray.clone();

            cx.spawn(async move |cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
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

                        // Intercept close button: hide to system tray unless user explicitly chose Quit!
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
                            IMailApp::new(
                                db_clone,
                                creds_clone,
                                sync_clone,
                                rt_clone,
                                data_dir_clone,
                                init_theme,
                                init_view,
                                hwnd,
                                tray_flag,
                                quit_flag,
                                tray_handle,
                                window,
                                cx,
                            )
                        });
                        cx.new(|cx| Root::new(view, window, cx))
                    },
                )
                .expect("failed to open iMail window");
            })
            .detach();
        });

    sync_for_shutdown.shutdown();
    drop(rt);
}
