use anyhow::{Context, Result, ensure};
use std::ffi::c_void;
use std::io::{self, Read};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::core::{PCWSTR, w};

struct HttpHandle(*mut c_void);

impl HttpHandle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(raw))
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub struct HttpBody {
    request: HttpHandle,
    _connection: HttpHandle,
    _session: HttpHandle,
}

impl HttpBody {
    /// Uses Windows TLS trust, HTTPS redirects and the user's proxy settings.
    pub fn get(url: &url::Url) -> Result<Self> {
        if url.scheme() == "http" {
            return Self::get_with_access(url, WINHTTP_ACCESS_TYPE_NO_PROXY);
        }
        match Self::get_with_access(url, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY) {
            Ok(response) => Ok(response),
            Err(proxy_error) => Self::get_with_access(url, WINHTTP_ACCESS_TYPE_NO_PROXY)
                .with_context(|| format!("Windows proxy route failed: {proxy_error:#}")),
        }
    }

    fn get_with_access(url: &url::Url, access: WINHTTP_ACCESS_TYPE) -> Result<Self> {
        let wide = |value: &str| value.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let host = wide(url.host_str().context("Missing HTTP host")?);
        let path = wide(&url[url::Position::BeforePath..url::Position::AfterQuery]);
        let port = url.port_or_known_default().context("Missing HTTP port")?;
        let flags = if url.scheme() == "https" {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        // These handles and string buffers stay alive throughout the synchronous request.
        unsafe {
            let session = HttpHandle::new(WinHttpOpen(
                w!("iMail Updater"),
                access,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, 5_000, 8_000, 8_000, 8_000)?;
            let connection =
                HttpHandle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0))?;
            let request = HttpHandle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                null(),
                flags,
            ))?;
            let redirect_policy = if url.scheme() == "https" {
                WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
            } else {
                WINHTTP_OPTION_REDIRECT_POLICY_NEVER
            };
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&redirect_policy.to_ne_bytes()),
            )?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, null_mut())?;
            let mut status = 0u32;
            let mut size = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut size,
                null_mut(),
            )?;
            ensure!(status == 200, "GitHub returned HTTP {status}");
            Ok(Self {
                request,
                _connection: connection,
                _session: session,
            })
        }
    }

    /// Lightweight synchronous HTTP/HTTPS GET or POST using WinHTTP (respects Windows system proxy)
    /// with custom headers and a bounded timeout & response size.
    pub fn request_bytes(
        method: &str,
        url: &url::Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout_ms: i32,
        max_bytes: usize,
    ) -> Result<(u32, Vec<u8>)> {
        if url.scheme() == "http" {
            return Self::request_bytes_with_access(
                method,
                url,
                headers,
                body,
                timeout_ms,
                max_bytes,
                WINHTTP_ACCESS_TYPE_NO_PROXY,
            );
        }
        match Self::request_bytes_with_access(
            method,
            url,
            headers,
            body,
            timeout_ms,
            max_bytes,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        ) {
            Ok(resp) => Ok(resp),
            Err(proxy_error) => Self::request_bytes_with_access(
                method,
                url,
                headers,
                body,
                timeout_ms,
                max_bytes,
                WINHTTP_ACCESS_TYPE_NO_PROXY,
            )
            .with_context(|| format!("Windows proxy route failed: {proxy_error:#}")),
        }
    }

    fn request_bytes_with_access(
        method: &str,
        url: &url::Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout_ms: i32,
        max_bytes: usize,
        access: WINHTTP_ACCESS_TYPE,
    ) -> Result<(u32, Vec<u8>)> {
        let wide = |value: &str| value.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let verb = wide(method);
        let host = wide(url.host_str().context("Missing HTTP host")?);
        let path = wide(&url[url::Position::BeforePath..url::Position::AfterQuery]);
        let port = url.port_or_known_default().context("Missing HTTP port")?;
        let flags = if url.scheme() == "https" {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let header_block = if headers.is_empty() {
            None
        } else {
            let joined = headers
                .iter()
                .map(|(k, v)| format!("{k}: {v}\r\n"))
                .collect::<String>();
            Some(joined.encode_utf16().collect::<Vec<u16>>())
        };
        unsafe {
            let session = HttpHandle::new(WinHttpOpen(
                w!("iMail LinkSafety/1.0"),
                access,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms)?;
            let connection =
                HttpHandle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0))?;
            let request = HttpHandle::new(WinHttpOpenRequest(
                connection.0,
                PCWSTR(verb.as_ptr()),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                null(),
                flags,
            ))?;
            let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            let _ = WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&redirect_policy.to_ne_bytes()),
            );
            let body_slice = body.unwrap_or(&[]);
            let body_ptr = if body_slice.is_empty() {
                None
            } else {
                Some(body_slice.as_ptr() as *const c_void)
            };
            WinHttpSendRequest(
                request.0,
                header_block.as_deref(),
                body_ptr,
                body_slice.len() as u32,
                body_slice.len() as u32,
                0,
            )?;
            WinHttpReceiveResponse(request.0, null_mut())?;
            let mut status = 0u32;
            let mut size = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut size,
                null_mut(),
            )?;
            let mut http_body = Self {
                request,
                _connection: connection,
                _session: session,
            };
            let mut out = Vec::new();
            let mut reader = (&mut http_body).take(max_bytes as u64);
            reader.read_to_end(&mut out)?;
            Ok((status, out))
        }
    }
}

impl Read for HttpBody {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut count = 0;
        unsafe {
            WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut count,
            )
            .map_err(io::Error::other)?;
        }
        Ok(count as usize)
    }
}

pub fn hide_console(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW.0);
}

pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) -> Result<()> {
    match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => {
            let result = unsafe { WaitForSingleObject(handle, timeout_ms) };
            let _ = unsafe { CloseHandle(handle) };
            ensure!(
                result == WAIT_OBJECT_0,
                "Timed out waiting for iMail to exit"
            );
            Ok(())
        }
        Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => Ok(()),
        Err(error) => Err(error.into()),
    }
}
