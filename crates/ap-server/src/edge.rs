//! Who is really connecting, and over what (ARCHITECTURE 8, "Edge").
//!
//! The server sees the TCP peer address of every connection. Behind a reverse proxy that is the
//! proxy, and the real client, the scheme the browser used, and the host it asked for arrive in
//! `X-Forwarded-For`, `X-Forwarded-Proto`, `X-Forwarded-Host`, or `Forwarded`: headers that any
//! client can also write. They are therefore believed **only when the peer address is in
//! `server.trusted_proxies`**. The peer address, never a header, decides trust.
//!
//! [`Edge::inspect`] turns a connection and its headers into a [`ClientInfo`] that the outermost
//! middleware ([`crate::headers::security_headers`]) puts into the request extensions:
//!
//! - the effective client address (for the login throttle and the debug events): the first address
//!   of the forwarding chain, read from the right, that is not itself a trusted proxy;
//! - the effective scheme (own TLS, or a trusted proxy that says `https`): decides HSTS and the
//!   `Secure` flag of cookies;
//! - the forwarded host, for building external URLs ([`ClientInfo::origin`]);
//! - whether the peer may assert a login identity (`[auth.proxy] trusted_proxies`).

use std::net::{IpAddr, SocketAddr};

use ap_config::{Config, TrustedProxies};
use axum::extract::connect_info::Connected;
use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use axum::serve::IncomingStream;

/// The TCP peer address of a connection, as `ConnectInfo` carries it. Its own type (rather than
/// `SocketAddr`) so one `Connected` impl serves the plain listener and the TLS listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerAddr(pub SocketAddr);

