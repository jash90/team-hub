//! What the server connects to, and whose certificates it takes there. Every HTTP client of the
//! server is built here (`boundaries.rs` in hub-server's tests looks for others), so what holds for
//! one holds for all of them.
//!
//! Requests to addresses that an organization or the instance's administrator sets: Jira,
//! Confluence, the AI provider, GitHub, the SMTP server. Such a request carries a token or a
//! password, so it must never reach the server's own network: this machine, a private or shared
//! range, a link-local address (where clouds answer with their metadata and credentials), an
//! unspecified or a multicast one, nor the IPv4-mapped forms of these.
//!
//! The address is checked twice. When it is saved ([`Outbound::check_url`]), so an owner hears
//! at once that it cannot be used. And before every connection, by the resolver of the agent
//! [`Outbound::agent`] builds: it looks the name up and refuses when any address it leads to is
//! internal, so a name that leads elsewhere at request time than when it was saved (DNS
//! rebinding) and a redirect to an internal address are refused too. The agent connects
//! directly, never through a proxy from the environment: with a proxy the proxy would look the
//! name up, and nothing here would see where it leads. Mail through an SMTP server uses no such
//! agent: it connects to the very addresses judged here (`services::mail::smtp`).
//!
//! Only the operator of the instance can let such requests through, for named hosts or ranges,
//! with `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` (read into [`crate::Config`]); nothing an organization
//! enters changes it. Tests allow this machine ([`Outbound::for_tests`]), where their stand-ins
//! listen.
//!
//! Resend's address and that of Atlassian's sign-in are the operator's own, from the environment.
//! Requests there are not judged ([`Outbound::unguarded_agent`]).
//!
//! A server has to show a certificate that an authority everybody knows vouches for, or one of the
//! company's own, which the operator names in `TEAM_HUB_CA` ([`Outbound::trusting`]). Nothing
//! switches this check off.

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use lettre::transport::smtp::client::{Certificate, TlsParameters};
use ureq::config::ConfigBuilder;
use ureq::http::Uri;
use ureq::tls::{parse_pem, PemItem, RootCerts, TlsConfig};
use ureq::typestate::AgentScope;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::error::{ApiError, ApiResult};

/// The variable the operator lists allowed hosts and ranges in, separated by commas.
pub const ALLOWED_PRIVATE_HOSTS_VAR: &str = "TEAM_HUB_ALLOWED_PRIVATE_HOSTS";

/// The variable that names the file with the company's own certificate authorities.
pub const CA_VAR: &str = "TEAM_HUB_CA";

/// What an owner is told when an address leads to the server's own network, on saving it and
/// when a request is refused.
pub const INTERNAL_ADDRESS: &str = "This address leads to the server's internal network (this machine, a private or a link-local address), so the server does not send requests there; only the operator who runs this instance can allow it, in the server's settings";

/// How long a save waits for the name to be looked up.
const SAVE_LOOKUP: Duration = Duration::from_secs(5);

/// The most addresses a lookup hands the connector (ureq keeps at most 16).
const MAX_ADDRESSES: usize = 16;

type LookupFn = dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync;

/// An IPv4-mapped IPv6 address as the IPv4 address it stands for.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn internal_v4(v4: Ipv4Addr) -> bool {
    let [first, second, ..] = v4.octets();

    // 0.0.0.0/8 is "this network" (0.0.0.0 among it); 100.64.0.0/10 is shared by carriers'
    // NAT; 240.0.0.0/4 is reserved, with the broadcast address at its end.
    first == 0
        || v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || (first == 100 && second & 0xc0 == 64)
        || v4.is_multicast()
        || first >= 240
}

fn internal_v6(v6: Ipv6Addr) -> bool {
    let segments = v6.segments();
    let first = segments[0];
    // ::/96 holds the unspecified and loopback addresses and the old IPv4-compatible ones.
    let compatible = segments[..6].iter().all(|segment| *segment == 0);
    // 64:ff9b::/96 reaches the IPv4 address in its last 32 bits through NAT64.
    let nat64 = segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && internal_v4(Ipv4Addr::from(u128::from(v6) as u32));

    compatible
        || nat64
        || v6.is_multicast()
        // fc00::/7 unique local, fe80::/10 link-local, fec0::/10 the old site-local.
        || first & 0xfe00 == 0xfc00
        || first & 0xffc0 == 0xfe80
        || first & 0xffc0 == 0xfec0
}

