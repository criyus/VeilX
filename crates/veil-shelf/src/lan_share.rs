//! Lightweight, zero-unsafe local LAN file-sharing HTTP server built strictly on
//! `std::net::TcpListener`.
//!
//! Started lazily when the user activates "Telefona Gönder" in the Shelf tab,
//! supports live file list updates via [`LanShareServer::update_files`], and
//! terminates immediately on [`LanShareServer::stop`] or [`Drop`].

use std::fmt::Write as _;
use std::fs::File;
use std::hint::black_box;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rand::{rngs::SysRng, TryRng};
use thiserror::Error;
use tracing::{debug, info, warn};

/// Number of random bytes used to produce the 12-character hex session token.
pub const LAN_TOKEN_BYTES: usize = 6;

const MAX_REQUEST_LINE_BYTES: usize = 2048;
const MAX_HEADER_LINES: usize = 64;
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(5);
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Errors returned while starting the local LAN file-sharing server.
#[derive(Debug, Error)]
pub enum LanShareError {
    /// No active non-loopback IPv4 LAN interface could be determined.
    #[error("yerel Wi-Fi / LAN bağlantısı bulunamadı")]
    NoLocalNetwork,

    /// Generating the random session token failed.
    #[error("oturum anahtarı üretilemedi: {0}")]
    RngFailed(String),

    /// Binding the ephemeral `TcpListener` port failed.
    #[error("yerel paylaşım portu açılamadı: {0}")]
    BindFailed(#[source] io::Error),

    /// Spawning the background listener thread failed.
    #[error("paylaşım dinleyici iş parçacığı başlatılamadı: {0}")]
    ThreadSpawnFailed(#[source] io::Error),
}

/// Ephemeral local-network HTTP server serving only the files currently held on the Shelf.
///
/// Dropping this handle stops the listener immediately and joins the accept thread.
pub struct LanShareServer {
    lan_ip: Ipv4Addr,
    wake_ip: Ipv4Addr,
    port: u16,
    token: String,
    files: Arc<RwLock<Vec<PathBuf>>>,
    stop_flag: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl LanShareServer {
    /// Lazily starts the LAN share server on an ephemeral port (`0.0.0.0:0`).
    pub fn start(initial_files: Vec<PathBuf>) -> Result<Self, LanShareError> {
        let lan_ip = detect_local_ipv4()?;
        Self::start_with_bind("0.0.0.0:0", lan_ip, Ipv4Addr::LOCALHOST, initial_files)
    }

    fn start_with_bind(
        bind_addr: &str,
        advertised_ip: Ipv4Addr,
        wake_ip: Ipv4Addr,
        initial_files: Vec<PathBuf>,
    ) -> Result<Self, LanShareError> {
        let token = generate_lan_token()?;
        let listener = TcpListener::bind(bind_addr).map_err(LanShareError::BindFailed)?;
        let port = listener
            .local_addr()
            .map_err(LanShareError::BindFailed)?
            .port();

        let files = Arc::new(RwLock::new(initial_files));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let thread_files = Arc::clone(&files);
        let thread_stop = Arc::clone(&stop_flag);
        let thread_token = token.clone();

        let accept_thread = thread::Builder::new()
            .name("veilx-lan-share".to_owned())
            .spawn(move || {
                accept_loop(listener, thread_token, thread_files, thread_stop);
            })
            .map_err(LanShareError::ThreadSpawnFailed)?;

        info!(
            ip = %advertised_ip,
            port,
            "started lazy Shelf LAN share server"
        );

        Ok(Self {
            lan_ip: advertised_ip,
            wake_ip,
            port,
            token,
            files,
            stop_flag,
            accept_thread: Some(accept_thread),
        })
    }

    /// Returns the full tokenized share URL (`http://<lan_ip>:<port>/<token>`).
    pub fn url(&self) -> String {
        format!("http://{}:{}/{}", self.lan_ip, self.port, self.token)
    }

    /// Returns the compact `<lan_ip>:<port>` display address.
    pub fn host_port(&self) -> String {
        format!("{}:{}", self.lan_ip, self.port)
    }

    /// Returns the random 12-character hex session token.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Returns the bound ephemeral TCP port.
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Replaces the live shared file list without restarting the HTTP listener.
    pub fn update_files(&self, new_files: Vec<PathBuf>) {
        let mut guard = match self.files.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = new_files;
    }

    /// Stops the listener immediately and joins the background accept thread.
    pub fn stop(&mut self) {
        if self.stop_flag.swap(true, Ordering::AcqRel) && self.accept_thread.is_none() {
            return;
        }
        // Unblock blocking `TcpListener::accept` immediately with a brief local wake-up connect.
        let wake_addr = SocketAddr::from((self.wake_ip, self.port));
        let _ = TcpStream::connect_timeout(&wake_addr, Duration::from_millis(150));

        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
            info!(port = self.port, "stopped Shelf LAN share server");
        }
    }
}

impl Drop for LanShareServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Detects the machine's active outbound LAN IPv4 address using an unconnected-wire UDP route
/// probe (`UdpSocket::bind("0.0.0.0:0")` -> `connect("8.8.8.8:80")` -> `local_addr()`).
///
/// Sends zero packets on the network and requires no Win32 FFI.
pub fn detect_local_ipv4() -> Result<Ipv4Addr, LanShareError> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|_| LanShareError::NoLocalNetwork)?;
    sock.connect("8.8.8.8:80")
        .map_err(|_| LanShareError::NoLocalNetwork)?;
    match sock
        .local_addr()
        .map_err(|_| LanShareError::NoLocalNetwork)?
        .ip()
    {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Ok(ip),
        _ => Err(LanShareError::NoLocalNetwork),
    }
}

