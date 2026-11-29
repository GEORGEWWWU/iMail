use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

const TRAY_ICON_RGBA: &[u8] = include_bytes!("../../../assets/imail-tray-32.rgba");
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/imail-icon-256.png");
pub const IMAIL_AUMID: &str = "iMail.Desktop";

const SOUND_OUTLOOK_WAV: &[u8] = include_bytes!("../../../assets/sounds/outlook.wav");
const SOUND_APPLE_MAIL_WAV: &[u8] = include_bytes!("../../../assets/sounds/apple_mail.wav");
const SOUND_GMAIL_WAV: &[u8] = include_bytes!("../../../assets/sounds/gmail.wav");
const SOUND_GOOGLE_PIZZICATO_WAV: &[u8] = include_bytes!("../../../assets/sounds/google_pizzicato.wav");
const SOUND_TEAMS_WAV: &[u8] = include_bytes!("../../../assets/sounds/teams.wav");

#[derive(Debug, Clone, Copy)]
pub struct SoundPreset {
    pub id: &'static str,
    pub label_zh: &'static str,
    pub label_en: &'static str,
}

pub const NOTIFICATION_SOUNDS: &[SoundPreset] = &[
    SoundPreset {
        id: "outlook",
        label_zh: "Outlook 官方",
        label_en: "Outlook Official",
    },
    SoundPreset {
        id: "apple_mail",
        label_zh: "Apple Mail 官方",
        label_en: "Apple Mail",
    },
    SoundPreset {
        id: "gmail",
        label_zh: "Gmail / Google",
        label_en: "Gmail / Google",
    },
    SoundPreset {
        id: "google_pizzicato",
        label_zh: "Google 拨弦",
        label_en: "Google Pizzicato",
    },
    SoundPreset {
        id: "teams",
        label_zh: "Microsoft 消息",
        label_en: "Microsoft Chime",
    },
];

fn sound_wav_bytes(sound_id: &str) -> &'static [u8] {
    match sound_id {
        "apple_mail" => SOUND_APPLE_MAIL_WAV,
        "gmail" => SOUND_GMAIL_WAV,
        "google_pizzicato" => SOUND_GOOGLE_PIZZICATO_WAV,
        "teams" => SOUND_TEAMS_WAV,
        _ => SOUND_OUTLOOK_WAV,
    }
}

struct ParsedWavPcm {
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    pcm_bytes: Vec<u8>,
}