/// Whether `ip` is on the server's own network as far as outgoing requests go: loopback,
/// private (RFC 1918, 100.64.0.0/10, unique local fc00::/7), link-local (169.254.0.0/16,
/// fe80::/10), unspecified, multicast or reserved, also in IPv4-mapped form.
pub fn is_internal(ip: IpAddr) -> bool {
    match canonical(ip) {
        IpAddr::V4(v4) => internal_v4(v4),
        IpAddr::V6(v6) => internal_v6(v6),
    }
}

/// An address range the operator allows: `10.20.0.0/16`, or a single address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    network: IpAddr,
    prefix: u8,
}

impl Range {
    fn parse(text: &str) -> Option<Range> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse::<u8>().ok()?)),
            None => (text, None),
        };
        let network = canonical(address.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().ok()?);
        let longest = if network.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(longest);

        (prefix <= longest).then_some(Range { network, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.network, canonical(ip)) {
            (IpAddr::V4(network), IpAddr::V4(ip)) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(self.prefix)).unwrap_or(0);

                u32::from(network) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(network), IpAddr::V6(ip)) => {
                let mask = u128::MAX.checked_shl(128 - u32::from(self.prefix)).unwrap_or(0);

                u128::from(network) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// A name as it is compared with the operator's list: lower case, without the final dot.
fn host_key(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// An outgoing request refused because its host leads to the server's own network. It travels
/// inside `ureq::Error::Other`; [`refusal`] finds it there.
#[derive(Debug)]
pub struct Refused {
    pub host: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} leads to the server's internal network", self.host)
    }
}

impl std::error::Error for Refused {}

/// Why a host gave no addresses to connect to.
#[derive(Debug)]
pub(crate) enum Unresolved {
    Refused(Refused),
    Failed(io::Error),
}

/// Where outgoing requests to configured addresses may go: nowhere internal, except the hosts
/// and ranges the operator allows. Also how names are looked up, which tests replace, and which
/// certificate authorities count.
#[derive(Clone)]
pub struct Outbound {
    hosts: Arc<[String]>,
    ranges: Arc<[Range]>,
    lookup: Arc<LookupFn>,
    /// Whose certificates HTTP clients take.
    tls: TlsConfig,
    /// The company's own authorities among those, as the mail library takes them.
    ca: Option<Certificate>,
}

impl fmt::Debug for Outbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Outbound").field("hosts", &self.hosts).field("ranges", &self.ranges).finish_non_exhaustive()
    }
}

impl Default for Outbound {
    fn default() -> Self {
        Self::strict()
    }
}

fn system_lookup(name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    Ok((name, port).to_socket_addrs()?.collect())
}

impl Outbound {
    /// Nothing internal is allowed.
    pub fn strict() -> Self {
        Self { hosts: Arc::from(Vec::new()), ranges: Arc::from(Vec::new()), lookup: Arc::new(system_lookup), tls: TlsConfig::default(), ca: None }
    }

    /// The operator's list (`TEAM_HUB_ALLOWED_PRIVATE_HOSTS`): host names (`jira.corp.local`),
    /// addresses (`10.0.0.5`, `::1`) and ranges (`10.20.0.0/16`, `fd00::/8`), separated by
    /// commas or spaces. A named host may lead to any address; an address or range is allowed
    /// whatever name leads to it. An entry that is none of these is an error, so a typo does not
    /// pass unnoticed.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut hosts = Vec::new();
        let mut ranges = Vec::new();

        for entry in text.split(|character: char| character == ',' || character.is_whitespace()).filter(|entry| !entry.is_empty()) {
            if let Some(range) = Range::parse(entry) {
                ranges.push(range);
                continue;
            }

            let name = host_key(entry);
            let valid = !name.is_empty()
                && !entry.contains('/')
                && name.split('.').all(|label| !label.is_empty() && label.chars().all(|character| character.is_ascii_alphanumeric() || character == '-'));

            if !valid {
                return Err(format!("{ALLOWED_PRIVATE_HOSTS_VAR}: {entry:?} is neither a host name, an address nor a range such as 10.20.0.0/16"));
            }

            hosts.push(name);
        }