/// Generates a cryptographically random 12-character lowercase hexadecimal token.
pub fn generate_lan_token() -> Result<String, LanShareError> {
    let mut bytes = [0u8; LAN_TOKEN_BYTES];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|err| LanShareError::RngFailed(err.to_string()))?;
    let mut out = String::with_capacity(LAN_TOKEN_BYTES * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

/// Constant-time byte slice equality check to prevent token timing leaks.
pub fn constant_time_eq(expected: &[u8], provided: &[u8]) -> bool {
    let mut diff = expected.len() ^ provided.len();
    let max_len = expected.len().max(provided.len());
    for idx in 0..max_len {
        let a = expected.get(idx).copied().unwrap_or(0);
        let b = provided.get(idx).copied().unwrap_or(0);
        diff |= usize::from(a ^ b);
    }
    black_box(diff) == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedRoute {
    Listing,
    Download(usize),
    NotFound,
}

fn parse_request_route(method: &str, raw_target: &str, expected_token: &str) -> ParsedRoute {
    if !method.eq_ignore_ascii_case("GET") {
        return ParsedRoute::NotFound;
    }
    // Strip optional query string and reject path traversal / backslashes / control chars.
    let path = raw_target.split('?').next().unwrap_or("");
    if !path.starts_with('/')
        || path.contains("..")
        || path.contains('\\')
        || path.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return ParsedRoute::NotFound;
    }

    let trimmed = path.trim_start_matches('/').trim_end_matches('/');
    let mut parts = trimmed.split('/');
    let Some(token_seg) = parts.next() else {
        return ParsedRoute::NotFound;
    };
    if !constant_time_eq(expected_token.as_bytes(), token_seg.as_bytes()) {
        return ParsedRoute::NotFound;
    }

    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => ParsedRoute::Listing,
        (Some("download"), Some(index_seg), None) => {
            if index_seg.is_empty() || !index_seg.bytes().all(|b| b.is_ascii_digit()) {
                return ParsedRoute::NotFound;
            }
            match index_seg.parse::<usize>() {
                Ok(idx) => ParsedRoute::Download(idx),
                Err(_) => ParsedRoute::NotFound,
            }
        }
        _ => ParsedRoute::NotFound,
    }
}

