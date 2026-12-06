//! Where a request comes from, and how often one caller may try something that anybody can
//! try without signing in (signing in, asking to pair a desktop app).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::HeaderMap;

use crate::app::App;
use crate::error::ApiError;

/// The caller's address, and whether limits may count it as one caller's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClientIp {
    pub ip: Option<IpAddr>,
    /// The address is the caller's own: told by the proxy the server stands behind
    /// (`TEAM_HUB_CLIENT_IP_HEADER`), or a public one the connection came from. A loopback or
    /// private address is most likely that proxy, shared by every caller.
    pub trusted: bool,
}

impl ClientIp {
    /// The address to count per caller; none when it may stand for everybody. An IPv6 address
    /// counts by its /64 network: one connection usually holds all of it.
    pub fn own(&self) -> Option<IpAddr> {
        self.ip.filter(|_| self.trusted).map(network)
    }

    /// `header` is the one the proxy in front writes the caller's address to, when there is such
    /// a proxy; `peer` is the other end of the connection.
    pub fn from_request(header: Option<&str>, headers: &HeaderMap, peer: Option<SocketAddr>) -> Self {
        match header {
            Some(name) => {
                let ip = headers.get_all(name).iter().next_back().and_then(|value| value.to_str().ok()).and_then(last_address);

                ClientIp { ip, trusted: ip.is_some() }
            }
            None => {
                let ip = peer.map(|peer| canonical(peer.ip()));

                ClientIp { ip, trusted: ip.is_some_and(is_public) }
            }
        }
    }
}

/// What one caller is counted under: an IPv4 address, or the /64 network of an IPv6 one.
pub fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !0u128 << 64).into()),
        v4 => v4,
    }
}

/// The last address of a list such as `X-Forwarded-For`: the one the nearest proxy added. The
/// ones before it are whatever the caller chose to send.
fn last_address(value: &str) -> Option<IpAddr> {
    let last = value.rsplit(',').map(str::trim).find(|part| !part.is_empty())?;

    last.parse::<IpAddr>().or_else(|_| last.parse::<SocketAddr>().map(|address| address.ip())).ok().map(canonical)
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || (v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];

            !(v6.is_loopback() || v6.is_unspecified() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80)
        }
    }
}

impl FromRequestParts<App> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|ConnectInfo(peer)| *peer);

        Ok(ClientIp::from_request(app.config.client_ip_header.as_deref(), &parts.headers, peer))
    }
}

/// Counts tries per key within a fixed window. It forgets keys whose window has passed, and
/// holds at most `capacity` of them, so a stream of new keys cannot fill the memory.
pub struct Limiter {
    limit: u32,
    window: Duration,
    capacity: usize,
    tries: Mutex<HashMap<String, (u32, Instant)>>,
}

impl Limiter {
    pub fn new(limit: u32, window: Duration, capacity: usize) -> Self {
        Self { limit, window, capacity, tries: Mutex::new(HashMap::new()) }
    }

    /// Counts a try; false once there have been more than the limit within the window.
    pub fn hit(&self, key: &str) -> bool {
        let mut tries = self.tries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if !tries.contains_key(key) && tries.len() >= self.capacity {
            tries.retain(|_, (_, since)| since.elapsed() <= self.window);

            // The key with the fewest tries goes, the oldest of those: a flood of new keys then
            // pushes out its own, never the count that holds an account shut.
            if tries.len() >= self.capacity {
                if let Some(least) = tries.iter().min_by_key(|(_, (count, since))| (*count, *since)).map(|(key, _)| key.clone()) {
                    tries.remove(&least);
                }
            }
        }

        let entry = tries.entry(key.to_string()).or_insert((0, Instant::now()));

        if entry.1.elapsed() > self.window {
            *entry = (0, Instant::now());
        }

        entry.0 = entry.0.saturating_add(1);

        entry.0 <= self.limit
    }

