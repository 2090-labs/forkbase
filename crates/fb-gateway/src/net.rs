//! Outbound HTTP that can't be turned against this server's network: the host is resolved first, every address it
//! resolves to is checked (no loopback, private, link-local, unique-local, multicast or unspecified address, unless
//! the connection allows private addresses), and the request goes to the checked address, so a second lookup can't
//! point it elsewhere. Redirects are never followed.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use url::Url;

/// Whether `ip` is only reachable inside a network (or this machine).
pub fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
                || v.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10, carrier-grade NAT
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
                || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15, benchmarking
                || o[0] >= 240
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return private(IpAddr::V4(v4));
            }
            let s = v.segments();
            v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] == 0x64 && s[1] == 0xff9b) // NAT64 maps IPv4 in
                || (s[0] == 0x2001 && s[1] == 0xdb8) // documentation
        }
    }
}

/// A base URL a connection may hold: http or https, a host, no user, query or fragment.
pub fn base_url(s: &str) -> Result<Url, String> {
    let u = Url::parse(s.trim()).map_err(|e| format!("{s:?} isn't a URL: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(format!("{s:?}: http or https"));
    }
    if u.host_str().is_none_or(str::is_empty) {
        return Err(format!("{s:?} has no host"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(format!("{s:?}: put credentials in the connection's secret, not the URL"));
    }
    if u.query().is_some() || u.fragment().is_some() {
        return Err(format!("{s:?}: no query or fragment"));
    }
    Ok(u)
}

/// A client that sends requests for `url` to an address checked as above; the error says why it won't.
pub async fn client_for(url: &Url, allow_private: bool, timeout: Duration) -> Result<reqwest::Client, String> {
    let host = url.host_str().ok_or("the URL has no host")?.trim_start_matches('[').trim_end_matches(']').to_string();
    let port = url.port_or_known_default().ok_or("the URL has no port")?;
    let first = checked_address(&host, port, allow_private).await?;
    let mut b = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("forkbase/", env!("CARGO_PKG_VERSION")));
    if !allow_private {
        b = b.no_proxy();
    }
    if host.parse::<IpAddr>().is_err() {
        b = b.resolve(&host, first);
    }
    b.build().map_err(|e| e.to_string())
}

/// Resolve once, check every result and connect only to the returned address.
pub(crate) async fn checked_address(host: &str, port: u16, allow_private: bool) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| format!("looking up {host} took too long"))?
            .map_err(|e| format!("looking up {host}: {e}"))?
            .collect(),
    };
    let first = *addrs.first().ok_or_else(|| format!("{host} has no address"))?;
    if !allow_private && let Some(bad) = addrs.iter().find(|a| private(a.ip())) {
        return Err(format!(
            "{host} is a private address ({}): allow_private on the connection, or gateway.allow_private_urls, lets it through",
            bad.ip()
        ));
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_known() {
        for a in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "0.0.0.0", "100.64.0.1", "::1", "fe80::1", "fd00::1", "::ffff:127.0.0.1"] {
            assert!(private(a.parse().unwrap()), "{a}");
        }
        for a in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(!private(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn base_urls_are_plain() {
        assert!(base_url("https://api.example.com/v1").is_ok());
        assert!(base_url("ftp://x.com").is_err());
        assert!(base_url("https://user:pw@x.com").is_err());
        assert!(base_url("https://x.com/?a=1").is_err());
        assert!(base_url("nope").is_err());
    }

    #[tokio::test]
    async fn private_hosts_are_refused() {
        let u = Url::parse("http://127.0.0.1:9/x").unwrap();
        assert!(client_for(&u, false, Duration::from_secs(1)).await.unwrap_err().contains("private address"));
        assert!(client_for(&u, true, Duration::from_secs(1)).await.is_ok());
        let u = Url::parse("http://169.254.169.254/latest/meta-data").unwrap();
        assert!(client_for(&u, false, Duration::from_secs(1)).await.is_err());
        let u = Url::parse("http://localhost:9/").unwrap();
        assert!(client_for(&u, false, Duration::from_secs(1)).await.is_err());
    }
}
