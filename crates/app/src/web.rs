//! Downloads a cover with WinHTTP: https only, no cookies, limited in size and time.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_REDIRECT_FAILED, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, WINHTTP_OPTION_RECEIVE_TIMEOUT,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, w};

use crate::art::Failure;

#[derive(Clone, Copy)]
struct Limits {
    bytes: usize,
    /// WinHTTP checks its timers only every 4 s, so a silent server can take that much longer.
    time: Duration,
}

const LIMITS: Limits = Limits {
    bytes: 8 * 1024 * 1024,
    time: Duration::from_secs(10),
};

/// Shares of the time limit for finding the server, connecting and sending, in tenths.
/// What is left goes to the answer.
const SHARES: [u128; 3] = [3, 3, 2];

pub fn get(address: &str, cancelled: &AtomicBool) -> Result<Vec<u8>, Failure> {
    let place = Place::parse(address).ok_or(Failure::Permanent("not an https address".into()))?;
    fetch(&place, LIMITS, cancelled)
}

struct Place {
    host: HSTRING,
    port: u16,
    path: HSTRING,
    /// Always true outside the tests, which run their own server without a certificate.
    secure: bool,
}

impl Place {
    /// `None` unless it is an https address.
    fn parse(address: &str) -> Option<Self> {
        let address: Vec<u16> = address.encode_utf16().collect();
        // A length without a buffer asks for a pointer into the address.
        let mut parts = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: u32::MAX,
            dwUrlPathLength: u32::MAX,
            dwExtraInfoLength: u32::MAX,
            ..Default::default()
        };
        if address.is_empty() {
            return None;
        }
        // SAFETY: the structure is sized correctly and the address outlives it.
        unsafe { WinHttpCrackUrl(&address, 0, &mut parts) }.ok()?;
        if parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
            return None;
        }
        let part = |start: PWSTR, length: u32| {
            if start.is_null() {
                return &[][..];
            }
            // SAFETY: WinHttpCrackUrl points at this many characters inside `address`.
            unsafe { std::slice::from_raw_parts(start.0.cast_const(), length as usize) }
        };
        let host = part(parts.lpszHostName, parts.dwHostNameLength);
        let path = part(parts.lpszUrlPath, parts.dwUrlPathLength);
        let extra = part(parts.lpszExtraInfo, parts.dwExtraInfoLength);
        // The part after # is for browsers, not for the server.
        let extra = extra.split(|unit| *unit == u16::from(b'#')).next()?;
        (!host.is_empty()).then(|| Self {
            host: HSTRING::from_wide(host),
            port: parts.nPort,
            path: HSTRING::from_wide(&[path, extra].concat()),
            secure: true,
        })
    }
}

/// A WinHTTP session, connection or request.
struct Link(*mut c_void);

impl Link {
    fn new(link: *mut c_void) -> Result<Self, Error> {
        if link.is_null() {
            Err(Error::from_thread())
        } else {
            Ok(Self(link))
        }
    }

