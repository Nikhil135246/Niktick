//! HTTP through WinHTTP, which Windows already has: no TLS library, and it uses the system proxy.
use std::ffi::c_void;
use std::io::Read;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { let _ = WinHttpCloseHandle(self.0); }
        }
    }
}

unsafe impl Send for Handle {}

pub struct Response {
    pub status: u32,
    request: Handle,
    _connection: Handle, // closed after the request, in field order
    _session: Handle,
}

impl Read for Response {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut read = 0u32;
        unsafe { WinHttpReadData(self.request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) }
            .map_err(|e| std::io::Error::other(e.message()))?;
        Ok(read as usize)
    }
}

impl Response {
    pub fn text(mut self) -> Result<String, String> {
        let mut bytes = vec![];
        self.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&bytes).into())
    }
}

fn last_error(what: &str) -> String {
    format!("{what}: {}", windows::core::Error::from_win32().message())
}

/// Send a request. Any status comes back as a Response; only a failed connection is an error.
pub fn send(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&str>, timeout_s: i32) -> Result<Response, String> {
    let (scheme, rest) = url.split_once("://").ok_or("bad address")?;
    let secure = scheme.eq_ignore_ascii_case("https");
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    let path = if path.is_empty() { "/".to_string() } else if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h, p.parse().map_err(|_| "bad port")?),
        _ => (authority, if secure { 443 } else { 80 }),
    };
    unsafe {
        let agent = wide("Mozilla/5.0 (Windows NT 10.0; Win64; x64)");
        let session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(last_error("No internet"));
        }
        let ms = timeout_s * 1000;
        let _ = WinHttpSetTimeouts(session.0, 10000, 10000, ms, ms);
        let decompress = 3u32.to_ne_bytes(); // gzip and deflate
        let _ = WinHttpSetOption(Some(session.0), WINHTTP_OPTION_DECOMPRESSION, Some(&decompress));
        let host_w = wide(host);
        let connection = Handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0));
        if connection.0.is_null() {
            return Err(last_error(&format!("Could not reach {host}")));
        }
        let (method_w, path_w) = (wide(method), wide(&path));
        let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let request = Handle(WinHttpOpenRequest(connection.0, PCWSTR(method_w.as_ptr()), PCWSTR(path_w.as_ptr()),
                                                PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags));
        if request.0.is_null() {
            return Err(last_error("Bad request"));
        }
        let header_text: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        let header_w: Vec<u16> = header_text.encode_utf16().collect();
        let body = body.unwrap_or("").as_bytes();
        WinHttpSendRequest(request.0, if header_w.is_empty() { None } else { Some(&header_w) },
                           if body.is_empty() { None } else { Some(body.as_ptr().cast()) }, body.len() as u32, body.len() as u32, 0)
            .map_err(|e| format!("Could not reach {host}: {}", e.message()))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| format!("No answer from {host}: {}", e.message()))?;
        let mut status = 0u32;
        let mut size = 4u32;
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(),
                            Some((&mut status as *mut u32).cast()), &mut size, std::ptr::null_mut())
            .map_err(|e| e.message().to_string())?;
        Ok(Response { status, request, _connection: connection, _session: session })
    }
}

/// GET a page; any status other than 200 is an error.
pub fn get(url: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    let response = send("GET", url, headers, None, 15)?;
    if response.status != 200 {
        return Err(format!("{} from {url}", response.status));
    }
    response.text()
}
