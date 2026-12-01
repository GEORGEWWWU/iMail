use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

#[cfg(windows)]
pub mod update;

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
pub fn set_auto_start_enabled(enabled: bool, silent: bool) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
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
        let command = if enabled {
            let exe = std::env::current_exe()?;
            let args = if silent { " --silent-startup" } else { "" };
            Some(format!("\"{}\"{args}", exe.display()))
        } else {
            None
        };

        unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_WRITE,
                &mut hkey,
            )
            .ok()?;

            let res = if let Some(cmd) = command {
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes)).ok()
            } else {
                let status = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
                if status == ERROR_FILE_NOT_FOUND {
                    Ok(())
                } else {
                    status.ok()
                }
            };
            let _ = RegCloseKey(hkey);
            res?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, silent);
        Ok(())
    }
}

/// Opens Windows Explorer to the parent directory and highlights the saved file.
pub fn reveal_in_explorer(path: &std::path::Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let arg = format!("/select,\"{}\"", path.display());
        let mut cmd = std::process::Command::new("explorer.exe");
        cmd.raw_arg(arg).creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Opens a local file with the user's default Windows application via `ShellExecuteW`.
pub fn open_local_file(path: &std::path::Path) -> Result<()> {
    if !path.is_file() {
        bail!("File does not exist: {}", path.display());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let rc = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (rc.0 as isize) <= 32 {
            bail!("ShellExecuteW failed to open file (code={})", rc.0 as isize);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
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
    pub fn acquire(allow_multiple: bool, wake_existing: bool) -> Result<Option<Self>> {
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
                if wake_existing {
                    focus_existing_imail_window();
                }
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

/// Physical & logical placement rectangle for a desktop notification card canvas
/// anchored cleanly inside the primary monitor's bottom-right work area.
#[derive(Debug, Clone, Copy)]
pub struct DesktopNotifPlacement {
    pub logical_x: f32,
    pub logical_y: f32,
    pub logical_w: f32,
    pub logical_h: f32,
    pub phys_x: i32,
    pub phys_y: i32,
    pub phys_w: i32,
    pub phys_h: i32,
    pub scale: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenGuardState {
    /// Normal desktop or regular maximized window (even when Windows DND/Focus Assist is active).
    /// Safe to float the notification card in the `HWND_TOPMOST` band without stealing focus.
    NormalDesktop,
    /// An exclusive D3D fullscreen game, borderless fullscreen app/video, or presentation slideshow
    /// is active on the primary monitor. Never compete for `HWND_TOPMOST`!
    FullscreenActive {
        foreground_hwnd: Option<isize>,
        exclusive_d3d: bool,
    },
}

fn is_windows_shell_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "Windows.UI.Core.CoreWindow"
    )
}

/// Pure classifier determining whether a foreground window covering the primary monitor
/// is a real fullscreen application (borderless fullscreen game / F11 video / slideshow)
/// rather than the desktop shell or a normal maximized window with an auto-hide taskbar.
fn classify_fullscreen_window(
    win_rect: [i32; 4],
    monitor_rect: [i32; 4],
    work_rect: [i32; 4],
    style_bits: u32,
    is_zoomed: bool,
    quns_fullscreen: bool,
    is_shell_class: bool,
) -> bool {
    if is_shell_class {
        return false;
    }

    let covers_monitor = win_rect[0] <= monitor_rect[0] + 2
        && win_rect[1] <= monitor_rect[1] + 2
        && win_rect[2] >= monitor_rect[2] - 2
        && win_rect[3] >= monitor_rect[3] - 2;

    if !covers_monitor {
        return false;
    }

    if quns_fullscreen {
        return true;
    }

    // Disambiguate normal maximized windows when the Windows taskbar is set to auto-hide
    // (in which case rcWork ~= rcMonitor, but the window still carries WS_CAPTION | WS_THICKFRAME).
    const WS_CAPTION_BITS: u32 = 0x00C0_0000;
    const WS_THICKFRAME_BITS: u32 = 0x0004_0000;
    let has_standard_frame =
        (style_bits & WS_CAPTION_BITS) == WS_CAPTION_BITS && (style_bits & WS_THICKFRAME_BITS) != 0;
    let work_nearly_full = (monitor_rect[0] - work_rect[0]).abs() <= 4
        && (monitor_rect[1] - work_rect[1]).abs() <= 4
        && (monitor_rect[2] - work_rect[2]).abs() <= 4
        && (monitor_rect[3] - work_rect[3]).abs() <= 4;

    if is_zoomed && has_standard_frame && work_nearly_full {
        return false;
    }

    true
}

/// Computes pixel-exact placement for a desktop notification slot (`0` = bottom-most, growing upward)
/// on the primary monitor's work area, respecting taskbar bounds and exact monitor DPI.
pub fn desktop_notification_slot_placement(
    slot: usize,
    canvas_w_logical: f32,
    canvas_h_logical: f32,
    slot_stride_logical: f32,
) -> DesktopNotifPlacement {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
        };
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let mut scale = 1.0_f32;

        unsafe {
            let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if !hmon.0.is_null() {
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    work = mi.rcWork;
                }
                let mut dpi_x: u32 = 96;
                let mut dpi_y: u32 = 96;
                if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                    && dpi_x >= 72
                {
                    scale = dpi_x as f32 / 96.0;
                }
            }
        }

        let phys_w = (canvas_w_logical * scale).round() as i32;
        let phys_h = (canvas_h_logical * scale).round() as i32;
        let stride_phys = (slot as f32 * slot_stride_logical * scale).round() as i32;

        let phys_x = (work.right - phys_w).max(work.left);
        let phys_y = (work.bottom - phys_h - stride_phys).max(work.top);

        return DesktopNotifPlacement {
            logical_x: phys_x as f32 / scale,
            logical_y: phys_y as f32 / scale,
            logical_w: canvas_w_logical,
            logical_h: canvas_h_logical,
            phys_x,
            phys_y,
            phys_w,
            phys_h,
            scale,
        };
    }
    #[cfg(not(windows))]
    {
        DesktopNotifPlacement {
            logical_x: 1520.0,
            logical_y: 900.0 - slot as f32 * slot_stride_logical,
            logical_w: canvas_w_logical,
            logical_h: canvas_h_logical,
            phys_x: 1520,
            phys_y: (900.0 - slot as f32 * slot_stride_logical) as i32,
            phys_w: canvas_w_logical as i32,
            phys_h: canvas_h_logical as i32,
            scale: 1.0,
        }
    }
}

/// Detects whether an exclusive Direct3D fullscreen game, borderless fullscreen app/video,
/// or presentation mode is currently active on the primary monitor.
///
/// Explicitly **ignores** Windows Focus Assist / Do Not Disturb (`QUNS_QUIET_TIME`) and
/// Windows notification permissions so iMail desktop notifications still display whenever enabled.
pub fn detect_fullscreen_on_primary_monitor() -> FullscreenGuardState {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, POINT, RECT};
        use windows::Win32::Graphics::Dwm::{
            DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
        };
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
            MonitorFromPoint, MonitorFromWindow,
        };
        use windows::Win32::System::Threading::GetCurrentProcessId;
        use windows::Win32::UI::Shell::{
            QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
            SHQueryUserNotificationState,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
        };

        unsafe {
            let fg: HWND = GetForegroundWindow();
            let fg_raw = if fg.0.is_null() {
                None
            } else {
                Some(fg.0 as isize)
            };

            let mut quns_busy = false;
            if let Ok(state) = SHQueryUserNotificationState() {
                if state == QUNS_RUNNING_D3D_FULL_SCREEN {
                    // Exclusive D3D fullscreen swapchain: NEVER compete with HWND_TOPMOST or
                    // risk minimizing the game back to the desktop.
                    return FullscreenGuardState::FullscreenActive {
                        foreground_hwnd: fg_raw,
                        exclusive_d3d: true,
                    };
                }
                if state == QUNS_BUSY || state == QUNS_PRESENTATION_MODE {
                    quns_busy = true;
                }
                // Note: QUNS_QUIET_TIME (Focus Assist / Do Not Disturb) is deliberately ignored!
            }

            if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
                return FullscreenGuardState::NormalDesktop;
            }

            let mut fg_pid: u32 = 0;
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
            if fg_pid == GetCurrentProcessId() {
                return FullscreenGuardState::NormalDesktop;
            }

            let mut cloaked: u32 = 0;
            let _ = DwmGetWindowAttribute(
                fg,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return FullscreenGuardState::NormalDesktop;
            }

            let primary_mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let fg_mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            if primary_mon.0.is_null() || fg_mon != primary_mon {
                return FullscreenGuardState::NormalDesktop;
            }

            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(primary_mon, &mut mi).as_bool() {
                return FullscreenGuardState::NormalDesktop;
            }

            let mut rect = RECT::default();
            if DwmGetWindowAttribute(
                fg,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rect as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_err()
            {
                if GetWindowRect(fg, &mut rect).is_err() {
                    return FullscreenGuardState::NormalDesktop;
                }
            }

            let mut class_buf = [0u16; 128];
            let class_len = GetClassNameW(fg, &mut class_buf) as usize;
            let class_name = String::from_utf16_lossy(&class_buf[..class_len]);

            let style_bits = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
            let is_zoomed = IsZoomed(fg).as_bool();

            if classify_fullscreen_window(
                [rect.left, rect.top, rect.right, rect.bottom],
                [
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right,
                    mi.rcMonitor.bottom,
                ],
                [
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                ],
                style_bits,
                is_zoomed,
                quns_busy,
                is_windows_shell_class(&class_name),
            ) {
                return FullscreenGuardState::FullscreenActive {
                    foreground_hwnd: fg_raw,
                    exclusive_d3d: false,
                };
            }
        }
        FullscreenGuardState::NormalDesktop
    }
    #[cfg(not(windows))]
    {
        FullscreenGuardState::NormalDesktop
    }
}