    fn set(&self, option: u32, value: u32) -> Result<(), Error> {
        // SAFETY: the handle is open and all options used here take a 32-bit number.
        unsafe { WinHttpSetOption(Some(self.0), option, Some(&value.to_ne_bytes())) }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: opened by `new` and closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn fetch(place: &Place, limits: Limits, cancelled: &AtomicBool) -> Result<Vec<u8>, Failure> {
    let deadline = Instant::now() + limits.time;
    // Milliseconds left, or a failure if the time is up or nobody wants the result any more.
    let time_left = || {
        let left = deadline.saturating_duration_since(Instant::now());
        if cancelled.load(Ordering::Acquire) {
            Err(Failure::Temporary("cancelled".into()))
        } else if left.is_zero() {
            Err(Failure::Temporary("took too long".into()))
        } else {
            // Zero would mean no limit.
            Ok(left.as_millis().max(1) as u32)
        }
    };

    // Each is closed before the one it came from.
    // SAFETY: the texts are static strings.
    let session = Link::new(unsafe {
        WinHttpOpen(
            w!("Runout"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    })
    .map_err(failure)?;
    let [resolve, connect, send] =
        SHARES.map(|share| (limits.time.as_millis() * share / 10) as i32);
    // SAFETY: the handle is open.
    unsafe { WinHttpSetTimeouts(session.0, resolve, connect, send, time_left()? as i32) }
        .map_err(failure)?;
    // SAFETY: the handle is open and the name ends with a zero.
    let connection = Link::new(unsafe { WinHttpConnect(session.0, &place.host, place.port, 0) })
        .map_err(failure)?;
    let flags = if place.secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    // SAFETY: the handle is open, the texts end with a zero, and null stands for "any type".
    let request = Link::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &place.path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    })
    .map_err(failure)?;
    let unwanted = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    request
        .set(WINHTTP_OPTION_DISABLE_FEATURE, unwanted)
        .map_err(failure)?;
    request
        .set(
            WINHTTP_OPTION_REDIRECT_POLICY,
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        )
        .map_err(failure)?;

    // SAFETY: the handle is open and there is nothing to send besides the request itself.
    unsafe { WinHttpSendRequest(request.0, None, None, 0, 0, 0) }.map_err(failure)?;
    request
        .set(WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, time_left()?)
        .map_err(failure)?;
    // SAFETY: the handle is open; the second argument is reserved.
    unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }.map_err(failure)?;
    let status = header(&request, WINHTTP_QUERY_STATUS_CODE).map_err(failure)?;
    check_status(status)?;
    // Not every server says.
    let promised = header(&request, WINHTTP_QUERY_CONTENT_LENGTH).ok();

    let mut body = Vec::new();
    loop {
        request
            .set(WINHTTP_OPTION_RECEIVE_TIMEOUT, time_left()?)
            .map_err(failure)?;
        let mut waiting = 0;
        // Reading at once would wait until the whole buffer is full, however slowly it fills.
        // SAFETY: the handle is open and the output variable is valid.
        unsafe { WinHttpQueryDataAvailable(request.0, &mut waiting) }.map_err(failure)?;
        if waiting == 0 {
            // WinHTTP does not mind a connection that ends early.
            return if promised.is_none_or(|length| length as usize == body.len()) {
                Ok(body)
            } else {
                Err(Failure::Temporary("the file was cut short".into()))
            };
        }
        let start = body.len();
        if start + waiting as usize > limits.bytes {
            return Err(Failure::Permanent("the file is too large".into()));
        }
        body.resize(start + waiting as usize, 0);
        let mut filled = 0;
        // SAFETY: the buffer has room for `waiting` bytes from `start` on.
        unsafe {
            let buffer = body[start..].as_mut_ptr().cast::<c_void>();
            WinHttpReadData(request.0, buffer, waiting, &mut filled)
        }
        .map_err(failure)?;
        body.truncate(start + filled as usize);
    }
}

/// A header of the answer that is a number.
fn header(request: &Link, which: u32) -> Result<u32, Error> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: asks for a 32-bit number, which fits `value`; `size` says so.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            which | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut value).cast::<c_void>()),
            &mut size,
            std::ptr::null_mut(),
        )
    }?;
    Ok(value)
}

fn check_status(status: u32) -> Result<(), Failure> {
    let text = format!("the server answered {status}");
    match status {
        200 => Ok(()),
        // Too slow, too early, too many requests, or trouble on the server's side.
        408 | 425 | 429 | 500..=599 => Err(Failure::Temporary(text)),
        _ => Err(Failure::Permanent(text)),
    }
}

