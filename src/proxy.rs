//! Proxy resolution & TCP tunneling (HTTP CONNECT + SOCKS5) for Gemini REST & Live WebSocket.
//! Order in `Auto` mode: config `proxy.url` -> env (`HTTPS_PROXY`/`ALL_PROXY`/`HTTP_PROXY`) -> Windows system proxy.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::ptr::{null, null_mut};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_AUTO_DETECT_TYPE_DHCP,
    WINHTTP_AUTO_DETECT_TYPE_DNS_A, WINHTTP_AUTOPROXY_AUTO_DETECT, WINHTTP_AUTOPROXY_CONFIG_URL,
    WINHTTP_AUTOPROXY_OPTIONS, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO,
    WinHttpCloseHandle, WinHttpGetDefaultProxyConfiguration, WinHttpGetIEProxyConfigForCurrentUser,
    WinHttpGetProxyForUrl, WinHttpOpen,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Use `proxy.url` if set, else env vars, else Windows System Proxy.
    #[default]
    Auto,
    /// Use only `proxy.url` from config.json.
    Manual,
    /// Connect directly without a proxy (only allowed when `require` is false).
    Direct,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub mode: ProxyMode,
    /// Optional explicit proxy URL, e.g. `"http://127.0.0.1:10808"` or `"socks5://127.0.0.1:10808"`.
    pub url: Option<String>,
    /// Always route Gemini traffic through a proxy; refuse direct connections if no proxy is active.
    pub require: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mode: ProxyMode::Auto,
            url: None,
            require: true,
        }
    }
}

pub fn resolve_proxy_url(target_url: &str, cfg: &ProxyConfig) -> Result<Option<String>, String> {
    if cfg.mode == ProxyMode::Direct {
        if cfg.require {
            return Err("Proxy is required (proxy.require=true), cannot use direct mode".into());
        }
        return Ok(None);
    }

    if let Some(explicit) = cfg.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(with_scheme(explicit)));
    }

    if cfg.mode == ProxyMode::Manual {
        return if cfg.require {
            Err("proxy.mode is manual and proxy.require is true, but proxy.url is empty".into())
        } else {
            Ok(None)
        };
    }

    let parsed = Url::parse(target_url).map_err(|_| "Invalid target URL".to_string())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "Target URL has no host".to_string())?;
    let scheme = if parsed.scheme() == "wss" {
        "https"
    } else if parsed.scheme() == "ws" {
        "http"
    } else {
        parsed.scheme()
    };

    if let Some(env_proxy) = resolve_env_proxy(scheme, host) {
        return Ok(Some(env_proxy));
    }

    let check_url = format!("{scheme}://{host}/");
    if let Some(win_proxy) = windows_system_proxy(&check_url, host) {
        return Ok(Some(with_scheme(&win_proxy)));
    }

    if cfg.require {
        return Err(
            "No active proxy found (set Windows System Proxy or proxy.url in config.json)".into(),
        );
    }
    Ok(None)
}

pub fn resolve_ureq_proxy(
    target_url: &str,
    cfg: &ProxyConfig,
) -> Result<Option<ureq::Proxy>, String> {
    let Some(proxy_url) = resolve_proxy_url(target_url, cfg)? else {
        return Ok(None);
    };
    tracing::debug!(proxy = %redact(&proxy_url), "routing HTTP request through proxy");
    let proxy = ureq::Proxy::new(&proxy_url)
        .map_err(|e| format!("Invalid proxy URL '{}': {e}", redact(&proxy_url)))?;
    Ok(Some(proxy))
}

