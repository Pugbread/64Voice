//! Downloads over WinHTTP, which brings Windows' own TLS, certificates and proxy settings.

use std::ffi::c_void;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use voice_core::models::Model;
use voice_core::models::download::{self, DownloadError, FetchError, Progress, Response, Transport};
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_CONNECTION_ERROR, ERROR_WINHTTP_NAME_NOT_RESOLVED,
    ERROR_WINHTTP_SECURE_CERT_DATE_INVALID, ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_TIMEOUT, INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::core::{Error, HSTRING, PCWSTR, w};

use crate::win::hstring;

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, FetchError> {
        if raw.is_null() { Err(problem(&Error::from_thread())) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this is the only owner.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn problem(e: &Error) -> FetchError {
    let offline = [
        ERROR_WINHTTP_NAME_NOT_RESOLVED,
        ERROR_WINHTTP_CANNOT_CONNECT,
        ERROR_WINHTTP_CONNECTION_ERROR,
        ERROR_WINHTTP_TIMEOUT,
    ];
    if offline.iter().any(|&code| e.code() == WIN32_ERROR(code).to_hresult()) {
        FetchError::Offline
    } else {
        FetchError::Other(describe(e))
    }
}

/// Windows has no texts for the errors of WinHTTP itself.
fn describe(e: &Error) -> String {
    let secure = [ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_SECURE_CERT_DATE_INVALID];
    if secure.iter().any(|&code| e.code() == WIN32_ERROR(code).to_hresult()) {
        return "no secure connection; the clock, an antivirus or a proxy may be the reason".into();
    }
    match e.message() {
        text if text.is_empty() => format!("error {}", e.code().0 & 0xFFFF),
        text => text,
    }
}

struct WinHttp {
    cancelled: Arc<AtomicBool>,
}

/// Fields are dropped in this order, innermost first.
struct Body {
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut count = 0;
        let size = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        // SAFETY: the buffer is writable for `size` bytes.
        unsafe { WinHttpReadData(self.request.0, buffer.as_mut_ptr().cast(), size, &mut count) }
            .map_err(|e| io::Error::other(describe(&e)))?;
        Ok(count as usize)
    }
}

impl Transport for WinHttp {
    fn get(&self, url: &str, from: u64) -> Result<Response, FetchError> {
        let address = url.strip_prefix("https://").ok_or(FetchError::Other("not an https address".into()))?;
        let (host, path) = address.split_at(address.find('/').unwrap_or(address.len()));
        let headers: Vec<u16> = format!("Range: bytes={from}-\r\n").encode_utf16().collect();
        // SAFETY: all strings outlive the calls, and the handles are closed by their owners.
        // WinHTTP follows redirects by itself, but never from https to http.
        unsafe {
            let agent = w!("64Voice");
            let session = Handle::new(WinHttpOpen(agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
            let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000);
            let connection =
                Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
            let path = HSTRING::from(path);
            let request = WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &path,
                None,
                None,
                std::ptr::null::<PCWSTR>(),
                WINHTTP_FLAG_SECURE,
            );
            let request = Handle::new(request)?;
            WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).map_err(|e| problem(&e))?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| problem(&e))?;

            let (mut status, mut size, mut index) = (0u32, 4u32, 0u32);
            let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
            WinHttpQueryHeaders(request.0, what, None, Some((&raw mut status).cast()), &mut size, &mut index)
                .map_err(|e| problem(&e))?;
            let start = match status {
                206 => from,
                200 => 0,
                code => return Err(FetchError::Status(code as u16)),
            };
            Ok(Response { start, body: Box::new(Body { request, _connection: connection, _session: session }) })
        }
    }

    fn free_space(&self, folder: &Path) -> Option<u64> {
        let mut free = 0;
        // SAFETY: the string outlives the call.
        unsafe { GetDiskFreeSpaceExW(&hstring(folder), Some(&mut free), None, None) }.ok()?;
        Some(free)
    }

    fn wait(&self, time: Duration) -> bool {
        let mut left = time;
        while !self.cancelled() && !left.is_zero() {
            let step = left.min(Duration::from_millis(100));
            thread::sleep(step);
            left -= step;
        }
        !self.cancelled()
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

pub enum Update {
    Progress(Progress),
    Done(Result<(), DownloadError>),
}

/// A model download on its own thread. Dropping it stops the download; the part that is there is kept.
pub struct Download {
    cancelled: Arc<AtomicBool>,
}

impl Download {
    pub fn start(model: Model, folder: PathBuf, report: impl Fn(Update) + Send + 'static) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let transport = WinHttp { cancelled: cancelled.clone() };
        let work = move || {
            let result =
                download::install(model, &folder, &transport, &mut |p| report(Update::Progress(p)));
            report(Update::Done(result));
        };
        // Without a thread there is no download; the user sees "Preparing" and can try again.
        let _ = thread::Builder::new().name("download".into()).spawn(work);
        Self { cancelled }
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Downloads a model right here, for the command line.
pub fn install(model: Model, folder: &Path, progress: &mut dyn FnMut(Progress)) -> Result<(), DownloadError> {
    download::install(model, folder, &WinHttp { cancelled: Arc::default() }, progress)
}