        Ok(Self { hosts: Arc::from(hosts), ranges: Arc::from(ranges), ..Self::strict() })
    }

    /// This machine is allowed, where tests run their stand-ins for Jira, GitHub and the rest.
    /// Only `localhost` is looked up; any other name is unknown, so tests never ask the network.
    pub fn for_tests() -> Self {
        Self::parse("127.0.0.0/8 ::1").expect("the loopback ranges parse").with_lookup(|name, port| match name {
            "localhost" => Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)]),
            _ => Err(io::Error::new(io::ErrorKind::NotFound, "tests look up no names but localhost")),
        })
    }

    /// The same rules, with names looked up by `lookup` instead of the system's resolver.
    pub fn with_lookup(mut self, lookup: impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync + 'static) -> Self {
        self.lookup = Arc::new(lookup);
        self
    }

    /// The same rules, and the certificate authorities in the PEM `file` that `TEAM_HUB_CA` names
    /// count beside those everybody knows. Read once, at the start: every client shares them.
    pub fn trusting(mut self, file: &Path) -> ApiResult<Self> {
        let (ca, pem) = authorities(CA_VAR, file)?;
        // `authorities` has refused a file with anything in it that cannot be read.
        let own = parse_pem(&pem).filter_map(|item| match item {
            Ok(PemItem::Certificate(certificate)) => Some(certificate),
            _ => None,
        });
        self.tls = TlsConfig::builder().root_certs(RootCerts::from(public_authorities().chain(own))).build();
        self.ca = Some(ca);

        Ok(self)
    }

    /// The authorities [`Outbound::trusting`] added, for mail through an SMTP server.
    pub(crate) fn ca(&self) -> Option<&Certificate> {
        self.ca.as_ref()
    }

    /// Whether the operator lets requests to `host` (as compared by [`host_key`]) reach `ip`.
    fn allows(&self, host: &str, ip: IpAddr) -> bool {
        self.hosts.iter().any(|allowed| allowed == host) || self.ranges.iter().any(|range| range.contains(ip))
    }

    fn look_up(&self, name: &str, port: u16, wait: Option<Duration>) -> io::Result<Vec<SocketAddr>> {
        let Some(wait) = wait else { return (self.lookup)(name, port) };
        let (sender, receiver) = mpsc::sync_channel(1);
        let lookup = self.lookup.clone();
        let owned = name.to_string();

        // The system's resolver takes no timeout; a lookup that hangs is left to finish alone.
        std::thread::spawn(move || {
            let _ = sender.send(lookup(&owned, port));
        });

        receiver.recv_timeout(wait).unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "the name lookup took too long")))
    }

    /// The addresses `host` leads to, refused when any of them is internal and not allowed. Whoever
    /// connects without [`Outbound::agent`] connects to these, and never looks the name up again.
    pub(crate) fn addresses(&self, host: &str, port: u16, wait: Option<Duration>) -> Result<Vec<SocketAddr>, Unresolved> {
        let name = host.trim_start_matches('[').trim_end_matches(']');
        let found = match name.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => self.look_up(name, port, wait).map_err(Unresolved::Failed)?,
        };
        let key = host_key(name);

        if found.iter().any(|address| is_internal(address.ip()) && !self.allows(&key, address.ip())) {
            return Err(Unresolved::Refused(Refused { host: name.to_string() }));
        }

        Ok(found)
    }

    /// Refuses an address being saved whose host leads to the server's own network. Only the
    /// host is judged: each module checks the form of its address first. A name that cannot be
    /// looked up now is let through; the check before each request still stands. It may wait
    /// for a lookup, so call it outside a transaction.
    pub fn check_url(&self, url: &str) -> ApiResult<()> {
        let Ok(parsed) = url::Url::parse(url.trim()) else { return Ok(()) };
        let Some(host) = parsed.host() else { return Ok(()) };
        let name = match host {
            url::Host::Domain(name) => name.to_string(),
            url::Host::Ipv4(ip) => ip.to_string(),
            url::Host::Ipv6(ip) => ip.to_string(),
        };

        self.check_host(&name, parsed.port_or_known_default().unwrap_or(443))
    }

    /// [`Outbound::check_url`] for a host that comes without a URL.
    pub fn check_host(&self, host: &str, port: u16) -> ApiResult<()> {
        match self.addresses(host, port, Some(SAVE_LOOKUP)) {
            Err(Unresolved::Refused(_)) => Err(ApiError::bad_request(INTERNAL_ADDRESS)),
            Ok(_) | Err(Unresolved::Failed(_)) => Ok(()),
        }
    }

    /// An agent with `config` whose every connection, redirects included, is checked against
    /// these rules when the name is looked up. It ignores proxies from the environment.
    pub fn agent(&self, config: ConfigBuilder<AgentScope>) -> ureq::Agent {
        ureq::Agent::with_parts(config.proxy(None).tls_config(self.tls.clone()).build(), DefaultConnector::default(), Guard(self.clone()))
    }

    /// An agent with `config` for an address only the operator sets, in the environment: it goes
    /// wherever that leads, by the proxy the environment names if it names one.
    pub fn unguarded_agent(&self, config: ConfigBuilder<AgentScope>) -> ureq::Agent {
        ureq::Agent::new_with_config(config.tls_config(self.tls.clone()).build())
    }
}