    /// Takes back one try: one that went well and should not count against the caller.
    pub fn forgive(&self, key: &str) {
        let mut tries = self.tries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(entry) = tries.get_mut(key) {
            entry.0 = entry.0.saturating_sub(1);
        }
    }

    pub fn clear(&self, key: &str) {
        self.tries.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(key);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.tries.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn a_key_gets_its_limit_and_no_more() {
        let limiter = Limiter::new(3, Duration::from_secs(60), 100);

        assert!((0..3).all(|_| limiter.hit("a")));
        assert!(!limiter.hit("a"));
        assert!(limiter.hit("b"));

        limiter.forgive("a");
        limiter.forgive("a");
        assert!(limiter.hit("a"));

        limiter.clear("a");
        assert!(limiter.hit("a"));
    }

    #[test]
    fn a_window_that_has_passed_starts_again() {
        let limiter = Limiter::new(1, Duration::from_millis(20), 100);

        assert!(limiter.hit("a"));
        assert!(!limiter.hit("a"));
        std::thread::sleep(Duration::from_millis(30));
        assert!(limiter.hit("a"));
    }

    #[test]
    fn new_keys_cannot_grow_it_past_its_capacity() {
        let limiter = Limiter::new(1, Duration::from_secs(60), 50);

        for key in 0..1000 {
            limiter.hit(&key.to_string());
        }

        assert_eq!(limiter.len(), 50);
        // The newest keys are the ones kept.
        assert!(!limiter.hit("999"));
    }

    #[test]
    fn a_flood_of_new_keys_does_not_open_a_key_that_is_shut() {
        let limiter = Limiter::new(3, Duration::from_secs(60), 50);

        assert!((0..3).all(|_| limiter.hit("anna")));
        assert!(!limiter.hit("anna"));

        for key in 0..1000 {
            limiter.hit(&key.to_string());
        }

        assert_eq!(limiter.len(), 50);
        assert!(!limiter.hit("anna"));
    }

    #[test]
    fn the_address_comes_from_the_proxy_only_when_one_is_named() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("6.6.6.6, 203.0.113.9"));
        let proxy: SocketAddr = "10.0.0.2:4000".parse().unwrap();
        let caller: SocketAddr = "198.51.100.7:4000".parse().unwrap();

        let behind = ClientIp::from_request(Some("x-forwarded-for"), &headers, Some(proxy));
        assert_eq!(behind.own(), Some("203.0.113.9".parse().unwrap()));

        // Without a named header the caller cannot choose its address by sending one.
        let direct = ClientIp::from_request(None, &headers, Some(caller));
        assert_eq!(direct.own(), Some("198.51.100.7".parse().unwrap()));

        // A private peer is most likely a proxy everybody comes through.
        let shared = ClientIp::from_request(None, &headers, Some(proxy));
        assert_eq!(shared.ip, Some("10.0.0.2".parse().unwrap()));
        assert_eq!(shared.own(), None);

        let missing = ClientIp::from_request(Some("x-real-ip"), &headers, Some(proxy));
        assert_eq!(missing, ClientIp::default());

        let six: SocketAddr = "[2001:db8:1:2:aaaa::1]:4000".parse().unwrap();
        let neighbour: SocketAddr = "[2001:db8:1:2:bbbb::9]:4000".parse().unwrap();
        assert_eq!(ClientIp::from_request(None, &headers, Some(six)).own(), Some("2001:db8:1:2::".parse().unwrap()));
        assert_eq!(ClientIp::from_request(None, &headers, Some(six)).own(), ClientIp::from_request(None, &headers, Some(neighbour)).own());

        let mapped: SocketAddr = "[::ffff:198.51.100.7]:4000".parse().unwrap();
        assert_eq!(ClientIp::from_request(None, &headers, Some(mapped)).own(), Some("198.51.100.7".parse().unwrap()));
        assert_eq!(ClientIp::from_request(None, &headers, None), ClientIp::default());
    }
}
