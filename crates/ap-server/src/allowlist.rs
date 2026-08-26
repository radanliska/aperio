//! Host allowlist for manually typed cluster URLs (`safeguards.custom_url_allowlist`).
//!
//! No DNS resolution happens here. A *hostname* in a URL is matched only against hostname
//! patterns (an exact name, or `*.example.com`, which matches every name below `example.com`
//! but not `example.com` itself). An *IP literal* in a URL is matched only against CIDR
//! ranges (`10.0.0.0/8`) and exact IP entries. A hostname therefore never satisfies a CIDR
//! entry: operators who allow a network must also make users type IP addresses, or allow the
//! names explicitly. An empty list means no restriction.

use std::net::IpAddr;

use ipnet::IpNet;
use url::Host;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Rule {
    Cidr(IpNet),
    Ip(IpAddr),
    /// `.example.com`, from `*.example.com`.
    Suffix(String),
    Host(String),
}

/// A parsed allowlist.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    rules: Vec<Rule>,
}

impl Allowlist {
    /// Parses the configured patterns; an invalid pattern is an error (reported at startup).
    pub fn parse(patterns: &[String]) -> Result<Self, String> {
        let rules = patterns
            .iter()
            .map(|p| parse_rule(p))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { rules })
    }

    /// True when no pattern is configured (everything is allowed).
    pub fn is_unrestricted(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether a URL host passes the list.
    pub fn allows(&self, host: &Host<&str>) -> bool {
        if self.rules.is_empty() {
            return true;
        }
        match host {
            Host::Domain(name) => {
                let name = name.trim_end_matches('.').to_ascii_lowercase();
                self.rules.iter().any(|r| match r {
                    Rule::Host(h) => *h == name,
                    Rule::Suffix(s) => name.len() > s.len() && name.ends_with(s.as_str()),
                    Rule::Cidr(_) | Rule::Ip(_) => false,
                })
            }
            Host::Ipv4(ip) => self.allows_ip(IpAddr::V4(*ip)),
            Host::Ipv6(ip) => {
                // An IPv4-mapped address is the IPv4 address for routing purposes.
                let ip = ip.to_ipv4_mapped().map_or(IpAddr::V6(*ip), IpAddr::V4);
                self.allows_ip(ip)
            }
        }
    }

    fn allows_ip(&self, ip: IpAddr) -> bool {
        self.rules.iter().any(|r| match r {
            Rule::Cidr(net) => net.contains(&ip),
            Rule::Ip(allowed) => *allowed == ip,
            Rule::Host(_) | Rule::Suffix(_) => false,
        })
    }
}

fn parse_rule(pattern: &str) -> Result<Rule, String> {
    let p = pattern.trim().to_ascii_lowercase();
    let bad = |why: &str| format!("invalid custom_url_allowlist entry {pattern:?}: {why}");
    if p.is_empty() {
        return Err(bad("empty"));
    }
    if p.contains('/') {
        return p
            .parse::<IpNet>()
            .map(Rule::Cidr)
            .map_err(|_| bad("not a valid CIDR range"));
    }
    let bare = p.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(Rule::Ip(ip));
    }
    if let Some(rest) = p.strip_prefix("*.") {
        if rest.is_empty() || rest.contains('*') {
            return Err(bad("expected *.example.com"));
        }
        check_name(rest).map_err(bad)?;
        return Ok(Rule::Suffix(format!(".{rest}")));
    }
    if p.contains('*') {
        return Err(bad(
            "wildcards are only supported as a leading \"*.\" (an empty list means no restriction)",
        ));
    }
    check_name(&p).map_err(bad)?;
    Ok(Rule::Host(p.trim_end_matches('.').to_owned()))
}

fn check_name(name: &str) -> Result<(), &'static str> {
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        Ok(())
    } else {
        Err("not a valid host name")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(patterns: &[&str]) -> Allowlist {
        let owned: Vec<String> = patterns.iter().map(|s| (*s).to_owned()).collect();
        Allowlist::parse(&owned).unwrap()
    }

    fn allows(list: &Allowlist, url: &str) -> bool {
        let parsed = url::Url::parse(url).unwrap();
        list.allows(&parsed.host().unwrap())
    }

    #[test]
    fn empty_list_allows_everything() {
        let l = list(&[]);
        assert!(l.is_unrestricted());
        assert!(allows(&l, "https://anything.example:9200"));
        assert!(allows(&l, "https://10.1.2.3:9200"));
    }

    #[test]
    fn suffix_glob() {
        let l = list(&["*.corp.example"]);
        assert!(allows(&l, "https://es1.corp.example:9200"));
        assert!(allows(&l, "https://a.b.CORP.example"));
        assert!(allows(&l, "https://es1.corp.example./"));
        assert!(!allows(&l, "https://corp.example"));
        assert!(!allows(&l, "https://evil-corp.example"));
        assert!(!allows(&l, "https://es1.corp.example.evil.com"));
    }

    #[test]
    fn exact_host() {
        let l = list(&["es.example.com"]);
        assert!(allows(&l, "https://ES.example.com"));
        assert!(!allows(&l, "https://x.es.example.com"));
    }

    #[test]
    fn cidr_applies_to_ip_literals_only() {
        let l = list(&["10.0.0.0/8", "fd00::/8"]);
        assert!(allows(&l, "https://10.20.30.40:9200"));
        assert!(!allows(&l, "https://11.0.0.1"));
        assert!(allows(&l, "https://[fd12::1]:9200"));
        assert!(!allows(&l, "https://[2001:db8::1]"));
        // A name is never matched against a CIDR, even if it would resolve into it.
        assert!(!allows(&l, "https://es.internal"));
        // Odd IPv4 spellings are normalized by the URL parser before matching.
        assert!(allows(&l, "https://0xa.1.2.3"));
        assert!(!allows(&l, "https://0x7f.1"));
        // IPv4-mapped IPv6 counts as the IPv4 address.
        assert!(allows(&l, "https://[::ffff:10.1.1.1]"));
        assert!(!allows(&l, "https://[::ffff:8.8.8.8]"));
    }

    #[test]
    fn exact_ip_and_mixed_lists() {
        let l = list(&["192.168.1.5", "*.corp.example"]);
        assert!(allows(&l, "http://192.168.1.5:9200"));
        assert!(!allows(&l, "http://192.168.1.6:9200"));
        assert!(allows(&l, "http://es.corp.example"));
    }

    #[test]
    fn invalid_patterns_are_rejected() {
        for bad in [
            "",
            "*",
            "es.*.com",
            "*.",
            "10.0.0.0/33",
            "ex ample.com",
            "a/b",
        ] {
            assert!(Allowlist::parse(&[bad.to_owned()]).is_err(), "{bad:?}");
        }
    }
}