/// Applies non-activating overlay styles, disables extraneous Windows 11 DWM frame/corners on the
/// transparent DirectComposition canvas, positions the notification card cleanly, and reveals it
/// WITHOUT stealing focus or competing with fullscreen apps.
///
/// Returns `true` if the window is currently placed in the `HWND_TOPMOST` band.
pub fn configure_and_show_desktop_notification_hwnd(
    hwnd_raw: isize,
    placement: DesktopNotifPlacement,
) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{BOOL, HWND};
        use windows::Win32::Graphics::Dwm::{
            DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
            DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
            DwmSetWindowAttribute,
        };
        use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST,
            SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOREDRAW, SWP_SHOWWINDOW,
            SetWindowLongPtrW, SetWindowPos, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        };
        use windows::core::PCSTR;

        #[repr(C)]
        struct AccentPolicy {
            accent_state: u32,
            accent_flags: u32,
            gradient_color: u32,
            animation_id: u32,
        }

        #[repr(C)]
        struct WindowCompositionAttribData {
            attrib: u32,
            pv_data: *mut std::ffi::c_void,
            cb_data: usize,
        }

        let hwnd = HWND(hwnd_raw as *mut _);
        let guard = detect_fullscreen_on_primary_monitor();

        unsafe {
            // 1. Disable DWM non-client rendering, transitions, border, and auto-rounding.
            // GPUI's DirectComposition swapchain (`DXGI_ALPHA_MODE_PREMULTIPLIED`) provides pure
            // per-pixel alpha transparency; disabling DWM NC rendering + resetting WCA_ACCENT_POLICY
            // to ACCENT_DISABLED eliminates the faint rectangular container outline Windows 11
            // otherwise draws around `ACCENT_ENABLE_TRANSPARENTGRADIENT` popups.
            let ncrp = DWMNCRP_DISABLED.0 as u32;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                &ncrp as *const _ as *const _,
                std::mem::size_of_val(&ncrp) as u32,
            );
            let disable_transitions = BOOL(1);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &disable_transitions as *const _ as *const _,
                std::mem::size_of_val(&disable_transitions) as u32,
            );
            let corner_pref = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner_pref as *const _ as *const _,
                std::mem::size_of_val(&corner_pref) as u32,
            );
            let border_none = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border_none as *const _ as *const _,
                std::mem::size_of_val(&border_none) as u32,
            );

            // Reset SetWindowCompositionAttribute accent policy to ACCENT_DISABLED (0) with flags=0
            // so DWM does NOT draw any translucent box or rectangular border around the canvas.
            if let Ok(user32) = GetModuleHandleA(PCSTR(b"user32.dll\0".as_ptr())) {
                if let Some(proc_fn) =
                    GetProcAddress(user32, PCSTR(b"SetWindowCompositionAttribute\0".as_ptr()))
                {
                    type SetWcaFn =
                        unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;
                    let set_wca: SetWcaFn = std::mem::transmute(proc_fn);
                    let accent = AccentPolicy {
                        accent_state: 0, // ACCENT_DISABLED
                        accent_flags: 0,
                        gradient_color: 0,
                        animation_id: 0,
                    };
                    let mut data = WindowCompositionAttribData {
                        attrib: 0x13, // WCA_ACCENT_POLICY
                        pv_data: &accent as *const _ as *mut _,
                        cb_data: std::mem::size_of::<AccentPolicy>(),
                    };
                    let _ = set_wca(hwnd, &mut data);
                }
            }

            // Convert from WS_OVERLAPPED (0x0, which still receives Windows 11 DWM 1px frame &
            // outer drop shadow) to pure frameless WS_POPUP so zero OS chrome wraps our canvas.
            let popup_style = (WS_POPUP.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0) as isize;
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, popup_style);

            let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            ex |= (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize;

            match guard {
                FullscreenGuardState::NormalDesktop => {
                    ex |= WS_EX_TOPMOST.0 as isize;
                    let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        placement.phys_x,
                        placement.phys_y,
                        placement.phys_w,
                        placement.phys_h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
                    );
                    true
                }
                FullscreenGuardState::FullscreenActive {
                    foreground_hwnd,
                    exclusive_d3d,
                } => {
                    // Never compete for HWND_TOPMOST against an active fullscreen app:
                    // first drop out of topmost while still hidden, then place strictly behind
                    // the fullscreen window without activating.
                    ex &= !(WS_EX_TOPMOST.0 as isize);
                    let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_NOTOPMOST,
                        placement.phys_x,
                        placement.phys_y,
                        placement.phys_w,
                        placement.phys_h,
                        SWP_NOACTIVATE | SWP_NOREDRAW | SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
                    );

                    let insert_after = if !exclusive_d3d {
                        if let Some(fg_raw) = foreground_hwnd {
                            let fg = HWND(fg_raw as *mut _);
                            let fg_ex = GetWindowLongPtrW(fg, GWL_EXSTYLE);
                            if (fg_ex & WS_EX_TOPMOST.0 as isize) == 0 {
                                fg
                            } else {
                                HWND_NOTOPMOST
                            }
                        } else {
                            HWND_NOTOPMOST
                        }
                    } else {
                        HWND_NOTOPMOST
                    };

                    let _ = SetWindowPos(
                        hwnd,
                        insert_after,
                        placement.phys_x,
                        placement.phys_y,
                        placement.phys_w,
                        placement.phys_h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
                    );
                    false
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd_raw, placement);
        true
    }
}