fn parse_and_scale_wav(wav: &[u8], volume_percent: u8) -> Option<ParsedWavPcm> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut channels = 1u16;
    let mut sample_rate = 24_000u32;
    let mut bits_per_sample = 16u16;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= wav.len() {
        let chunk_id = &wav[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            wav[offset + 4],
            wav[offset + 5],
            wav[offset + 6],
            wav[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(chunk_size).min(wav.len());
        if chunk_id == b"fmt " && payload_end - payload_start >= 16 {
            let p = &wav[payload_start..payload_end];
            let audio_format = u16::from_le_bytes([p[0], p[1]]);
            if audio_format != 1 {
                return None;
            }
            channels = u16::from_le_bytes([p[2], p[3]]);
            sample_rate = u32::from_le_bytes([p[4], p[5], p[6], p[7]]);
            bits_per_sample = u16::from_le_bytes([p[14], p[15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(&wav[payload_start..payload_end]);
        }
        offset = payload_start.saturating_add(chunk_size + (chunk_size & 1));
    }

    let raw = data_slice?;
    if bits_per_sample != 16 || channels == 0 || sample_rate == 0 || raw.len() < 2 {
        return None;
    }

    // Perceptual volume curve so 50% sounds natural (~-9 dB) while 100% is full crisp level.
    let vol = (volume_percent.min(100) as f32 / 100.0).powf(1.5);
    let mut scaled = Vec::with_capacity(raw.len());
    for pair in raw.chunks_exact(2) {
        let s = i16::from_le_bytes([pair[0], pair[1]]);
        let v = (s as f32 * vol).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        scaled.extend_from_slice(&v.to_le_bytes());
    }

    Some(ParsedWavPcm {
        channels,
        sample_rate,
        bits_per_sample,
        pcm_bytes: scaled,
    })
}

/// Plays one of the built-in official platform notification sounds asynchronously
/// using Win32 `waveOut` with exact software volume scaling (`0..=100`).
/// Works reliably in both foreground and background/tray mode without altering system master volume.
pub fn play_notification_sound(sound_id: &str, volume_percent: u8) {
    if volume_percent == 0 {
        return;
    }
    let wav = sound_wav_bytes(sound_id);
    let Some(parsed) = parse_and_scale_wav(wav, volume_percent) else {
        return;
    };

    #[cfg(windows)]
    {
        std::thread::spawn(move || {
            use windows::Win32::Media::Audio::{
                CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR,
                WHDR_DONE, waveOutClose, waveOutOpen, waveOutPrepareHeader,
                waveOutUnprepareHeader, waveOutWrite,
            };

            let block_align = parsed.channels * (parsed.bits_per_sample / 8);
            let avg_bytes_per_sec = parsed.sample_rate * u32::from(block_align);
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: parsed.channels,
                nSamplesPerSec: parsed.sample_rate,
                nAvgBytesPerSec: avg_bytes_per_sec,
                nBlockAlign: block_align,
                wBitsPerSample: parsed.bits_per_sample,
                cbSize: 0,
            };

            let mut pcm = parsed.pcm_bytes;
            let mut hwo = HWAVEOUT::default();
            unsafe {
                let rc = waveOutOpen(
                    Some(&mut hwo),
                    WAVE_MAPPER,
                    &format,
                    0,
                    0,
                    CALLBACK_NULL,
                );
                if rc != 0 {
                    return;
                }

                let mut header = WAVEHDR {
                    lpData: windows::core::PSTR(pcm.as_mut_ptr()),
                    dwBufferLength: pcm.len() as u32,
                    ..Default::default()
                };

                if waveOutPrepareHeader(hwo, &mut header, std::mem::size_of::<WAVEHDR>() as u32) == 0 {
                    if waveOutWrite(hwo, &mut header, std::mem::size_of::<WAVEHDR>() as u32) == 0 {
                        let est_ms = ((pcm.len() as u64 * 1000) / avg_bytes_per_sec.max(1) as u64).min(4000);
                        let deadline = std::time::Instant::now()
                            + std::time::Duration::from_millis(est_ms + 300);
                        while (header.dwFlags & WHDR_DONE) == 0
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    }
                    let _ = waveOutUnprepareHeader(
                        hwo,
                        &mut header,
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                }
                let _ = waveOutClose(hwo);
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = parsed;
    }
}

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
/// Uses Win32 `ShellExecuteW` directly on Windows so query parameters containing `&`
/// (such as OAuth 2.0 authorization URLs) are never split or mangled by `cmd.exe`.
pub fn open_external_url(raw_url: &str) -> Result<()> {
    let parsed = url::Url::parse(raw_url)?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => bail!("Blocked unsupported URL scheme: {other}"),
    }
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;

        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = parsed.as_str().encode_utf16().chain(std::iter::once(0)).collect();
        let res = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(op.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as isize) <= 32 {
            bail!("ShellExecuteW failed to launch browser (code={})", res.0 as isize);
        }
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        bail!("Only Windows is supported")
    }
}

/// Registers the Windows AppUserModelId (`iMail.Desktop` with our custom iMail AppIcon)
/// and the `imail://` URL protocol handler under HKCU (zero admin rights required!).
/// Clicking any Windows Notification Center toast opens `imail://open?msg=<id>` right inside iMail.
pub fn register_windows_toast_and_protocol(data_dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, REG_OPTION_NON_VOLATILE, REG_SZ, KEY_WRITE, RegCloseKey,
            RegCreateKeyExW, RegSetValueExW,
        };
        use windows::core::PCWSTR;

        let icon_dir = data_dir.join("icons");
        std::fs::create_dir_all(&icon_dir)?;
        let app_icon_path = icon_dir.join("imail-app.png");
        if !app_icon_path.exists() {
            let _ = std::fs::write(&app_icon_path, APP_ICON_PNG);
        }

        let exe = std::env::current_exe()?;
        let exe_str = exe.to_string_lossy().to_string();

        let write_reg_sz = |subkey: &str, name: Option<&str>, value: &str| {
            let sk: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
            let mut hkey = HKEY::default();
            unsafe {
                if RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(sk.as_ptr()),
                    0,
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    None,
                    &mut hkey,
                    None,
                )
                .is_ok()
                {
                    let vn_wide: Option<Vec<u16>> = name
                        .map(|n| n.encode_utf16().chain(std::iter::once(0)).collect());
                    let vn_ptr = vn_wide
                        .as_ref()
                        .map(|v| PCWSTR(v.as_ptr()))
                        .unwrap_or(PCWSTR::null());
                    let val_wide: Vec<u16> =
                        value.encode_utf16().chain(std::iter::once(0)).collect();
                    let bytes = std::slice::from_raw_parts(
                        val_wide.as_ptr() as *const u8,
                        val_wide.len() * 2,
                    );
                    let _ = RegSetValueExW(hkey, vn_ptr, 0, REG_SZ, Some(bytes));
                    let _ = RegCloseKey(hkey);
                }
            }
        };

        // 1. Register AUMID so Windows Action Center displays "iMail" + iMail AppIcon in toast header
        let aumid_key = format!("Software\\Classes\\AppUserModelId\\{IMAIL_AUMID}");
        write_reg_sz(&aumid_key, Some("DisplayName"), "iMail");
        write_reg_sz(&aumid_key, Some("IconUri"), &app_icon_path.to_string_lossy());
        write_reg_sz(&aumid_key, Some("IconBackgroundColor"), "FF141418");

        // 2. Register `imail://` protocol so clicking a toast from Action Center jumps straight to the email
        write_reg_sz("Software\\Classes\\imail", None, "URL:iMail Protocol");
        write_reg_sz("Software\\Classes\\imail", Some("URL Protocol"), "");
        write_reg_sz(
            "Software\\Classes\\imail\\DefaultIcon",
            None,
            &format!("\"{exe_str}\",0"),
        );
        write_reg_sz(
            "Software\\Classes\\imail\\shell\\open\\command",
            None,
            &format!("\"{exe_str}\" --open-url \"%1\""),
        );
    }
    #[cfg(not(windows))]
    {
        let _ = data_dir;
    }
    Ok(())
}

/// Parses `msg=<id>` from a protocol URL like `imail://open?msg=acc-1-1-42`.
pub fn parse_open_msg_id_from_url(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url.trim()).ok()?;
    if parsed.scheme() != "imail" {
        return None;
    }
    for (k, v) in parsed.query_pairs() {
        if k == "msg" && !v.trim().is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

/// Writes a pending deep-link message ID to IPC file in persistent data_dir so the running instance opens it.
pub fn write_pending_open_msg(data_dir: &Path, msg_id: &str) {
    let ipc_path = data_dir.join("ipc_open_msg.txt");
    let _ = std::fs::write(ipc_path, msg_id);
}

/// Atomically reads & deletes any pending deep-link message ID requested by a clicked Windows Toast.
pub fn consume_pending_open_msg(data_dir: &Path) -> Option<String> {
    let ipc_path = data_dir.join("ipc_open_msg.txt");
    if !ipc_path.exists() {
        return None;
    }
    let content = std::fs::read_to_string(&ipc_path).ok()?;
    let _ = std::fs::remove_file(&ipc_path);
    let trimmed = content.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Sends a native Windows 10/11 Toast notification with:
/// - Registered `iMail.Desktop` AUMID (displays custom iMail AppIcon in the Toast header & Action Center)
/// - Optional independent circular Sender Avatar (`placement="appLogoOverride" hint-crop="circle"`)
/// - Protocol deep-link (`imail://open?msg=<id>`) so clicking in Action Center jumps right to the email!
pub fn show_mail_toast_notification(
    msg_id: &str,
    sender_name: &str,
    subject: &str,
    snippet: &str,
    avatar_path: Option<&Path>,
) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let mut launch_url = url::Url::parse("imail://open").unwrap();
        launch_url.query_pairs_mut().append_pair("msg", msg_id);
        let launch_escaped = xml_escape(launch_url.as_str());

        let title_xml = xml_escape(&sender_name.chars().take(60).collect::<String>());
        let subj_xml = xml_escape(&subject.chars().take(90).collect::<String>());
        let snip_xml = xml_escape(&snippet.chars().take(120).collect::<String>());

        let avatar_xml = avatar_path
            .filter(|p| p.exists())
            .and_then(|p| url::Url::from_file_path(p).ok())
            .map(|u| {
                format!(
                    r#"<image placement="appLogoOverride" hint-crop="circle" src="{}" />"#,
                    xml_escape(u.as_str())
                )
            })
            .unwrap_or_default();

        let toast_xml = format!(
            r#"<toast activationType="protocol" launch="{launch_escaped}"><visual><binding template="ToastGeneric">{avatar_xml}<text>{title_xml}</text><text>{subj_xml}</text><text>{snip_xml}</text></binding></visual><audio silent="true"/></toast>"#
        );

        let ps_xml = toast_xml.replace('\'', "''");
        let script = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
             [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] > $null; \
             $doc = [Windows.Data.Xml.Dom.XmlDocument]::new(); \
             $doc.LoadXml('{ps_xml}'); \
             $toast = [Windows.UI.Notifications.ToastNotification]::new($doc); \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{IMAIL_AUMID}').Show($toast)"
        );

        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = (msg_id, sender_name, subject, snippet, avatar_path);
    }
}

/// Sends a lightweight Windows notification (non-blocking, no admin required).
pub fn show_windows_notification(title: &str, body: &str) {
    show_mail_toast_notification("", title, body, "", None);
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

#[derive(Debug, Clone, Default)]
pub struct WindowsSystemProxy {
    pub enabled: bool,
    pub server: String,
    pub bypass: String,
}

/// Reads the current user's Windows Internet Settings proxy configuration from the registry.
/// Returns `None` if proxy is disabled or `ProxyServer` is empty.
pub fn read_windows_system_proxy() -> Option<WindowsSystemProxy> {
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
            RegOpenKeyExW, RegQueryValueExW,
        };
        use windows::core::PCWSTR;

        let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut hkey = HKEY::default();
        let open_err = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
        };
        if open_err.is_err() {
            return None;
        }

        let query_dword = |name: &str| -> Option<u32> {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut val: u32 = 0;
            let mut ty = REG_VALUE_TYPE::default();
            let mut size = std::mem::size_of::<u32>() as u32;
            let res = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(wide.as_ptr()),
                    None,
                    Some(&mut ty),
                    Some(&mut val as *mut u32 as *mut u8),
                    Some(&mut size),
                )
            };
            if res.is_ok() && ty == REG_DWORD {
                Some(val)
            } else {
                None
            }
        };

        let query_sz = |name: &str| -> Option<String> {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut ty = REG_VALUE_TYPE::default();
            let mut size: u32 = 0;
            let res = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(wide.as_ptr()),
                    None,
                    Some(&mut ty),
                    None,
                    Some(&mut size),
                )
            };
            if res.is_err() || ty != REG_SZ || size < 2 {
                return None;
            }
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            let res2 = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(wide.as_ptr()),
                    None,
                    Some(&mut ty),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut size),
                )
            };
            if res2.is_err() {
                return None;
            }
            while buf.last() == Some(&0) {
                buf.pop();
            }
            Some(String::from_utf16_lossy(&buf).trim().to_string())
        };

        let enabled = query_dword("ProxyEnable").unwrap_or(0) != 0;
        let server = query_sz("ProxyServer").unwrap_or_default();
        let bypass = query_sz("ProxyOverride").unwrap_or_default();
        unsafe {
            let _ = RegCloseKey(hkey);
        }

        if enabled && !server.is_empty() {
            return Some(WindowsSystemProxy {
                enabled,
                server,
                bypass,
            });
        }
        None
    }
    #[cfg(not(windows))]
    {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_imail_protocol_open_url() {
        assert_eq!(
            parse_open_msg_id_from_url("imail://open?msg=acc-123-1-99"),
            Some("acc-123-1-99".to_string())
        );
        assert_eq!(parse_open_msg_id_from_url("https://example.com?msg=1"), None);
    }

    #[test]
    fn embedded_official_notification_sounds_are_valid_pcm_wavs() {
        for preset in NOTIFICATION_SOUNDS {
            let parsed = parse_and_scale_wav(sound_wav_bytes(preset.id), 50)
                .unwrap_or_else(|| panic!("invalid embedded wav for {}", preset.id));
            assert_eq!(parsed.bits_per_sample, 16);
            assert!(parsed.sample_rate >= 16_000);
            assert!(parsed.pcm_bytes.len() > 4000);
        }
    }
}