/// The certificate authorities in the PEM `file` that `variable` names, as the mail library takes
/// them, and the file itself. An error for a file that cannot be read or has no certificate that can
/// vouch for a server.
pub(crate) fn authorities(variable: &str, file: &Path) -> ApiResult<(Certificate, Vec<u8>)> {
    let refused = |why: &dyn fmt::Display| ApiError::internal(format!("{variable}: {}: {why}", file.display()));
    let pem = std::fs::read(file).map_err(|error| refused(&error))?;
    let ca = Certificate::from_pem(&pem).map_err(|error| refused(&error))?;
    TlsParameters::builder("localhost".to_string()).add_root_certificate(ca.clone()).build().map_err(|error| refused(&error))?;

    Ok((ca, pem))
}

/// The authorities everybody knows, which ureq trusts by itself (`webpki_roots`) only as long as it is
/// given no others. It takes whole certificates, and those do not say what Mozilla lets an authority
/// vouch for: one that is limited to certain names (TUBITAK, to `.tr`) would vouch for every name
/// here, so it is left out.
fn public_authorities() -> impl Iterator<Item = ureq::tls::Certificate<'static>> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter(|certificate| webpki::anchor_from_trusted_cert(certificate).is_ok_and(|anchor| webpki_roots::TLS_SERVER_ROOTS.contains(&anchor)))
        .map(|certificate| ureq::tls::Certificate::from_der(certificate))
}

/// The resolver of [`Outbound::agent`].
#[derive(Debug)]
struct Guard(Outbound);

impl Resolver for Guard {
    fn resolve(&self, uri: &Uri, _config: &ureq::config::Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().filter(|host| !host.is_empty()).ok_or_else(|| ureq::Error::BadUri(format!("{uri} names no host")))?;
        let port = uri
            .port_u16()
            .or_else(|| match uri.scheme_str() {
                Some("https") => Some(443),
                Some("http") => Some(80),
                _ => None,
            })
            .ok_or_else(|| ureq::Error::BadUri(format!("{uri} names no port")))?;
        let wait = (!timeout.after.is_not_happening()).then(|| *timeout.after);
        let found = self.0.addresses(host, port, wait).map_err(|unresolved| match unresolved {
            Unresolved::Refused(refused) => ureq::Error::Other(Box::new(refused)),
            Unresolved::Failed(error) if error.kind() == io::ErrorKind::TimedOut => ureq::Error::Timeout(timeout.reason),
            Unresolved::Failed(_) => ureq::Error::HostNotFound,
        })?;
        let mut addresses = self.empty();

        for address in found.into_iter().take(MAX_ADDRESSES) {
            addresses.push(address);
        }

        if addresses.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }

        Ok(addresses)
    }
}