/// Lightweight dynamic fullscreen Z-order guard called periodically while a card is visible.
/// Immediately demotes from `HWND_TOPMOST` if the user enters a fullscreen app mid-notification,
/// and promotes cleanly back if they leave fullscreen.
pub fn sync_desktop_notification_zorder(hwnd_raw: isize, currently_topmost: bool) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SetWindowPos, WS_EX_TOPMOST,
        };

        let hwnd = HWND(hwnd_raw as *mut _);
        match detect_fullscreen_on_primary_monitor() {
            FullscreenGuardState::NormalDesktop => {
                if !currently_topmost {
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                        );
                    }
                }
                true
            }
            FullscreenGuardState::FullscreenActive {
                foreground_hwnd,
                exclusive_d3d,
            } => {
                if currently_topmost {
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_NOTOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                        );
                        if !exclusive_d3d {
                            if let Some(fg_raw) = foreground_hwnd {
                                let fg = HWND(fg_raw as *mut _);
                                let fg_ex = GetWindowLongPtrW(fg, GWL_EXSTYLE);
                                if (fg_ex & WS_EX_TOPMOST.0 as isize) == 0 {
                                    let _ = SetWindowPos(
                                        hwnd,
                                        fg,
                                        0,
                                        0,
                                        0,
                                        0,
                                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                                    );
                                }
                            }
                        }
                    }
                }
                false
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd_raw;
        currently_topmost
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

    #[test]
    fn fullscreen_classifier_distinguishes_desktop_maximized_and_fullscreen() {
        let mon = [0, 0, 1920, 1080];
        let work_normal = [0, 0, 1920, 1032];
        let work_autohide = [0, 0, 1920, 1078];
        let framed_style = 0x00C0_0000 | 0x0004_0000;
        let borderless_style = 0x8000_0000;

        // 1. Desktop / taskbar shell windows covering full monitor are NEVER fullscreen apps.
        assert!(!classify_fullscreen_window(
            mon,
            mon,
            work_normal,
            borderless_style,
            false,
            false,
            true
        ));

        // 2. Normal maximized app (stops above taskbar) is NOT fullscreen.
        assert!(!classify_fullscreen_window(
            work_normal,
            mon,
            work_normal,
            framed_style,
            true,
            false,
            false
        ));

        // 3. Normal maximized app with auto-hide taskbar (has caption + thickframe + zoomed) is NOT fullscreen.
        assert!(!classify_fullscreen_window(
            mon,
            mon,
            work_autohide,
            framed_style,
            true,
            false,
            false
        ));

        // 4. Borderless fullscreen game or F11 video player covering entire monitor IS fullscreen.
        assert!(classify_fullscreen_window(
            mon,
            mon,
            work_normal,
            borderless_style,
            false,
            false,
            false
        ));

        // 5. Fullscreen slideshow / QUNS_BUSY covering monitor IS fullscreen even with caption bits.
        assert!(classify_fullscreen_window(
            mon,
            mon,
            work_autohide,
            framed_style,
            true,
            true,
            false
        ));
    }
}