fn accept_loop(
    listener: TcpListener,
    token: String,
    files: Arc<RwLock<Vec<PathBuf>>>,
    stop_flag: Arc<AtomicBool>,
) {
    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                debug!(%peer, "accepted Shelf LAN share HTTP client");
                let conn_token = token.clone();
                let conn_files = Arc::clone(&files);
                if let Err(err) = thread::Builder::new()
                    .name("veilx-lan-client".to_owned())
                    .spawn(move || handle_client(stream, &conn_token, &conn_files))
                {
                    warn!(error = %err, "failed to spawn LAN share client handler thread");
                }
            }
            Err(err) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                warn!(error = %err, "LAN share TcpListener::accept returned error");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn handle_client(mut stream: TcpStream, expected_token: &str, files: &Arc<RwLock<Vec<PathBuf>>>) {
    let _ = stream.set_read_timeout(Some(CLIENT_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT));

    let request_line = {
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(n) if n > MAX_REQUEST_LINE_BYTES => {
                let _ = write_not_found(&mut stream);
                return;
            }
            Ok(_) => {}
        }
        // Drain remaining HTTP request headers up to the empty CRLF line.
        let mut hdr_buf = String::new();
        for _ in 0..MAX_HEADER_LINES {
            hdr_buf.clear();
            match reader.read_line(&mut hdr_buf) {
                Ok(0) | Err(_) => break,
                Ok(_) if hdr_buf == "\r\n" || hdr_buf == "\n" => break,
                Ok(_) => {}
            }
        }
        line
    };

    let mut tokens = request_line.split_whitespace();
    let method = tokens.next().unwrap_or("");
    let target = tokens.next().unwrap_or("");

    match parse_request_route(method, target, expected_token) {
        ParsedRoute::Listing => {
            let snapshot = {
                let guard = match files.read() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.clone()
            };
            let html = render_listing_html(expected_token, &snapshot);
            let _ = write_html_response(&mut stream, &html);
        }
        ParsedRoute::Download(idx) => {
            let maybe_path = {
                let guard = match files.read() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.get(idx).cloned()
            };
            match maybe_path {
                Some(path) => {
                    if let Err(err) = stream_file_download(&mut stream, &path) {
                        debug!(path = %path.display(), error = %err, "failed to stream shelf file download");
                    }
                }
                None => {
                    let _ = write_not_found(&mut stream);
                }
            }
        }
        ParsedRoute::NotFound => {
            let _ = write_not_found(&mut stream);
        }
    }
}

fn stream_file_download(stream: &mut TcpStream, path: &Path) -> io::Result<()> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(_) => return write_not_found(stream),
    };
    let meta = match file.metadata() {
        Ok(m) if m.is_file() => m,
        _ => return write_not_found(stream),
    };

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    let content_disposition = build_content_disposition(file_name);
    let content_length = meta.len();

    let headers = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: application/octet-stream\r\n\
         Content-Disposition: {content_disposition}\r\n\
         Content-Length: {content_length}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(headers.as_bytes())?;
    io::copy(&mut file, stream)?;
    stream.flush()
}

fn write_html_response(stream: &mut TcpStream, html: &str) -> io::Result<()> {
    let headers = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        html.len()
    );
    stream.write_all(headers.as_bytes())?;
    stream.write_all(html.as_bytes())?;
    stream.flush()
}

fn write_not_found(stream: &mut TcpStream) -> io::Result<()> {
    const BODY: &[u8] = b"Not Found";
    let headers = format!(
        "HTTP/1.1 404 Not Found\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        BODY.len()
    );
    stream.write_all(headers.as_bytes())?;
    stream.write_all(BODY)?;
    stream.flush()
}