/// Opens a TCP stream to `target_host:target_port`, tunneled through the resolved proxy
/// (HTTP CONNECT or SOCKS5). Refuses direct connections when `cfg.require` is true.
pub fn connect_tcp_for_ws(
    ws_url: &str,
    target_host: &str,
    target_port: u16,
    cfg: &ProxyConfig,
) -> Result<TcpStream, String> {
    let Some(proxy_url) = resolve_proxy_url(ws_url, cfg)? else {
        let addrs: Vec<_> = (target_host, target_port)
            .to_socket_addrs()
            .map_err(|e| format!("DNS resolution failed for {target_host}: {e}"))?
            .collect();
        for addr in addrs {
            if let Ok(stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
        }
        return Err(format!("Could not connect directly to {target_host}:{target_port}"));
    };

    tracing::info!(
        host = target_host,
        proxy = %redact(&proxy_url),
        "routing Gemini Live WebSocket through proxy"
    );

    let parsed = Url::parse(&proxy_url)
        .map_err(|_| format!("Invalid proxy URL '{}'", redact(&proxy_url)))?;
    let proxy_host = parsed
        .host_str()
        .ok_or_else(|| "Proxy URL has no host".to_string())?;
    let proxy_port = parsed.port_or_known_default().unwrap_or(match parsed.scheme() {
        "socks5" | "socks5h" => 1080,
        "https" => 443,
        _ => 8080,
    });

    let addrs: Vec<_> = (proxy_host, proxy_port)
        .to_socket_addrs()
        .map_err(|e| format!("Could not resolve proxy host {proxy_host}: {e}"))?
        .collect();
    let mut stream = None;
    for addr in addrs {
        if let Ok(s) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            stream = Some(s);
            break;
        }
    }
    let mut stream = stream.ok_or_else(|| {
        format!(
            "Could not connect to proxy {} (is your VPN/proxy running?)",
            redact(&proxy_url)
        )
    })?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(CONNECT_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONNECT_TIMEOUT));

    match parsed.scheme().to_ascii_lowercase().as_str() {
        "socks5" | "socks5h" => {
            socks5_connect(&mut stream, &parsed, target_host, target_port)?;
        }
        "http" | "https" => {
            http_connect_tunnel(&mut stream, &parsed, target_host, target_port)?;
        }
        other => {
            return Err(format!("Unsupported proxy scheme '{other}'"));
        }
    }

    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

fn http_connect_tunnel(
    stream: &mut TcpStream,
    proxy: &Url,
    target_host: &str,
    target_port: u16,
) -> Result<(), String> {
    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let mut req = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: keep-alive\r\n"
    );
    if !proxy.username().is_empty() || proxy.password().is_some() {
        let creds = format!(
            "{}:{}",
            proxy.username(),
            proxy.password().unwrap_or_default()
        );
        req.push_str(&format!(
            "Proxy-Authorization: Basic {}\r\n",
            crate::cloud::base64(creds.as_bytes())
        ));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Failed sending HTTP CONNECT to proxy: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("Failed flushing HTTP CONNECT to proxy: {e}"))?;

    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while buf.len() < 8192 {
        let n = stream
            .read(&mut byte)
            .map_err(|e| format!("Failed reading HTTP CONNECT response from proxy: {e}"))?;
        if n == 0 {
            return Err("Proxy closed connection during HTTP CONNECT".into());
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&buf);
    let status_line = header_str.lines().next().unwrap_or("");
    let ok = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .is_some_and(|code| (200..300).contains(&code));
    if !ok {
        return Err(format!("Proxy rejected HTTP CONNECT tunnel: {status_line}"));
    }
    Ok(())
}

fn socks5_connect(
    stream: &mut TcpStream,
    proxy: &Url,
    target_host: &str,
    target_port: u16,
) -> Result<(), String> {
    let has_auth = !proxy.username().is_empty() || proxy.password().is_some();
    let greeting: Vec<u8> = if has_auth {
        vec![0x05, 0x02, 0x00, 0x02]
    } else {
        vec![0x05, 0x01, 0x00]
    };
    stream
        .write_all(&greeting)
        .map_err(|e| format!("SOCKS5 greeting failed: {e}"))?;

    let mut method_resp = [0u8; 2];
    stream
        .read_exact(&mut method_resp)
        .map_err(|e| format!("SOCKS5 greeting reply failed: {e}"))?;
    if method_resp[0] != 0x05 {
        return Err("Invalid SOCKS5 proxy response".into());
    }
    match method_resp[1] {
        0x00 => {}
        0x02 if has_auth => {
            let u = proxy.username().as_bytes();
            let p = proxy.password().unwrap_or_default().as_bytes();
            if u.len() > 255 || p.len() > 255 {
                return Err("SOCKS5 credentials too long".into());
            }
            let mut auth = Vec::with_capacity(3 + u.len() + p.len());
            auth.push(0x01);
            auth.push(u.len() as u8);
            auth.extend_from_slice(u);
            auth.push(p.len() as u8);
            auth.extend_from_slice(p);
            stream
                .write_all(&auth)
                .map_err(|e| format!("SOCKS5 auth send failed: {e}"))?;
            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .map_err(|e| format!("SOCKS5 auth reply failed: {e}"))?;
            if auth_resp[1] != 0x00 {
                return Err("SOCKS5 proxy authentication failed".into());
            }
        }
        0xFF => return Err("SOCKS5 proxy rejected authentication methods".into()),
        other => return Err(format!("Unsupported SOCKS5 auth method {other:#x}")),
    }

    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err("Target hostname too long for SOCKS5".into());
    }
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&target_port.to_be_bytes());
    stream
        .write_all(&req)
        .map_err(|e| format!("SOCKS5 CONNECT failed: {e}"))?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .map_err(|e| format!("SOCKS5 CONNECT reply failed: {e}"))?;
    if head[1] != 0x00 {
        return Err(format!("SOCKS5 proxy failed to connect (code {})", head[1]));
    }
    match head[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            let _ = stream.read_exact(&mut skip);
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .map_err(|e| format!("SOCKS5 reply truncated: {e}"))?;
            let mut skip = vec![0u8; usize::from(len[0]) + 2];
            let _ = stream.read_exact(&mut skip);
        }
        0x04 => {
            let mut skip = [0u8; 18];
            let _ = stream.read_exact(&mut skip);
        }
        _ => {}
    }
    Ok(())
}

