use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

const TRAY_ICON_RGBA: &[u8] = include_bytes!("../../../assets/imail-tray-32.rgba");

/// Resolves the persistent non-C: data directory (`<NonCDrive>:\iMailData`).
/// Kept OUTSIDE the executable's directory so upgrading, downgrading, moving,
/// or uninstalling `iMail.exe` NEVER deletes user mail cache, settings, or vault data.
pub fn resolve_persistent_data_dir() -> Result<PathBuf> {
    if let Ok(override_dir) = std::env::var("IMAIL_DATA_DIR") {
        let p = PathBuf::from(override_dir);
        std::fs::create_dir_all(&p)?;
        return Ok(p);
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(drive_root) = extract_non_c_drive_root(&exe) {
            let candidate = drive_root.join("iMailData");
            if std::fs::create_dir_all(&candidate).is_ok() {
                return Ok(candidate);
            }
        }
    }

    #[cfg(windows)]
    {
        for letter in b'D'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            if root.exists() {
                let candidate = root.join("iMailData");
                if std::fs::create_dir_all(&candidate).is_ok() {
                    return Ok(candidate);
                }
            }
        }
    }

    let exe = std::env::current_exe()?;
    let fallback = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Cannot determine executable directory"))?
        .join("iMailData");
    std::fs::create_dir_all(&fallback)?;
    Ok(fallback)
}

fn extract_non_c_drive_root(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        if drive.is_ascii_alphabetic() && drive != 'C' {
            return Some(PathBuf::from(format!("{drive}:\\")));
        }
    }
    None
}

/// Hides a Win32 window to the system tray without terminating the app.
pub fn hide_window_by_hwnd(hwnd_raw: isize) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        unsafe {
            let _ = ShowWindow(HWND(hwnd_raw as *mut _), SW_HIDE);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd_raw;
    }
}

/// Restores and focuses a Win32 window hidden in the tray or minimized.
pub fn show_window_by_hwnd(hwnd_raw: isize) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut _);
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd_raw;
    }
}

/// Sets the Win32 window title (even on frameless transparent titlebar windows)
/// so taskbar, Alt+Tab, and single-instance wake-up can identify the window cleanly.
pub fn set_window_title_by_hwnd(hwnd_raw: isize, title: &str) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::SetWindowTextW;
        use windows::core::PCWSTR;
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SetWindowTextW(HWND(hwnd_raw as *mut _), PCWSTR(wide.as_ptr()));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd_raw, title);
    }
}

/// Finds an already-running iMail window (even if hidden in tray) and wakes it up.
pub fn focus_existing_imail_window() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
        use windows::core::PCWSTR;
        let title: Vec<u16> = "iMail\0".encode_utf16().collect();
        unsafe {
            if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
                if !hwnd.0.is_null() {
                    show_window_by_hwnd(hwnd.0 as isize);
                }
            }
        }
    }
}

/// Checks whether iMail is registered in HKCU\Software\Microsoft\Windows\CurrentVersion\Run.
pub fn is_auto_start_enabled() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
            RegQueryValueExW,
        };
        use windows::core::PCWSTR;

        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
            .encode_utf16()
            .collect();
        let val_name: Vec<u16> = "iMail\0".encode_utf16().collect();
        let mut hkey = HKEY::default();
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                return false;
            }
            let mut vtype = REG_VALUE_TYPE::default();
            let mut size = 0u32;
            let exists = RegQueryValueExW(
                hkey,
                PCWSTR(val_name.as_ptr()),
                None,
                Some(&mut vtype),
                None,
                Some(&mut size),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            exists
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Enables or disables Windows login auto-start for the current user (no admin required).
pub fn set_auto_start_enabled(enabled: bool) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
            RegOpenKeyExW, RegSetValueExW,
        };
        use windows::core::PCWSTR;

        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
            .encode_utf16()
            .collect();
        let val_name: Vec<u16> = "iMail\0".encode_utf16().collect();
        let mut hkey = HKEY::default();

        unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_WRITE,
                &mut hkey,
            )
            .ok()?;

            let res = if enabled {
                let exe = std::env::current_exe()?;
                let cmd = format!("\"{}\"", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes)).ok()
            } else {
                let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
                Ok(())
            };
            let _ = RegCloseKey(hkey);
            res?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
}