/// The error to answer with when `error` is a request [`Outbound::agent`] refused. The owner's
/// message names no host, so the refused one goes to the log, where the operator finds what to
/// allow: after a redirect or a change of the name it is not the one the owner entered.
pub fn refusal(error: &ureq::Error) -> Option<ApiError> {
    let ureq::Error::Other(inner) = error else { return None };
    let refused = inner.downcast_ref::<Refused>()?;
    tracing::warn!(host = %refused.host, "refused an outgoing request to the server's internal network");

    Some(ApiError::bad_request(INTERNAL_ADDRESS))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn at(text: &str, port: u16) -> SocketAddr {
        SocketAddr::new(ip(text), port)
    }

    /// Names that lead where a test says, so nothing depends on the network.
    fn names(table: &'static [(&'static str, &'static str)]) -> impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync + 'static {
        move |name, port| {
            table
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, address)| vec![at(address, port)])
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such name"))
        }
    }

    fn agent(outbound: &Outbound) -> ureq::Agent {
        outbound.agent(ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).http_status_as_error(false))
    }

    /// A listener that nobody should reach: answers whether anything connected.
    fn untouched() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();

        (listener, port)
    }

    fn reached(listener: &TcpListener) -> bool {
        listener.accept().is_ok()
    }

    /// A server on this machine that answers one request with a redirect to `location`.
    fn redirecting(location: String) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let answer = format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(answer.as_bytes());
            }
        });

        port
    }

    #[test]
    fn internal_addresses_are_loopback_private_link_local_unspecified_and_multicast_also_mapped() {
        for internal in [
            "127.0.0.1",
            "127.8.9.10",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.169.254",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "239.255.255.250",
            "255.255.255.255",
            "240.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "febf::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a9fe:a9fe",
        ] {
            assert!(is_internal(ip(internal)), "{internal} is internal");
        }

        for public in ["8.8.8.8", "1.1.1.1", "93.184.215.14", "100.128.0.1", "172.32.0.1", "169.255.0.1", "2606:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808"] {
            assert!(!is_internal(ip(public)), "{public} is public");
        }
    }

    #[test]
    fn the_operators_list_takes_names_addresses_and_ranges_and_refuses_anything_else() {
        let outbound = Outbound::parse(" jira.corp.local, Wiki.Corp.Local. 10.20.0.0/16,192.168.5.7 fd00::/8 [::1]").unwrap();

        assert_eq!(&*outbound.hosts, ["jira.corp.local".to_string(), "wiki.corp.local".to_string()]);
        assert!(outbound.allows("jira.corp.local", ip("10.1.1.1")));
        assert!(outbound.allows("anything", ip("10.20.255.1")));
        assert!(!outbound.allows("anything", ip("10.21.0.1")));
        assert!(outbound.allows("anything", ip("192.168.5.7")));
        assert!(!outbound.allows("anything", ip("192.168.5.8")));
        assert!(outbound.allows("anything", ip("fd99::1")));
        assert!(outbound.allows("anything", ip("::1")));
        assert!(outbound.allows("anything", ip("::ffff:10.20.0.9")), "a mapped address counts as the IPv4 one");
        assert!(Outbound::parse("").unwrap().hosts.is_empty());
        assert!(Outbound::parse("0.0.0.0/0").unwrap().allows("x", ip("10.0.0.1")));

        for wrong in ["10.0.0.0/33", "::/129", "http://jira.corp.local", "jira corp/x", "jira_corp.local", "a..b", "10.0.0.0/x"] {
            assert!(Outbound::parse(wrong).is_err(), "{wrong:?} is refused");
        }
    }

    #[test]
    fn saving_an_address_of_the_servers_own_network_is_refused() {
        let outbound = Outbound::strict().with_lookup(names(&[("localhost", "127.0.0.1"), ("jira.example.com", "93.184.215.14"), ("evil.example.com", "10.0.0.7")]));

        for refused in [
            "http://localhost:8080",
            "http://127.0.0.1:4010",
            "https://[::1]",
            "https://10.1.2.3",
            "https://172.16.0.10/jira",
            "https://192.168.0.2",
            "http://169.254.169.254/latest/meta-data",
            "https://[fd00::1]",
            "https://[::ffff:127.0.0.1]",
            "http://2130706433/",
            "https://evil.example.com",
        ] {
            let error = outbound.check_url(refused).unwrap_err();
            assert_eq!(error.message, INTERNAL_ADDRESS, "{refused}");
        }

        for accepted in ["https://jira.example.com", "https://93.184.215.14", "https://unknown.example.com", "not an address"] {
            assert!(outbound.check_url(accepted).is_ok(), "{accepted}");
        }
    }

    #[test]
    fn the_operator_allows_named_hosts_and_ranges_and_nothing_else() {
        let outbound = Outbound::parse("jira.corp.local,10.20.0.0/16")
            .unwrap()
            .with_lookup(names(&[("jira.corp.local", "10.1.2.3"), ("wiki.corp.local", "10.1.2.3"), ("inner.corp.local", "10.20.3.4")]));

        assert!(outbound.check_url("https://jira.corp.local").is_ok());
        assert!(outbound.check_url("https://JIRA.corp.local./").is_ok());
        assert!(outbound.check_url("https://inner.corp.local").is_ok());
        assert!(outbound.check_url("https://10.20.5.5").is_ok());
        assert!(outbound.check_url("https://wiki.corp.local").is_err());
        assert!(outbound.check_url("https://10.21.0.1").is_err());
        assert!(outbound.check_url("http://127.0.0.1").is_err());
        assert!(Outbound::for_tests().check_url("http://127.0.0.1:4010").is_ok());
        assert!(Outbound::for_tests().check_url("http://[::1]:4010").is_ok());
        assert!(Outbound::for_tests().check_url("https://10.0.0.1").is_err());
    }

    #[test]
    fn a_request_to_this_machine_is_refused_before_it_connects() {
        let (listener, port) = untouched();
        let error = agent(&Outbound::strict()).get(format!("http://127.0.0.1:{port}/")).call().unwrap_err();

        assert!(refusal(&error).is_some_and(|refused| refused.message == INTERNAL_ADDRESS), "{error}");
        assert!(!reached(&listener));

        let named = Outbound::strict().with_lookup(names(&[("localhost", "127.0.0.1")]));
        let error = agent(&named).get(format!("http://localhost:{port}/")).call().unwrap_err();
        assert!(refusal(&error).is_some(), "{error}");
        assert!(!reached(&listener));
    }

    #[test]
    fn the_agent_ignores_a_proxy_so_every_address_is_still_checked() {
        // Through a proxy the proxy would look the name up, and the guard would never see it.
        let (listener, port) = untouched();
        let outbound = Outbound::strict().with_lookup(names(&[("jira.example.com", "127.0.0.1")]));
        let proxy = ureq::Proxy::new("http://proxy.example.com:3128").unwrap();
        let agent = outbound.agent(ureq::Agent::config_builder().proxy(Some(proxy)).timeout_global(Some(Duration::from_secs(5))));

        assert!(agent.config().proxy().is_none());
        let error = agent.get(format!("http://jira.example.com:{port}/")).call().unwrap_err();
        assert!(refusal(&error).is_some(), "{error}");
        assert!(!reached(&listener));
    }

    #[test]
    fn a_name_that_leads_inside_by_the_time_of_the_request_is_refused() {
        // Public when the address is saved, then the name is made to lead to this machine.
        let lookups = Arc::new(AtomicUsize::new(0));
        let counted = lookups.clone();
        let (listener, port) = untouched();
        let outbound = Outbound::strict().with_lookup(move |_, port| {
            let address = if counted.fetch_add(1, Ordering::SeqCst) == 0 { "93.184.215.14" } else { "127.0.0.1" };

            Ok(vec![at(address, port)])
        });

        outbound.check_url("https://jira.example.com").unwrap();
        let error = agent(&outbound).get(format!("http://jira.example.com:{port}/rest/api/2/serverInfo")).call().unwrap_err();

        assert!(refusal(&error).is_some(), "{error}");
        assert!(!reached(&listener));
        assert_eq!(lookups.load(Ordering::SeqCst), 2, "the request looked the name up again");
    }

    #[test]
    fn a_name_with_one_internal_address_among_public_ones_is_refused() {
        let outbound = Outbound::strict().with_lookup(|_, port| Ok(vec![at("93.184.215.14", port), at("10.0.0.5", port)]));
        let error = agent(&outbound).get("https://jira.example.com/").call().unwrap_err();

        assert!(refusal(&error).is_some(), "{error}");
    }

    #[test]
    fn a_redirect_to_an_internal_address_is_refused() {
        let outbound = Outbound::for_tests().with_lookup(names(&[("metadata.example.com", "169.254.169.254")]));

        for location in ["http://169.254.169.254/latest/meta-data/".to_string(), "http://metadata.example.com/latest/".to_string()] {
            let port = redirecting(location.clone());
            let error = agent(&outbound).get(format!("http://127.0.0.1:{port}/")).call().unwrap_err();

            assert!(refusal(&error).is_some(), "{location}: {error}");
        }

        // A redirect from a named host the operator allows to an address it does not.
        let (listener, untouched_port) = untouched();
        let named = Outbound::parse("localhost").unwrap().with_lookup(names(&[("localhost", "127.0.0.1")]));
        let port = redirecting(format!("http://127.0.0.1:{untouched_port}/"));
        let error = agent(&named).get(format!("http://localhost:{port}/")).call().unwrap_err();

        assert!(refusal(&error).is_some(), "{error}");
        assert!(!reached(&listener));
    }

    #[test]
    fn an_allowed_address_is_reached_and_other_errors_are_not_refusals() {
        let port = redirecting("https://example.com/".to_string());
        let response = agent(&Outbound::for_tests()).get(format!("http://127.0.0.1:{port}/")).config().max_redirects(0).build().call().unwrap();

        assert_eq!(response.status().as_u16(), 302);
        assert!(refusal(&ureq::Error::HostNotFound).is_none());

        let nowhere = Outbound::strict().with_lookup(names(&[]));
        let error = agent(&nowhere).get("https://jira.example.com/").call().unwrap_err();
        assert!(matches!(error, ureq::Error::HostNotFound), "{error}");
    }

    /// The authority of the stand-ins in hub-server's tests (`crates/hub-server/tests/company_ca.rs`).
    fn trusting(outbound: Outbound) -> Outbound {
        outbound.trusting(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../hub-server/tests/fixtures/smtp-test-authority.pem")).unwrap()
    }

    #[test]
    fn without_a_companys_authority_every_client_trusts_what_ureq_trusts_by_itself() {
        let outbound = Outbound::parse("jira.corp.local").unwrap();

        for agent in [agent(&outbound), outbound.unguarded_agent(ureq::Agent::config_builder())] {
            assert!(matches!(agent.config().tls_config().root_certs(), RootCerts::WebPki));
        }

        assert!(outbound.ca().is_none());
    }

    #[test]
    fn the_companys_authority_counts_beside_every_public_one_and_all_clients_share_the_list() {
        let outbound = trusting(Outbound::strict());
        let lists = [agent(&outbound), agent(&outbound.clone()), outbound.unguarded_agent(ureq::Agent::config_builder())].map(|agent| {
            assert!(!agent.config().tls_config().disable_verification());

            match agent.config().tls_config().root_certs() {
                RootCerts::Specific(list) => list.clone(),
                other => panic!("{other:?}"),
            }
        });
        assert!(Arc::ptr_eq(&lists[0], &lists[1]) && Arc::ptr_eq(&lists[0], &lists[2]), "the list was made once");

        let ders: Vec<_> = lists[0].iter().map(|certificate| certificate.der().into()).collect();
        let anchors: Vec<_> = ders.iter().map(|der| webpki::anchor_from_trusted_cert(der).unwrap()).collect();
        let (known, own): (Vec<_>, Vec<_>) = anchors.iter().partition(|anchor| webpki_roots::TLS_SERVER_ROOTS.contains(anchor));
        assert_eq!(own.len(), 1, "the company's own");

        // An update of either list of public ones that brings them apart shows here.
        let missing: Vec<_> = webpki_roots::TLS_SERVER_ROOTS.iter().filter(|root| !known.contains(root)).collect();
        assert!(matches!(missing[..], [limited] if limited.name_constraints.is_some()), "only the one that may vouch for .tr alone: {missing:?}");
    }

    #[test]
    fn a_companys_authority_opens_no_way_into_the_servers_own_network() {
        let (listener, port) = untouched();
        let outbound = trusting(Outbound::strict());

        assert!(outbound.check_url(&format!("https://127.0.0.1:{port}")).is_err());
        let error = agent(&outbound).get(format!("https://127.0.0.1:{port}/")).call().unwrap_err();
        assert!(refusal(&error).is_some(), "{error}");
        assert!(!reached(&listener));

        let port = redirecting("http://169.254.169.254/latest/meta-data/".to_string());
        let error = agent(&trusting(Outbound::for_tests())).get(format!("http://127.0.0.1:{port}/")).call().unwrap_err();
        assert!(refusal(&error).is_some(), "{error}");
    }

    #[test]
    fn an_unguarded_agent_keeps_the_settings_it_is_given_the_proxy_among_them() {
        let proxy = ureq::Proxy::new("http://proxy.example.com:3128").unwrap();
        let config = ureq::Agent::config_builder().proxy(Some(proxy)).timeout_global(Some(Duration::from_secs(5))).max_redirects(0).user_agent("team-hub");
        let agent = Outbound::strict().unguarded_agent(config);

        assert_eq!(agent.config().proxy().map(|proxy| proxy.host().to_string()).as_deref(), Some("proxy.example.com"));
        assert_eq!((agent.config().timeouts().global, agent.config().max_redirects()), (Some(Duration::from_secs(5)), 0));
    }
}