fn resolve_env_proxy(scheme: &str, host: &str) -> Option<String> {
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .or_else(|| std::env::var(name.to_lowercase()).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let candidate = if scheme == "https" {
        env("HTTPS_PROXY")
    } else {
        env("HTTP_PROXY")
    }
    .or_else(|| env("ALL_PROXY"))?;
    let bypassed = env("NO_PROXY").is_some_and(|list| no_proxy_matches(&list, host));
    (!bypassed).then(|| with_scheme(&candidate))
}

fn with_scheme(proxy: &str) -> String {
    let proxy = proxy.trim();
    if proxy.contains("://") {
        proxy.to_owned()
    } else {
        format!("http://{proxy}")
    }
}

pub fn redact(proxy: &str) -> String {
    match proxy.split_once('@') {
        Some((scheme_and_creds, rest)) => {
            let scheme = scheme_and_creds
                .split_once("://")
                .map_or("", |(s, _)| s);
            if scheme.is_empty() {
                rest.to_owned()
            } else {
                format!("{scheme}://{rest}")
            }
        }
        None => proxy.to_owned(),
    }
}

fn no_proxy_matches(list: &str, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    list.split([',', ' '])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .any(|entry| {
            if entry == "*" {
                return true;
            }
            let entry = entry
                .rsplit_once(':')
                .filter(|(name, port)| !name.contains(':') && port.parse::<u16>().is_ok())
                .map_or(entry, |(name, _)| name);
            let entry = entry.trim_start_matches("*.").trim_start_matches('.');
            let entry = entry.to_ascii_lowercase();
            host == entry || host.ends_with(&format!(".{entry}"))
        })
}

fn windows_system_proxy(url: &str, host: &str) -> Option<String> {
    let scheme = url.split_once("://").map_or("https", |(s, _)| s);
    let mut user = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG {
        fAutoDetect: 0,
        lpszAutoConfigUrl: null_mut(),
        lpszProxy: null_mut(),
        lpszProxyBypass: null_mut(),
    };
    let read = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut user) } != 0;
    if read {
        let auto_config = take_wide(user.lpszAutoConfigUrl);
        let manual = take_wide(user.lpszProxy);
        let bypass = take_wide(user.lpszProxyBypass);
        if (user.fAutoDetect != 0 || auto_config.is_some())
            && let Some(pac_proxy) =
                automatic_pac(url, auto_config.as_deref(), user.fAutoDetect != 0)
        {
            return pick_from_list(&pac_proxy, scheme);
        }
        if let Some(manual) = manual {
            if bypass.as_deref().is_some_and(|b| bypass_matches(b, host)) {
                return None;
            }
            return pick_from_list(&manual, scheme);
        }
        return None;
    }
    machine_proxy(scheme, host)
}