/// Safely opens an http/https URL in the user's default system browser.
pub fn open_external_url(raw_url: &str) -> Result<()> {
    let parsed = url::Url::parse(raw_url)?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => bail!("Blocked unsupported URL scheme: {other}"),
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", parsed.as_str()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        bail!("Only Windows is supported")
    }
}

/// Sends a lightweight Windows notification (non-blocking, no admin required).
pub fn show_windows_notification(title: &str, body: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let t = title.replace('\'', " ");
        let b = body.replace('\'', " ");
        let script = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
             $tpl = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
             $nodes = $tpl.GetElementsByTagName('text'); \
             $nodes.Item(0).AppendChild($tpl.CreateTextNode('{t}')) > $null; \
             $nodes.Item(1).AppendChild($tpl.CreateTextNode('{b}')) > $null; \
             $toast = [Windows.UI.Notifications.ToastNotification]::new($tpl); \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('iMail').Show($toast)"
        );
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = (title, body);
    }
}

#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl SingleInstanceGuard {
    pub fn acquire(allow_multiple: bool) -> Result<Option<Self>> {
        if allow_multiple {
            return Ok(None);
        }
        use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::PCWSTR;

        let name: Vec<u16> = "Local\\iMailSingleInstanceMutex\0"
            .encode_utf16()
            .collect();
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
                focus_existing_imail_window();
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    OpenContextMenu,
}

/// Computes a taskbar-safe logical (x, y) origin for a compact popup menu right above the cursor.
pub fn popup_origin_near_cursor(width_logical: f32, height_logical: f32, scale_factor: f32) -> (f32, f32) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            SystemParametersInfoW,
        };
        let scale = scale_factor.max(1.0);
        let mut pt = POINT::default();
        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        let cx = pt.x as f32 / scale;
        let cy = pt.y as f32 / scale;
        let wl = work.left as f32 / scale;
        let wt = work.top as f32 / scale;
        let wr = work.right as f32 / scale;
        let wb = work.bottom as f32 / scale;

        let x = (cx - width_logical * 0.5).clamp(wl + 8.0, (wr - width_logical - 8.0).max(wl + 8.0));
        let y = (cy - height_logical - 10.0).clamp(wt + 8.0, (wb - height_logical - 8.0).max(wt + 8.0));
        return (x, y);
    }
    #[cfg(not(windows))]
    {
        let _ = (width_logical, height_logical, scale_factor);
        (100.0, 100.0)
    }
}

#[cfg(windows)]
pub struct SystemTrayHandle {
    _tray: tray_icon::TrayIcon,
}

#[cfg(windows)]
impl SystemTrayHandle {
    pub fn create() -> Result<Self> {
        use tray_icon::{Icon, TrayIconBuilder};

        let icon = Icon::from_rgba(TRAY_ICON_RGBA.to_vec(), 32, 32)?;

        // No legacy Win32 TrackPopupMenu attached — right-click opens our custom theme-synced GPUI popup!
        let tray = TrayIconBuilder::new()
            .with_tooltip("iMail")
            .with_icon(icon)
            .build()?;

        info!("Windows system tray initialized (custom GPUI popup menu mode)");
        Ok(Self { _tray: tray })
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
            match ev {
                tray_icon::TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                }
                | tray_icon::TrayIconEvent::DoubleClick {
                    button: tray_icon::MouseButton::Left,
                    ..
                } => return Some(TrayAction::ShowWindow),
                tray_icon::TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Right,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                } => return Some(TrayAction::OpenContextMenu),
                _ => {}
            }
        }
        None
    }
}

pub fn warn_if_on_c_drive(path: &std::path::Path) {
    if let Some(s) = path.to_str() {
        if s.to_ascii_uppercase().starts_with("C:") {
            warn!("Data directory {} is on C: drive!", s);
        }
    }
}