impl Connected<IncomingStream<'_, tokio::net::TcpListener>> for PeerAddr {
    fn connect_info(stream: IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// What is known about the connection of one request. Always present in the request extensions
/// (the outermost middleware adds it); without a peer address (an in-process test) nothing is
/// trusted.
#[derive(Debug, Clone, Default)]
pub struct ClientInfo {
    /// The TCP peer, IPv4-mapped addresses folded to IPv4.
    pub peer: Option<IpAddr>,
    /// The peer is in `server.trusted_proxies`.
    pub peer_trusted: bool,
    /// The peer may assert a login identity: it is in the `[auth.proxy]` list. False unless the
    /// proxy login is configured.
    pub login_peer_trusted: bool,
    /// The address of the client: from the forwarding chain when the peer is trusted, else the peer.
    pub client_ip: Option<IpAddr>,
    /// The request reached the browser over https (own TLS, or a trusted proxy said so).
    pub https: bool,
    /// The host the browser asked for, from a trusted proxy only (`host[:port]`, validated).
    pub host: Option<String>,
}

impl ClientInfo {
    /// The address to show in logs and to key throttles by: the client address, else the peer.
    pub fn ip_text(&self) -> String {
        self.client_ip
            .or(self.peer)
            .map_or_else(|| "unknown".to_owned(), |ip| ip.to_string())
    }

    /// `scheme://host` of the address the browser used, for building external URLs (redirects,
    /// callbacks), or None when no trusted proxy said which host it was.
    pub fn origin(&self) -> Option<String> {
        let host = self.host.as_deref()?;
        Some(format!(
            "{}://{host}",
            if self.https { "https" } else { "http" }
        ))
    }
}

/// The trust rules of the process, built once from the config.
#[derive(Debug, Clone)]
pub struct Edge {
    trusted: TrustedProxies,
    tls: bool,
    /// `max-age` of HSTS, None when `server.hsts = false`.
    pub hsts_max_age: Option<u32>,
    /// The proxy login: who may assert an identity and which headers carry it.
    login: Option<LoginEdge>,
}

#[derive(Debug, Clone)]
struct LoginEdge {
    trusted: TrustedProxies,
    headers: Vec<HeaderName>,
}

impl Edge {
    /// `login_proxy` is the proxy login when one is configured: its trusted list and the names of
    /// the headers it reads.
    pub fn new(config: &Config, login_proxy: Option<(TrustedProxies, Vec<HeaderName>)>) -> Self {
        // Validated at config load; an unparsable list here would be a bug, and an empty list is
        // the safe fallback.
        let trusted =
            TrustedProxies::parse(&config.server.trusted_proxies, "server.trusted_proxies")
                .unwrap_or_default();
        Self {
            trusted,
            tls: config.server.tls_enabled(),
            hsts_max_age: config
                .server
                .hsts_enabled()
                .then_some(config.server.hsts_max_age_secs),
            login: login_proxy.map(|(trusted, headers)| LoginEdge { trusted, headers }),
        }
    }

    /// Whether the server terminates TLS itself.
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// Removes the login headers from a request whose peer may not assert an identity, so that
    /// nothing downstream (a handler, a log line) ever sees a value a stranger wrote.
    pub fn strip_untrusted_login_headers(&self, headers: &mut HeaderMap, info: &ClientInfo) {
        if info.login_peer_trusted {
            return;
        }
        if let Some(login) = &self.login {
            for name in &login.headers {
                headers.remove(name);
            }
        }
    }

    /// Reads the connection and the forwarding headers of a request.
    pub fn inspect(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> ClientInfo {
        let peer = peer.map(|p| p.ip().to_canonical());
        let peer_trusted = peer.is_some_and(|ip| self.trusted.contains(ip));
        let login_peer_trusted = match (&self.login, peer) {
            (Some(login), Some(ip)) => login.trusted.contains(ip),
            _ => false,
        };
        let mut info = ClientInfo {
            peer,
            peer_trusted,
            login_peer_trusted,
            client_ip: peer,
            https: self.tls,
            host: None,
        };
        if peer_trusted {
            let fwd = Forwarded::read(headers);
            if let Some(ip) = fwd.client(&self.trusted) {
                info.client_ip = Some(ip);
            }
            if fwd.proto == Some(Proto::Https) {
                info.https = true;
            }
            info.host = fwd.host;
        }
        info
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proto {
    Http,
    Https,
}

/// The forwarding headers of a request, parsed. Nothing here is trusted yet.
#[derive(Debug, Default, PartialEq, Eq)]
struct Forwarded {
    /// The chain, client first. `None` is an entry that is not an address (`unknown`,
    /// `_obfuscated`, garbage).
    chain: Vec<Option<IpAddr>>,
    proto: Option<Proto>,
    host: Option<String>,
}

impl Forwarded {
    /// `Forwarded` (RFC 7239) when present, else the `X-Forwarded-*` headers.
    fn read(headers: &HeaderMap) -> Self {
        let standard = joined(headers, &header::FORWARDED);
        if !standard.is_empty() {
            return Self::from_forwarded(&standard);
        }
        let xff = joined(headers, &HeaderName::from_static("x-forwarded-for"));
        let proto = joined(headers, &HeaderName::from_static("x-forwarded-proto"));
        let host = joined(headers, &HeaderName::from_static("x-forwarded-host"));
        Self {
            chain: xff
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(|s| parse_node(s.trim()))
                .collect(),
            // Only the first (client-facing) value of a list counts.
            proto: first(&proto).and_then(parse_proto),
            host: first(&host).and_then(valid_host),
        }
    }

    fn from_forwarded(value: &str) -> Self {
        let mut out = Self::default();
        let mut first_element = true;
        for element in split_outside_quotes(value, ',') {
            let mut proto = None;
            let mut host = None;
            let mut node = None;
            for pair in split_outside_quotes(&element, ';') {
                let Some((key, val)) = pair.split_once('=') else {
                    continue;
                };
                let val = unquote(val.trim());
                match key.trim().to_ascii_lowercase().as_str() {
                    "for" => node = Some(parse_node(val)),
                    "proto" => proto = parse_proto(val),
                    "host" => host = valid_host(val),
                    _ => {}
                }
            }
            // A hop without `for=` still occupies a place in the chain.
            out.chain.push(node.unwrap_or(None));
            if first_element {
                out.proto = proto;
                out.host = host;
                first_element = false;
            }
        }
        out
    }

    /// The client address: the chain is read from the right, skipping trusted proxies; the first
    /// address that is not one is the client. When every address is a trusted proxy the leftmost
    /// is. An entry that is not an address ends the walk (nothing before it can be believed) and
    /// leaves the answer to the peer.
    fn client(&self, trusted: &TrustedProxies) -> Option<IpAddr> {
        let mut last = None;
        for node in self.chain.iter().rev() {
            let ip = (*node)?;
            let ip = ip.to_canonical();
            if !trusted.contains(ip) {
                return Some(ip);
            }
            last = Some(ip);
        }
        last
    }
}

/// All values of a header, joined with commas (a header may be sent more than once).
fn joined(headers: &HeaderMap, name: &HeaderName) -> String {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(",")
}

fn first(list: &str) -> Option<&str> {
    list.split(',')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_proto(text: &str) -> Option<Proto> {
    match text.trim().to_ascii_lowercase().as_str() {
        "https" => Some(Proto::Https),
        "http" => Some(Proto::Http),
        _ => None,
    }
}

/// An address from a forwarding header: `1.2.3.4`, `1.2.3.4:5678`, `2001:db8::1`,
/// `[2001:db8::1]:4711`. Anything else (`unknown`, `_hidden`) is None.
fn parse_node(text: &str) -> Option<IpAddr> {
    let text = unquote(text.trim());
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Some(rest) = text.strip_prefix('[') {
        let end = rest.find(']')?;
        return rest[..end].parse().ok();
    }
    // `1.2.3.4:5678`
    let (host, port) = text.rsplit_once(':')?;
    port.parse::<u16>().ok()?;
    host.parse::<std::net::Ipv4Addr>().ok().map(IpAddr::V4)
}

/// A host (`name`, `name:port`, `[v6]:port`) that is safe to put into a URL.
fn valid_host(text: &str) -> Option<String> {
    let text = text.trim();
    let ok = !text.is_empty()
        && text.len() <= 255
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    ok.then(|| text.to_ascii_lowercase())
}

fn unquote(text: &str) -> &str {
    text.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text)
}

/// Splits on `sep` outside double quotes.
fn split_outside_quotes(text: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            c if c == sep && !quoted => parts.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    parts.push(current);
    parts
}

/// Adds `; Secure` to every `Set-Cookie` that lacks it, for a request that reached the browser
/// over https: a cookie set while the server believes the connection is secure must never be
/// sent over http afterwards, whatever the startup default for plain-http development was.
pub fn secure_cookies(headers: &mut HeaderMap) {
    let cookies: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    if cookies.is_empty() {
        return;
    }
    headers.remove(header::SET_COOKIE);
    for value in cookies {
        let fixed = match value.to_str() {
            Ok(text)
                if !text
                    .split(';')
                    .any(|attr| attr.trim().eq_ignore_ascii_case("secure")) =>
            {
                HeaderValue::from_str(&format!("{text}; Secure")).unwrap_or(value)
            }
            _ => value,
        };
        headers.append(header::SET_COOKIE, fixed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(toml: &str) -> Edge {
        Edge::new(&Config::from_toml(toml).unwrap(), None)
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn peer(ip: &str) -> Option<SocketAddr> {
        Some(SocketAddr::new(ip.parse().unwrap(), 40000))
    }

    const TRUSTED: &str = "[server]\ntrusted_proxies = [\"10.0.0.0/8\", \"::1\"]";

    #[test]
    fn nothing_is_believed_from_an_untrusted_peer() {
        let e = edge(TRUSTED);
        let h = headers(&[
            ("x-forwarded-for", "1.2.3.4"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "evil.example"),
            ("forwarded", "for=5.6.7.8;proto=https;host=evil.example"),
        ]);
        for p in [peer("203.0.113.9"), None] {
            let info = e.inspect(p, &h);
            assert!(!info.peer_trusted);
            assert!(!info.https, "{p:?}");
            assert_eq!(info.host, None);
            assert_eq!(info.client_ip, p.map(|s| s.ip()));
        }
    }

    #[test]
    fn a_trusted_peer_gives_the_client_the_scheme_and_the_host() {
        let e = edge(TRUSTED);
        let h = headers(&[
            ("x-forwarded-for", "198.51.100.7, 10.1.1.1"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "Aperio.Example.com"),
        ]);
        let info = e.inspect(peer("10.0.0.5"), &h);
        assert!(info.peer_trusted && info.https);
        assert_eq!(info.client_ip, Some("198.51.100.7".parse().unwrap()));
        assert_eq!(info.host.as_deref(), Some("aperio.example.com"));
        assert_eq!(info.origin().as_deref(), Some("https://aperio.example.com"));
        // No headers: the peer is the client, and the scheme is http.
        let info = e.inspect(peer("10.0.0.5"), &HeaderMap::new());
        assert_eq!(info.client_ip, Some("10.0.0.5".parse().unwrap()));
        assert!(!info.https);
        assert_eq!(info.origin(), None);
    }

    #[test]
    fn the_client_is_the_first_untrusted_address_from_the_right() {
        let e = edge(TRUSTED);
        // A client that writes its own X-Forwarded-For cannot pick its address: the proxy
        // appended the real one on the right.
        let h = headers(&[("x-forwarded-for", "9.9.9.9, 198.51.100.7")]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).client_ip,
            Some("198.51.100.7".parse().unwrap())
        );
        // Several proxies of the trusted list on the right are skipped.
        let h = headers(&[("x-forwarded-for", "198.51.100.7, 10.2.2.2, 10.3.3.3")]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).client_ip,
            Some("198.51.100.7".parse().unwrap())
        );
        // Every address trusted: the leftmost.
        let h = headers(&[("x-forwarded-for", "10.9.9.9, 10.2.2.2")]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).client_ip,
            Some("10.9.9.9".parse().unwrap())
        );
        // Several header lines count as one list.
        let h = headers(&[
            ("x-forwarded-for", "198.51.100.7"),
            ("x-forwarded-for", "10.2.2.2"),
        ]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).client_ip,
            Some("198.51.100.7".parse().unwrap())
        );
        // An entry that is not an address on the right ends the walk: the peer stays the client.
        let h = headers(&[("x-forwarded-for", "9.9.9.9, garbage")]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).client_ip,
            Some("10.0.0.5".parse().unwrap())
        );
        // IPv4-mapped peers and entries fold to IPv4.
        let h = headers(&[("x-forwarded-for", "198.51.100.7, ::ffff:10.2.2.2")]);
        assert_eq!(
            e.inspect(peer("::ffff:10.0.0.5"), &h).client_ip,
            Some("198.51.100.7".parse().unwrap())
        );
    }

    #[test]
    fn only_the_first_scheme_counts_and_only_http_or_https() {
        let e = edge(TRUSTED);
        for (value, https) in [
            ("https", true),
            ("HTTPS", true),
            (" https , http", true),
            ("http", false),
            ("http, https", false),
            ("ftp", false),
            ("httpss", false),
            ("", false),
        ] {
            let h = headers(&[("x-forwarded-proto", value)]);
            assert_eq!(e.inspect(peer("10.0.0.5"), &h).https, https, "{value:?}");
        }
    }

    #[test]
    fn the_standard_forwarded_header_wins_and_is_parsed_with_quotes() {
        let e = edge(TRUSTED);
        let h = headers(&[
            (
                "forwarded",
                "for=\"[2001:db8::7]:4711\";proto=https;host=a.example, for=10.2.2.2",
            ),
            ("x-forwarded-for", "9.9.9.9"),
            ("x-forwarded-proto", "http"),
        ]);
        let info = e.inspect(peer("10.0.0.5"), &h);
        assert_eq!(info.client_ip, Some("2001:db8::7".parse().unwrap()));
        assert!(info.https);
        assert_eq!(info.host.as_deref(), Some("a.example"));
        let h = headers(&[("forwarded", "for=unknown;proto=http")]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).client_ip,
            Some("10.0.0.5".parse().unwrap())
        );
    }

    #[test]
    fn a_host_that_could_break_a_url_is_dropped() {
        let e = edge(TRUSTED);
        for bad in [
            "a.example/evil",
            "a.example\\b",
            "a b",
            "a.example@evil",
            "",
            "<x>",
        ] {
            let h = headers(&[("x-forwarded-host", bad)]);
            assert_eq!(e.inspect(peer("10.0.0.5"), &h).host, None, "{bad:?}");
        }
        let h = headers(&[("x-forwarded-host", "[::1]:9000")]);
        assert_eq!(
            e.inspect(peer("10.0.0.5"), &h).host.as_deref(),
            Some("[::1]:9000")
        );
    }

    #[test]
    fn own_tls_makes_every_request_https_and_no_proxy_is_needed() {
        let e = edge("[server]\ntls_cert_file = \"c\"\ntls_key_file = \"k\"");
        assert!(e.tls());
        let info = e.inspect(peer("203.0.113.9"), &HeaderMap::new());
        assert!(info.https);
        assert_eq!(e.hsts_max_age, Some(31_536_000));
        assert_eq!(edge("[server]\nhsts = false").hsts_max_age, None);
        assert_eq!(
            edge("[server]\nhsts_max_age_secs = 60").hsts_max_age,
            Some(60)
        );
    }

    #[test]
    fn login_headers_are_stripped_unless_the_peer_may_assert_an_identity() {
        let config = Config::from_toml(TRUSTED).unwrap();
        let login = (
            TrustedProxies::parse(&["192.168.0.0/16".to_owned()], "t").unwrap(),
            vec![
                HeaderName::from_static("x-forwarded-user"),
                HeaderName::from_static("x-groups"),
            ],
        );
        let e = Edge::new(&config, Some(login));
        let mut h = headers(&[
            ("x-forwarded-user", "root"),
            ("x-groups", "admins"),
            ("x-other", "kept"),
        ]);
        let stranger = e.inspect(peer("203.0.113.9"), &h);
        assert!(!stranger.login_peer_trusted);
        e.strip_untrusted_login_headers(&mut h, &stranger);
        assert!(h.get("x-forwarded-user").is_none() && h.get("x-groups").is_none());
        assert!(h.get("x-other").is_some());
        // The forwarded-headers list and the login list are separate: 10.x is a forwarding proxy
        // but may not assert identities.
        let mut h = headers(&[("x-forwarded-user", "root")]);
        let fwd_proxy = e.inspect(peer("10.0.0.5"), &h);
        assert!(fwd_proxy.peer_trusted && !fwd_proxy.login_peer_trusted);
        e.strip_untrusted_login_headers(&mut h, &fwd_proxy);
        assert!(h.get("x-forwarded-user").is_none());
        let mut h = headers(&[("x-forwarded-user", "alice")]);
        let login_proxy = e.inspect(peer("192.168.1.1"), &h);
        assert!(login_proxy.login_peer_trusted);
        e.strip_untrusted_login_headers(&mut h, &login_proxy);
        assert_eq!(h.get("x-forwarded-user").unwrap(), "alice");
    }

    #[test]
    fn secure_is_added_to_cookies_that_lack_it() {
        let mut h = headers(&[
            ("set-cookie", "a=1; Path=/; HttpOnly"),
            ("set-cookie", "b=2; Path=/; Secure; HttpOnly"),
            ("set-cookie", "c=3; Path=/; secure"),
            ("set-cookie", "d=insecure-value; Path=/"),
        ]);
        secure_cookies(&mut h);
        let all: Vec<_> = h
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            all,
            [
                "a=1; Path=/; HttpOnly; Secure",
                "b=2; Path=/; Secure; HttpOnly",
                "c=3; Path=/; secure",
                "d=insecure-value; Path=/; Secure"
            ]
        );
    }
}