/// Renders a dark-themed mobile-responsive HTML download page listing all currently shared files.
pub fn render_listing_html(token: &str, files: &[PathBuf]) -> String {
    let mut cards = String::new();
    let mut downloadable_count: usize = 0;

    for (idx, path) in files.iter().enumerate() {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        downloadable_count += 1;
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("dosya");
        let safe_name = html_escape(raw_name);
        let size_label = format_size(meta.len());
        let _ = write!(
            &mut cards,
            "<div class=\"card\">\
               <div class=\"meta\">\
                 <div class=\"name\">{safe_name}</div>\
                 <div class=\"size\">{size_label}</div>\
               </div>\
               <a class=\"btn\" href=\"/{token}/download/{idx}\">İndir</a>\
             </div>"
        );
    }

    if downloadable_count == 0 {
        cards.push_str(
            "<div class=\"empty\">Şu anda paylaşılabilir dosya yok. Bilgisayarda adaya dosya bırakıp sayfayı yenileyin.</div>",
        );
    }

    format!(
        "<!DOCTYPE html>\
<html lang=\"tr\">\
<head>\
<meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>VeilX · Dosya Paylaşımı</title>\
<style>\
*{{box-sizing:border-box;margin:0;padding:0}}\
body{{background:#09090b;color:#f4f4f5;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;padding:24px 16px;min-height:100vh}}\
.wrap{{max-width:480px;margin:0 auto}}\
.hdr{{display:flex;align-items:baseline;justify-content:space-between;margin-bottom:18px;padding-bottom:12px;border-bottom:1px solid rgba(255,255,255,.1)}}\
h1{{font-size:20px;font-weight:700;letter-spacing:-.02em}}\
.cnt{{font-size:13px;color:#a1a1aa}}\
.list{{display:flex;flex-direction:column;gap:10px}}\
.card{{display:flex;align-items:center;justify-content:space-between;gap:12px;background:#141418;border:1px solid rgba(255,255,255,.09);border-radius:14px;padding:14px}}\
.meta{{min-width:0;flex:1}}\
.name{{font-size:14px;font-weight:600;color:#f4f4f5;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}}\
.size{{font-size:12px;color:#a1a1aa;margin-top:3px}}\
.btn{{flex-shrink:0;background:#eaeaea;color:#09090b;text-decoration:none;font-size:13px;font-weight:600;padding:9px 16px;border-radius:999px}}\
.btn:active{{background:#d4d4d8}}\
.empty{{background:#141418;border:1px solid rgba(255,255,255,.09);border-radius:14px;padding:24px;text-align:center;color:#a1a1aa;font-size:13px;line-height:1.5}}\
.foot{{margin-top:20px;text-align:center;font-size:11px;color:#71717a}}\
</style>\
</head>\
<body>\
<div class=\"wrap\">\
  <div class=\"hdr\">\
    <h1>VeilX Raf</h1>\
    <span class=\"cnt\">{downloadable_count} dosya</span>\
  </div>\
  <div class=\"list\">{cards}</div>\
  <div class=\"foot\">Yerel Wi-Fi üzerinden doğrudan aktarım</div>\
</div>\
</body>\
</html>"
    )
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < MB {
        format!("{:.1} KB", value / KB)
    } else if value < GB {
        format!("{:.2} MB", value / MB)
    } else {
        format!("{:.2} GB", value / GB)
    }
}