/// Connections fail for many reasons that pass, so nearly everything is worth another try.
fn failure(error: Error) -> Failure {
    let code = error.code();
    let text = format!("network error {}", code.0 & 0xFFFF);
    if code == windows::Win32::Foundation::WIN32_ERROR(ERROR_WINHTTP_REDIRECT_FAILED).to_hresult() {
        Failure::Permanent(text)
    } else {
        Failure::Temporary(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread::JoinHandle;

    /// A server on this PC that answers one connection. Returns the first bytes it was sent.
    fn serve(
        answer: impl FnOnce(&mut TcpStream) -> std::io::Result<()> + Send + 'static,
    ) -> (Place, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let server = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().expect("a connection");
            let mut asked = vec![0; 4096];
            let length = client.read(&mut asked).unwrap_or(0);
            asked.truncate(length);
            // The client hanging up early is part of some tests.
            let _ = answer(&mut client);
            asked
        });
        let place = Place {
            host: "127.0.0.1".into(),
            port,
            path: "/cover?size=1".into(),
            secure: false,
        };
        (place, server)
    }

    fn fetch_from(place: &Place, limits: Limits) -> Result<Vec<u8>, Failure> {
        fetch(place, limits, &AtomicBool::new(false))
    }

    /// 4 s, measured on Windows 11 build 26300, and some room for a busy PC.
    const ROUNDING: Duration = Duration::from_secs(6);

    fn is_temporary(result: &Result<Vec<u8>, Failure>) -> bool {
        matches!(result, Err(Failure::Temporary(_)))
    }

    #[test]
    fn takes_only_https_addresses() {
        let place = Place::parse("https://example.invalid/a%20b?c=d#e").expect("an address");
        assert_eq!(place.host, "example.invalid");
        assert_eq!(place.path, "/a%20b?c=d");
        assert!(place.port == 443 && place.secure);
        for refused in [
            "",
            "http://example.invalid/a",
            "ftp://a/b",
            "file:///C:/a",
            "https://",
            "a",
        ] {
            assert!(Place::parse(refused).is_none(), "{refused}");
        }
    }

    #[test]
    fn downloads_a_file_without_cookies_or_other_extras() {
        let (place, server) =
            serve(|client| client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ncover"));
        assert_eq!(fetch_from(&place, LIMITS), Ok(b"cover".to_vec()));
        let asked = String::from_utf8(server.join().expect("server")).expect("text");
        assert!(
            asked.starts_with("GET /cover?size=1 HTTP/1.1\r\n"),
            "{asked}"
        );
        assert!(asked.contains("User-Agent: Runout\r\n"), "{asked}");
        assert_eq!(asked.matches("\r\n").count(), 5, "{asked}");
    }

    #[test]
    fn stops_at_the_size_limit_whatever_the_server_says() {
        let limits = Limits {
            bytes: 100_000,
            ..LIMITS
        };
        for (size, fits) in [(100_000, true), (100_001, false), (5_000_000, false)] {
            let (place, server) = serve(move |client| {
                client.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?;
                client.write_all(&vec![7; size])
            });
            let result = fetch_from(&place, limits);
            if fits {
                assert_eq!(result.map(|body| body.len()), Ok(size));
            } else {
                assert_eq!(
                    result,
                    Err(Failure::Permanent("the file is too large".into()))
                );
            }
            server.join().expect("server");
        }
    }

    #[test]
    fn a_silent_or_trickling_server_runs_out_of_time() {
        let limits = Limits {
            time: Duration::from_millis(1500),
            ..LIMITS
        };
        let silent = serve(|client| {
            // Until the client hangs up.
            client.read(&mut [0; 1]).map(|_| ())
        });
        let trickling = serve(|client| {
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n")?;
            for _ in 0..100 {
                client.write_all(b"x")?;
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(())
        });
        for (place, server) in [silent, trickling] {
            let start = Instant::now();
            assert!(is_temporary(&fetch_from(&place, limits)));
            let took = start.elapsed();
            assert!(took < limits.time + ROUNDING, "{took:?}");
            server.join().expect("server");
        }
    }

    #[test]
    fn a_file_cut_short_is_not_taken_for_a_whole_one() {
        let (place, server) = serve(|client| {
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nonly this")
        });
        assert!(is_temporary(&fetch_from(&place, LIMITS)));
        server.join().expect("server");
    }

    #[test]
    fn tells_passing_trouble_from_lasting() {
        for (status, temporary) in [
            (404, false),
            (403, false),
            (204, false),
            (429, true),
            (503, true),
        ] {
            let (place, server) = serve(move |client| {
                write!(client, "HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n")
            });
            assert_eq!(
                is_temporary(&fetch_from(&place, LIMITS)),
                temporary,
                "{status}"
            );
            server.join().expect("server");
        }
        // Nobody listens here any more.
        let (place, server) = serve(|_| Ok(()));
        let _ = fetch_from(&place, LIMITS);
        server.join().expect("server");
        assert!(is_temporary(&fetch_from(&place, LIMITS)));
    }

    #[test]
    fn nothing_readable_is_sent_before_encryption() {
        let (mut place, server) = serve(|_| Ok(()));
        place.secure = true;
        assert!(is_temporary(&fetch_from(&place, LIMITS)));
        let sent = server.join().expect("server");
        assert_eq!(sent.first(), Some(&0x16), "not a TLS handshake");
        assert!(!sent.windows(5).any(|part| part == b"cover"));
    }

    #[test]
    fn an_unwanted_download_is_given_up() {
        let (place, server) =
            serve(|client| client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ncover"));
        let result = fetch(&place, LIMITS, &AtomicBool::new(true));
        assert_eq!(result, Err(Failure::Temporary("cancelled".into())));
        // It was given up before connecting, so let the server go.
        let _ = TcpStream::connect(("127.0.0.1", place.port));
        server.join().expect("server");
    }
}