fn automatic_pac(url: &str, script: Option<&str>, detect: bool) -> Option<String> {
    let agent = wide("HexAPI");
    let session = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        )
    };
    if session.is_null() {
        return None;
    }
    let url_w = wide(url);
    let script_w = script.map(wide);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS {
        dwFlags: 0,
        dwAutoDetectFlags: 0,
        lpszAutoConfigUrl: null(),
        lpvReserved: null_mut(),
        dwReserved: 0,
        fAutoLogonIfChallenged: 1,
    };
    if let Some(script_w) = &script_w {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = script_w.as_ptr();
    }
    if detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    let mut info = WINHTTP_PROXY_INFO {
        dwAccessType: 0,
        lpszProxy: null_mut(),
        lpszProxyBypass: null_mut(),
    };
    let found =
        unsafe { WinHttpGetProxyForUrl(session, url_w.as_ptr(), &mut options, &mut info) } != 0;
    unsafe { WinHttpCloseHandle(session) };
    if !found {
        return None;
    }
    let proxy = take_wide(info.lpszProxy);
    drop(take_wide(info.lpszProxyBypass));
    (info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY)
        .then_some(proxy)
        .flatten()
}

fn machine_proxy(scheme: &str, host: &str) -> Option<String> {
    let mut info = WINHTTP_PROXY_INFO {
        dwAccessType: 0,
        lpszProxy: null_mut(),
        lpszProxyBypass: null_mut(),
    };
    if unsafe { WinHttpGetDefaultProxyConfiguration(&mut info) } == 0 {
        return None;
    }
    let proxy = take_wide(info.lpszProxy);
    let bypass = take_wide(info.lpszProxyBypass);
    if info.dwAccessType != WINHTTP_ACCESS_TYPE_NAMED_PROXY
        || bypass.as_deref().is_some_and(|b| bypass_matches(b, host))
    {
        return None;
    }
    pick_from_list(&proxy?, scheme)
}

fn pick_from_list(list: &str, scheme: &str) -> Option<String> {
    let entries: Vec<&str> = list
        .split([';', ' '])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    let named = |name: &str| {
        entries.iter().find_map(|entry| {
            entry
                .split_once('=')
                .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.to_owned())
        })
    };
    named(scheme)
        .or_else(|| {
            entries
                .iter()
                .find(|e| !e.contains('='))
                .map(|e| (*e).to_owned())
        })
        .or_else(|| named("http"))
        .or_else(|| named("socks").map(|v| format!("socks5://{v}")))
        .filter(|e| !e.eq_ignore_ascii_case("DIRECT"))
}

fn bypass_matches(list: &str, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    list.split([';', ',', ' '])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .any(|entry| {
            if entry.eq_ignore_ascii_case("<local>") {
                return !host.contains('.');
            }
            wildcard(&entry.to_ascii_lowercase(), &host)
        })
}

fn wildcard(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, rest)) => {
            text.starts_with(head)
                && (0..=text.len() - head.len())
                    .any(|skip| wildcard(rest, &text[head.len() + skip..]))
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn take_wide(pointer: *mut u16) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    let length = (0..).take_while(|&i| unsafe { *pointer.add(i) } != 0).count();
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) });
    unsafe { GlobalFree(pointer.cast()) };
    Some(text).filter(|t| !t.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_proxy_from_windows_list() {
        assert_eq!(
            pick_from_list("127.0.0.1:10808", "https").as_deref(),
            Some("127.0.0.1:10808")
        );
        assert_eq!(
            pick_from_list("http=127.0.0.1:8080;https=127.0.0.1:8443", "https").as_deref(),
            Some("127.0.0.1:8443")
        );
        assert_eq!(
            pick_from_list("socks=127.0.0.1:10808", "https").as_deref(),
            Some("socks5://127.0.0.1:10808")
        );
    }

    #[test]
    fn manual_mode_with_require_rejects_empty_url() {
        let cfg = ProxyConfig {
            mode: ProxyMode::Manual,
            url: None,
            require: true,
        };
        assert!(resolve_proxy_url("https://generativelanguage.googleapis.com", &cfg).is_err());
    }

    #[test]
    fn explicit_url_overrides_system_proxy() {
        let cfg = ProxyConfig {
            mode: ProxyMode::Auto,
            url: Some("127.0.0.1:10808".into()),
            require: true,
        };
        assert_eq!(
            resolve_proxy_url("wss://generativelanguage.googleapis.com", &cfg).unwrap(),
            Some("http://127.0.0.1:10808".into())
        );
    }
}