/// Builds a header-injection-safe `Content-Disposition: attachment` header value.
pub fn build_content_disposition(file_name: &str) -> String {
    let sanitized_ascii: String = file_name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '"' | '\\' | '/' | ';') && !c.is_control())
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();

    let fallback = if sanitized_ascii.trim().is_empty() {
        "download"
    } else {
        sanitized_ascii.as_str()
    };

    let cleaned_utf8: String = file_name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '/' | '\\') && !c.is_control())
        .collect();
    let utf8_name = if cleaned_utf8.trim().is_empty() {
        "download"
    } else {
        cleaned_utf8.as_str()
    };

    let mut encoded = String::with_capacity(utf8_name.len());
    for byte in utf8_name.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(*byte));
        } else {
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }

    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::atomic::AtomicU64;

    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn write_temp_file(name: &str, body: &[u8]) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "veilx_lan_share_test_{}_{}",
            std::process::id(),
            seq
        ));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(name);
        std::fs::write(&path, body)?;
        Ok(path)
    }

    fn http_get(port: u16, target: &str) -> Result<String, Box<dyn std::error::Error>> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        let req = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes())?;
        let mut resp = String::new();
        stream.read_to_string(&mut resp)?;
        Ok(resp)
    }

    #[test]
    fn generates_12_char_hex_tokens_and_validates_routes() -> Result<(), Box<dyn std::error::Error>> {
        let t1 = generate_lan_token()?;
        let t2 = generate_lan_token()?;
        assert_eq!(t1.len(), 12);
        assert_eq!(t2.len(), 12);
        assert!(t1.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(t1, t2);

        assert_eq!(
            parse_request_route("GET", &format!("/{t1}"), &t1),
            ParsedRoute::Listing
        );
        assert_eq!(
            parse_request_route("GET", &format!("/{t1}/download/0"), &t1),
            ParsedRoute::Download(0)
        );
        // Wrong token, invalid index, path traversal, or non-GET method are rejected.
        assert_eq!(
            parse_request_route("GET", "/000000000000", &t1),
            ParsedRoute::NotFound
        );
        assert_eq!(
            parse_request_route("GET", &format!("/{t1}/download/abc"), &t1),
            ParsedRoute::NotFound
        );
        assert_eq!(
            parse_request_route("GET", &format!("/{t1}/download/../Cargo.toml"), &t1),
            ParsedRoute::NotFound
        );
        assert_eq!(
            parse_request_route("POST", &format!("/{t1}"), &t1),
            ParsedRoute::NotFound
        );
        Ok(())
    }

    #[test]
    fn renders_escaped_dark_html_listing() -> Result<(), Box<dyn std::error::Error>> {
        let f1 = write_temp_file("rapor_2026.pdf", b"PDF-CONTENT")?;
        let html = render_listing_html("abcdef012345", std::slice::from_ref(&f1));
        assert!(html.contains("VeilX Raf"));
        assert!(html.contains("1 dosya"));
        assert!(html.contains("rapor_2026.pdf"));
        assert!(html.contains("/abcdef012345/download/0"));

        assert_eq!(
            html_escape("<script>\"a&b\"</script>"),
            "&lt;script&gt;&quot;a&amp;b&quot;&lt;/script&gt;"
        );

        let _ = std::fs::remove_file(&f1);
        if let Some(parent) = f1.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        Ok(())
    }

    #[test]
    fn serves_live_listing_streams_downloads_and_rejects_bad_requests(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let f1 = write_temp_file("notlar.txt", b"Merhaba VeilX!")?;
        let f2 = write_temp_file("ikinci.bin", b"0123456789")?;

        let mut server = LanShareServer::start_with_bind(
            "127.0.0.1:0",
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            vec![f1.clone()],
        )?;
        let port = server.port();
        let token = server.token().to_owned();

        // 1. Listing HTML succeeds with valid token.
        let listing = http_get(port, &format!("/{token}"))?;
        assert!(listing.starts_with("HTTP/1.1 200 OK"));
        assert!(listing.contains("notlar.txt"));
        assert!(listing.contains(&format!("/{token}/download/0")));

        // 2. Download streams exact bytes with attachment Content-Disposition and Content-Length.
        let dl0 = http_get(port, &format!("/{token}/download/0"))?;
        assert!(dl0.starts_with("HTTP/1.1 200 OK"));
        assert!(dl0.contains("Content-Disposition: attachment; filename=\"notlar.txt\""));
        assert!(dl0.contains("Content-Length: 14"));
        assert!(dl0.ends_with("\r\n\r\nMerhaba VeilX!"));

        // 3. Out-of-bounds index & wrong token return 404.
        let bad_idx = http_get(port, &format!("/{token}/download/5"))?;
        assert!(bad_idx.starts_with("HTTP/1.1 404 Not Found"));
        let bad_tok = http_get(port, "/deadbeefcafe/download/0")?;
        assert!(bad_tok.starts_with("HTTP/1.1 404 Not Found"));

        // 4. Live update_files exposes newly dropped file without restarting server.
        server.update_files(vec![f1.clone(), f2.clone()]);
        let dl1 = http_get(port, &format!("/{token}/download/1"))?;
        assert!(dl1.starts_with("HTTP/1.1 200 OK"));
        assert!(dl1.ends_with("\r\n\r\n0123456789"));

        // 5. Clean immediate shutdown.
        server.stop();

        let _ = std::fs::remove_file(&f1);
        let _ = std::fs::remove_file(&f2);
        if let Some(p) = f1.parent() {
            let _ = std::fs::remove_dir(p);
        }
        if let Some(p) = f2.parent() {
            let _ = std::fs::remove_dir(p);
        }
        Ok(())
    }
}
