use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use lettre::transport::smtp::client::Certificate;

use crate::error::{ApiError, ApiResult};
use crate::outbound::{authorities, Outbound, ALLOWED_PRIVATE_HOSTS_VAR, CA_VAR};
use crate::services::backups::KEPT_DAYS;

/// How much room is left on the disk that holds a path, in bytes; `None` when that cannot be told.
/// Uploads ask it before they take a file (`services::storage`), so a full disk never stops the
/// database from writing. Tests put a probe of their own in its place.
#[derive(Clone)]
pub struct FreeSpace(Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>);

impl FreeSpace {
    pub fn new(probe: impl Fn(&Path) -> Option<u64> + Send + Sync + 'static) -> Self {
        Self(Arc::new(probe))
    }

    /// What the file system says is free for an unprivileged writer (`statvfs`).
    pub fn of_disk() -> Self {
        Self::new(available_on_disk)
    }

    /// Never says anything, so nothing is refused for want of disk.
    pub fn unknown() -> Self {
        Self::new(|_| None)
    }

    pub fn at(&self, path: &Path) -> Option<u64> {
        (self.0)(path)
    }
}

impl fmt::Debug for FreeSpace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("FreeSpace")
    }
}

#[cfg(unix)]
fn available_on_disk(path: &Path) -> Option<u64> {
    match rustix::fs::statvfs(path) {
        Ok(stat) => Some(stat.f_bavail.saturating_mul(stat.f_frsize)),
        Err(error) => {
            tracing::warn!("cannot tell how much disk is free at {}: {error}", path.display());
            None
        }
    }
}

#[cfg(not(unix))]
fn available_on_disk(_path: &Path) -> Option<u64> {
    None
}

const GIB: i64 = 1024 * 1024 * 1024;
/// What an organization's files may take together unless the operator gives it another quota.
pub const DEFAULT_ORG_QUOTA_BYTES: i64 = 5 * GIB;
/// How many agent runs the server carries out at once unless the operator says otherwise.
pub const DEFAULT_SERVER_AGENT_RUNS: usize = 2;
pub const SERVER_AGENT_RUNS_VAR: &str = "TEAM_HUB_SERVER_AGENT_RUNS";

/// What `TEAM_HUB_SERVER_AGENT_RUNS` says: a whole number above zero, else the default.
pub fn server_agent_runs(value: Option<&str>) -> usize {
    value.and_then(|value| value.trim().parse().ok()).filter(|runs| *runs > 0).unwrap_or(DEFAULT_SERVER_AGENT_RUNS)
}
/// How many comparisons of a scenario's downloaded file with its expected file run at once unless
/// the operator says otherwise. Each runs in a child process of up to 2 GB of memory (TEAM-92), so two
/// take at most 4 GB: on Railway, where team-hub may use 32 GB and used at most 787 MB in a week, far
/// within it, and within a small host of 8 GB too (TEAM-97, `docs/e2e-jobs.md` → "Expected result").
pub const DEFAULT_COMPARISONS_AT_ONCE: usize = 2;
pub const COMPARISONS_AT_ONCE_VAR: &str = "TEAM_HUB_COMPARISONS";

/// What `TEAM_HUB_COMPARISONS` says: a whole number above zero, else the default.
pub fn comparisons_at_once(value: Option<&str>) -> usize {
    value.and_then(|value| value.trim().parse().ok()).filter(|count| *count > 0).unwrap_or(DEFAULT_COMPARISONS_AT_ONCE)
}
/// The free disk kept for the database: below it no upload is taken.
pub const DEFAULT_DISK_RESERVE_BYTES: i64 = 2 * GIB;

/// A size as an environment variable gives it: bytes, or a number with `K`, `M`, `G` or `T`
/// after it (powers of 1024; `GB`, `GiB` and lower case read the same). `None` when it is not one.
pub fn parse_size(text: &str) -> Option<i64> {
    let text = text.trim();
    let split = text.find(|character: char| !character.is_ascii_digit() && character != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let factor: f64 = match unit.trim().to_ascii_lowercase().trim_end_matches('b').trim_end_matches('i') {
        "" => 1.0,
        "k" => 1024.0,
        "m" => 1024.0 * 1024.0,
        "g" => GIB as f64,
        "t" => GIB as f64 * 1024.0,
        _ => return None,
    };
    let bytes = number * factor;

    (bytes.is_finite() && bytes >= 0.0 && bytes < i64::MAX as f64).then_some(bytes.round() as i64)
}

/// Whether a start that migrates the database copies it first.
pub const MIGRATION_COPY_VAR: &str = "TEAM_HUB_MIGRATION_COPY";

/// How many daily copies of the database stay.
pub const DAILY_COPIES_VAR: &str = "TEAM_HUB_BACKUPS";
/// How many stay unless the operator says otherwise: a week of them.
const DEFAULT_DAILY_COPIES: usize = 7;

/// What `TEAM_HUB_BACKUPS` says: a whole number, 0 for none at all. An error for anything else: an
/// operator who wrote `off` would get copies, and one who wrote more than [`KEPT_DAYS`] would count
/// on some that go before that.
pub fn daily_copies(value: Option<&str>) -> ApiResult<usize> {
    let Some(value) = value else { return Ok(DEFAULT_DAILY_COPIES) };

    value.trim().parse().ok().filter(|count| i64::try_from(*count).is_ok_and(|count| count <= KEPT_DAYS)).ok_or_else(|| {
        ApiError::internal(format!(
            "{DAILY_COPIES_VAR} has to be how many daily copies of the database stay, from 0 (none is made) to {KEPT_DAYS}, not {value:?}"
        ))
    })
}

/// When the page about team-hub shows.
pub const LANDING_VAR: &str = "TEAM_HUB_LANDING";

/// When the page about team-hub (`landing/`) is what a visitor who is not signed in sees at `/`
/// (`TEAM_HUB_LANDING`, TEAM-170). Otherwise such a visitor gets the sign-in right away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandingPage {
    /// Whether the instance takes new accounts or not.
    Always,
    /// While anybody may register (`services::limits::registration`), which the instance's
    /// administrator changes without a restart. A private instance opens on its sign-in.
    WhileRegistrationOpen,
    Never,
}

/// What the switches `TEAM_HUB_REGISTRATION` and `TEAM_HUB_SSO` say, in upper or lower case: off unless on.
fn switched_on(value: Option<&str>) -> bool {
    value.is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "on" | "true" | "1" | "yes"))
}

/// What `TEAM_HUB_LANDING` says, like `TEAM_HUB_REGISTRATION` in upper or lower case; without it the
/// page follows registration. An error for any other word: whichever of the three it were taken
/// for, the page could show or be missing against what the operator meant, and nothing would say so.
pub fn landing_page(value: Option<&str>) -> ApiResult<LandingPage> {
    let Some(value) = value else {
        return Ok(LandingPage::WhileRegistrationOpen);
    };

    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(LandingPage::Always),
        "off" | "false" | "0" | "no" => Ok(LandingPage::Never),
        _ => Err(ApiError::internal(format!(
            "{LANDING_VAR} has to be on or off, not {value:?}; without it the landing page shows only while registration is open"
        ))),
    }
}

/// The folder with the texts of whoever runs the instance.
pub const LEGAL_DIR_VAR: &str = "TEAM_HUB_LEGAL_DIR";
/// Where people write to whoever runs the instance.
pub const CONTACT_VAR: &str = "TEAM_HUB_CONTACT";

/// One of the operator's texts, a page of HTML in each language of the interface. One that came in
/// a single language is the same page in both.
#[derive(Debug, Clone)]
pub struct LegalText {
    pub english: Bytes,
    pub polish: Bytes,
}

/// The texts of whoever runs the instance (`TEAM_HUB_LEGAL_DIR`, TEAM-169): its terms, its privacy
/// policy and the stylesheet they share. They are read once, at the start, and served from memory:
/// a file changed later shows after the next start, so nobody accepts a text that is not the one
/// this server has been showing.
#[derive(Debug, Clone, Default)]
pub struct LegalTexts {
    pub terms: Option<LegalText>,
    pub privacy: Option<LegalText>,
    pub style: Option<Bytes>,
}

impl LegalTexts {
    /// Reads `terms.html`, `privacy.html`, the same two in `pl/`, and `style.css`; each may be
    /// missing. An error when the folder is not there, a file in it cannot be read, or it has none
    /// of the texts, as a folder Docker makes for a mount whose path is wrong: whoever named it
    /// believes its texts are shown. A link to a place that is not there is a file that cannot be
    /// read, not a missing one: in a container, that is any link that leads out of the mounted folder.
    pub fn read(folder: &Path) -> ApiResult<Self> {
        if !folder.is_dir() {
            return Err(ApiError::internal(format!("{LEGAL_DIR_VAR} names {}, and there is no such folder", folder.display())));
        }

        // The file itself, or `pl` on the way to it.
        let broken_link = |path: &Path| path.ancestors().take_while(|entry| *entry != folder).any(|entry| entry.is_symlink() && !entry.exists());
        let file = |name: &str| -> ApiResult<Option<Bytes>> {
            let path = folder.join(name);

            match std::fs::read_to_string(&path) {
                Ok(text) => Ok(Some(text.into())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && !broken_link(&path) => Ok(None),
                Err(error) => Err(ApiError::internal(format!("{LEGAL_DIR_VAR}: {} cannot be read: {error}", path.display()))),
            }
        };
        let text = |name: &str| -> ApiResult<Option<LegalText>> {
            Ok(match (file(name)?, file(&format!("pl/{name}"))?) {
                (Some(english), Some(polish)) => Some(LegalText { english, polish }),
                (Some(only), None) | (None, Some(only)) => Some(LegalText { english: only.clone(), polish: only }),
                (None, None) => None,
            })
        };
        let texts = Self { terms: text("terms.html")?, privacy: text("privacy.html")?, style: file("style.css")? };

        if texts.terms.is_none() && texts.privacy.is_none() {
            return Err(ApiError::internal(format!(
                "{LEGAL_DIR_VAR} names {}, which has none of terms.html, privacy.html, pl/terms.html and pl/privacy.html",
                folder.display()
            )));
        }

        Ok(texts)
    }
}

/// What `TEAM_HUB_CONTACT` says: an e-mail address, or the address of a page that starts with
/// `https://`. An error for anything else, since it becomes a link that everybody is shown.
pub fn contact(value: &str) -> ApiResult<String> {
    let value = value.trim();
    let page = value.starts_with("https://") && !value.contains(char::is_whitespace) && url::Url::parse(value).is_ok();
    // Narrower than what mail allows: nothing that means something in a `mailto:` link.
    let plain = |part: &str| !part.is_empty() && part.chars().all(|character| character.is_alphanumeric() || "-_+'".contains(character));
    let mailbox = value
        .split_once('@')
        .is_some_and(|(local, domain)| local.split('.').all(plain) && domain.contains('.') && domain.split('.').all(plain));

    if page || mailbox {
        Ok(value.to_string())
    } else {
        Err(ApiError::internal(format!("{CONTACT_VAR} has to be an e-mail address or an address that starts with https://, not {value:?}")))
    }
}

pub const SMTP_CA_VAR: &str = "TEAM_HUB_SMTP_CA";

/// The certificate authorities in the PEM file `TEAM_HUB_SMTP_CA` names. An error for a file that
/// cannot be read or has no certificate that can vouch for a server.
pub fn smtp_ca(file: &Path) -> ApiResult<Certificate> {
    authorities(SMTP_CA_VAR, file).map(|(ca, _)| ca)
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Database, attachments and the generated secret key live here.
    pub data_dir: PathBuf,
    pub bind: String,
    pub port: u16,
    /// The address people reach the app at; used in links sent to other systems.
    pub base_url: String,
    /// The built web interface.
    pub web_dir: PathBuf,
    /// When a visitor who is not signed in sees the page about team-hub at `/`, with the way to
    /// the sign-in and to the desktop app.
    pub landing: LandingPage,
    /// Where that page is (`TEAM_HUB_LANDING_DIR`).
    pub landing_dir: PathBuf,
    /// The terms and the privacy policy of whoever runs the instance (`TEAM_HUB_LEGAL_DIR`). Whoever
    /// makes an account of their own accepts the terms (`services::signup::check_terms`).
    pub legal: LegalTexts,
    /// Where people write to whoever runs the instance (`TEAM_HUB_CONTACT`), shown to everybody.
    pub contact: Option<String>,
    /// Encrypts stored integration tokens.
    pub secret_key: [u8; 32],
    /// When set, the first account can only be created by someone who knows it. For an
    /// instance that is reachable by others before its owner has set it up.
    pub setup_token: Option<String>,
    /// Where Resend answers. Only tests and a trial against a stand-in change it.
    pub resend_url: String,
    /// Where Atlassian signs people in and hands out tokens (`TEAM_HUB_ATLASSIAN_AUTH_URL`), and
    /// where its API and the list of sites a token reaches answer (`TEAM_HUB_ATLASSIAN_API_URL`).
    /// Only tests and a trial against a stand-in change them.
    pub atlassian_auth_url: String,
    pub atlassian_api_url: String,
    /// The company's own certificate authority for the SMTP server alone (`TEAM_HUB_SMTP_CA`), which
    /// may vouch for it beside those everybody knows and the one in `outbound`.
    pub smtp_ca: Option<Certificate>,
    /// How many mails the queue sends a second (`TEAM_HUB_MAIL_PER_SECOND`). Resend allows a
    /// team 10 requests a second by default; half of it leaves room for invitations.
    pub mail_per_second: u32,
    /// How many agent runs the server carries out at once (`TEAM_HUB_SERVER_AGENT_RUNS`), never
    /// two of one organization: the rest wait in the queue, taken in turn across organizations.
    pub server_agent_runs: usize,
    /// How many comparisons of a scenario's downloaded file with its expected file run at once
    /// (`TEAM_HUB_COMPARISONS`): each child process that compares may take 2 GB of memory.
    pub comparisons_at_once: usize,
    /// The header (lower case) a proxy in front writes the caller's address to, such as
    /// `x-real-ip`. Only set it when the server is reachable through that proxy alone: anybody
    /// else could send the header and choose the address limits count them under.
    pub client_ip_header: Option<String>,
    /// Anybody who has the address may create an account of their own (`TEAM_HUB_REGISTRATION`).
    /// Off by default: a signed-in member sees every open project and everybody's address.
    pub registration: bool,
    /// Organizations may set up single sign-on (`TEAM_HUB_SSO`, TEAM-220). Off by default: it sends what
    /// signing in takes to a provider each organization chooses, and the names of their domains to
    /// `dns_url`. While it is off there is nothing about it anywhere, no provider and no resolver is
    /// asked, whatever was saved while it was on, and what a provider let in is refused (`auth`).
    pub sso: bool,
    /// The DNS-over-HTTPS resolver that is asked for the records proving an organization's domains
    /// (`TEAM_HUB_DNS_URL`), one that answers in JSON as Google's and Cloudflare's do.
    pub dns_url: String,
    /// What an organization's files may take together (`TEAM_HUB_ORG_QUOTA`), unless the operator
    /// sets another default (`limits::Knob::OrgQuota`) or gives it a quota of its own.
    pub org_quota_bytes: i64,
    /// The free disk kept for the database (`TEAM_HUB_DISK_RESERVE`): once less is free on the
    /// data directory's disk, no upload is taken.
    pub disk_reserve_bytes: i64,
    /// Tells how much disk is free.
    pub free_space: FreeSpace,
    /// A start that migrates the database copies it first (`services::backups`). `TEAM_HUB_MIGRATION_COPY=off`
    /// is for those who copy it by other means; any other word leaves the copy on.
    pub migration_copy: bool,
    /// How many daily copies of the database stay (`TEAM_HUB_BACKUPS`, `services::backups`); with 0 the
    /// server makes none.
    pub daily_copies: usize,
    /// Where requests to the addresses that are set in the app (Jira, Confluence, the AI provider,
    /// GitHub, the SMTP server) may go: nowhere on the server's own network, except the hosts and
    /// ranges the operator lists in `TEAM_HUB_ALLOWED_PRIVATE_HOSTS`. It builds every HTTP client of
    /// the server, and knows the company's own certificate authority (`TEAM_HUB_CA`).
    pub outbound: Outbound,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn random_key() -> ApiResult<[u8; 32]> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|error| ApiError::internal(format!("random: {error}")))?;

    Ok(key)
}

fn parse_key(text: &str) -> ApiResult<[u8; 32]> {
    hex::decode(text.trim())
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| ApiError::internal("the secret key must be 64 hex characters"))
}

pub const SECRET_KEY_VAR: &str = "TEAM_HUB_SECRET_KEY";
const SECRET_KEY_FILE: &str = "secret.key";

/// The key from `TEAM_HUB_SECRET_KEY`, or one generated on first start and kept in the data
/// directory, readable only by its owner.
fn load_secret_key(data_dir: &std::path::Path) -> ApiResult<[u8; 32]> {
    if let Some(text) = env(SECRET_KEY_VAR) {
        return parse_key(&text);
    }

    let path = data_dir.join(SECRET_KEY_FILE);

    if let Ok(text) = std::fs::read_to_string(&path) {
        return parse_key(&text);
    }

    let key = random_key()?;
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(&path, hex::encode(key))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }

    Ok(key)
}

/// The data directory (`TEAM_HUB_DATA_DIR`).
pub fn data_dir() -> PathBuf {
    PathBuf::from(env("TEAM_HUB_DATA_DIR").unwrap_or_else(|| "data".to_string()))
}

/// The free disk kept for the database (`TEAM_HUB_DISK_RESERVE`).
pub fn disk_reserve() -> i64 {
    env("TEAM_HUB_DISK_RESERVE").and_then(|value| parse_size(&value)).unwrap_or(DEFAULT_DISK_RESERVE_BYTES)
}

/// Where the key is that encrypts stored tokens, when it is a file: the environment did not name it.
pub fn secret_key_file(data_dir: &Path) -> Option<PathBuf> {
    Some(data_dir.join(SECRET_KEY_FILE)).filter(|file| env(SECRET_KEY_VAR).is_none() && file.is_file())
}

/// The database of the server that keeps its data in `data_dir`.
pub fn database_in(data_dir: &Path) -> PathBuf {
    data_dir.join("team-hub.db")
}

/// The files attached to issues.
pub fn attachments_in(data_dir: &Path) -> PathBuf {
    data_dir.join("attachments")
}

impl Config {
    pub fn from_env() -> ApiResult<Self> {
        let data_dir = data_dir();
        // `PORT` is what hosting platforms hand a container.
        let port = env("TEAM_HUB_PORT").or_else(|| env("PORT")).and_then(|value| value.parse().ok()).unwrap_or(8080);
        let secret_key = load_secret_key(&data_dir)?;
        let outbound = Outbound::parse(&env(ALLOWED_PRIVATE_HOSTS_VAR).unwrap_or_default()).map_err(ApiError::internal)?;

        Ok(Self {
            bind: env("TEAM_HUB_BIND").unwrap_or_else(|| "127.0.0.1".to_string()),
            base_url: env("TEAM_HUB_BASE_URL").unwrap_or_else(|| format!("http://localhost:{port}")),
            web_dir: PathBuf::from(env("TEAM_HUB_WEB_DIR").unwrap_or_else(|| "web/dist".to_string())),
            landing: landing_page(env(LANDING_VAR).as_deref())?,
            landing_dir: PathBuf::from(env("TEAM_HUB_LANDING_DIR").unwrap_or_else(|| "landing".to_string())),
            legal: env(LEGAL_DIR_VAR).map(|folder| LegalTexts::read(Path::new(&folder))).transpose()?.unwrap_or_default(),
            contact: env(CONTACT_VAR).map(|value| contact(&value)).transpose()?,
            data_dir,
            port,
            secret_key,
            setup_token: env("TEAM_HUB_SETUP_TOKEN").map(|token| token.trim().to_string()),
            resend_url: env("TEAM_HUB_RESEND_URL").unwrap_or_else(|| "https://api.resend.com".to_string()),
            atlassian_auth_url: env("TEAM_HUB_ATLASSIAN_AUTH_URL").unwrap_or_else(|| "https://auth.atlassian.com".to_string()),
            atlassian_api_url: env("TEAM_HUB_ATLASSIAN_API_URL").unwrap_or_else(|| "https://api.atlassian.com".to_string()),
            smtp_ca: env(SMTP_CA_VAR).map(|file| smtp_ca(Path::new(&file))).transpose()?,
            mail_per_second: env("TEAM_HUB_MAIL_PER_SECOND").and_then(|value| value.trim().parse().ok()).filter(|rate| *rate > 0).unwrap_or(5),
            server_agent_runs: server_agent_runs(env(SERVER_AGENT_RUNS_VAR).as_deref()),
            comparisons_at_once: comparisons_at_once(env(COMPARISONS_AT_ONCE_VAR).as_deref()),
            client_ip_header: env("TEAM_HUB_CLIENT_IP_HEADER").map(|name| name.trim().to_ascii_lowercase()).filter(|name| !name.is_empty()),
            registration: switched_on(env("TEAM_HUB_REGISTRATION").as_deref()),
            sso: switched_on(env("TEAM_HUB_SSO").as_deref()),
            dns_url: env("TEAM_HUB_DNS_URL").unwrap_or_else(|| "https://dns.google/resolve".to_string()),
            org_quota_bytes: env("TEAM_HUB_ORG_QUOTA").and_then(|value| parse_size(&value)).filter(|bytes| *bytes > 0).unwrap_or(DEFAULT_ORG_QUOTA_BYTES),
            disk_reserve_bytes: disk_reserve(),
            free_space: FreeSpace::of_disk(),
            migration_copy: !env(MIGRATION_COPY_VAR)
                .is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "off" | "false" | "0" | "no")),
            daily_copies: daily_copies(env(DAILY_COPIES_VAR).as_deref())?,
            outbound: match env(CA_VAR) {
                Some(file) => outbound.trusting(Path::new(&file))?,
                None => outbound,
            }
            .proxied(env)?,
        })
    }

    /// A configuration for tests: its own directory, a fixed key.
    pub fn for_tests(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            bind: "127.0.0.1".to_string(),
            port: 0,
            base_url: "http://localhost".to_string(),
            web_dir: PathBuf::from("web/dist"),
            landing: LandingPage::Never,
            landing_dir: PathBuf::from("landing"),
            legal: LegalTexts::default(),
            contact: None,
            secret_key: [7; 32],
            setup_token: None,
            // Nothing listens there: no test sends a message by accident.
            resend_url: "http://127.0.0.1:9".to_string(),
            atlassian_auth_url: "http://127.0.0.1:9".to_string(),
            atlassian_api_url: "http://127.0.0.1:9".to_string(),
            smtp_ca: None,
            mail_per_second: 5,
            server_agent_runs: DEFAULT_SERVER_AGENT_RUNS,
            comparisons_at_once: DEFAULT_COMPARISONS_AT_ONCE,
            client_ip_header: None,
            registration: false,
            sso: false,
            dns_url: "http://127.0.0.1:9".to_string(),
            org_quota_bytes: DEFAULT_ORG_QUOTA_BYTES,
            disk_reserve_bytes: DEFAULT_DISK_RESERVE_BYTES,
            // The machine the tests run on decides nothing: a test that needs a full disk says so.
            free_space: FreeSpace::unknown(),
            migration_copy: true,
            daily_copies: 0,
            // The stand-ins tests run for Jira, GitHub and the model listen on this machine.
            outbound: Outbound::for_tests(),
        }
    }

    pub fn database_path(&self) -> PathBuf {
        database_in(&self.data_dir)
    }

    pub fn attachments_dir(&self) -> PathBuf {
        attachments_in(&self.data_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_carries_out_two_agent_runs_at_once_unless_the_operator_names_another_whole_number() {
        assert_eq!(server_agent_runs(None), 2);
        assert_eq!(server_agent_runs(Some(" 4 ")), 4);
        assert_eq!(server_agent_runs(Some("1")), 1);
        assert_eq!(server_agent_runs(Some("0")), 2, "none at all would leave every run in the queue");
        assert_eq!(server_agent_runs(Some("-1")), 2);
        assert_eq!(server_agent_runs(Some("many")), 2);
        assert_eq!(Config::for_tests(PathBuf::from("data")).server_agent_runs, DEFAULT_SERVER_AGENT_RUNS);
    }

    #[test]
    fn the_server_compares_two_results_at_once_unless_the_operator_names_another_whole_number() {
        assert_eq!(comparisons_at_once(None), 2);
        assert_eq!(comparisons_at_once(Some(" 6 ")), 6);
        assert_eq!(comparisons_at_once(Some("1")), 1);
        assert_eq!(comparisons_at_once(Some("0")), 2, "none at all would never compare a result");
        assert_eq!(comparisons_at_once(Some("-3")), 2);
        assert_eq!(comparisons_at_once(Some("all")), 2);
        assert_eq!(Config::for_tests(PathBuf::from("data")).comparisons_at_once, DEFAULT_COMPARISONS_AT_ONCE);
    }

    #[test]
    fn registration_and_single_sign_on_are_off_unless_the_operator_switches_them_on() {
        for off in [None, Some(""), Some("off"), Some("0"), Some("enabled")] {
            assert!(!switched_on(off), "{off:?}");
        }

        for on in ["on", " ON ", "true", "1", "Yes"] {
            assert!(switched_on(Some(on)), "{on}");
        }
    }

    #[test]
    fn the_landing_page_follows_registration_unless_the_operator_says_always_or_never() {
        assert_eq!(landing_page(None).unwrap(), LandingPage::WhileRegistrationOpen);

        for always in ["on", "true", "1", "yes", " ON ", "Yes"] {
            assert_eq!(landing_page(Some(always)).unwrap(), LandingPage::Always, "{always:?}");
        }

        for never in ["off", "false", "0", "no", " Off ", "FALSE"] {
            assert_eq!(landing_page(Some(never)).unwrap(), LandingPage::Never, "{never:?}");
        }

        for refused in ["enabled", "auto", "2"] {
            let message = landing_page(Some(refused)).expect_err(refused).message;
            assert!(message.contains("TEAM_HUB_LANDING") && message.contains("on or off") && message.contains(refused), "{message}");
        }
    }

    #[test]
    fn a_week_of_daily_copies_stays_unless_the_operator_names_another_number_up_to_thirty() {
        assert_eq!(daily_copies(None).unwrap(), 7);

        for (value, count) in [("0", 0), (" 3 ", 3), ("30", 30)] {
            assert_eq!(daily_copies(Some(value)).unwrap(), count, "{value:?}");
        }

        for refused in ["off", "31", "-1", "2.5", "7 days"] {
            let message = daily_copies(Some(refused)).expect_err(refused).message;
            assert!(message.contains("TEAM_HUB_BACKUPS") && message.contains("from 0 (none is made) to 30") && message.contains(refused), "{message}");
        }
    }

    #[test]
    fn a_size_is_bytes_or_a_number_with_a_unit() {
        assert_eq!(parse_size("1048576"), Some(1024 * 1024));
        assert_eq!(parse_size("5G"), Some(5 * GIB));
        assert_eq!(parse_size("5 GB"), Some(5 * GIB));
        assert_eq!(parse_size("2gib"), Some(2 * GIB));
        assert_eq!(parse_size("1.5M"), Some(1024 * 1024 * 3 / 2));
        assert_eq!(parse_size("10k"), Some(10 * 1024));
        assert_eq!(parse_size("0"), Some(0));

        for refused in ["", "G", "five", "5X", "-1", "1e400"] {
            assert_eq!(parse_size(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn the_contact_is_an_e_mail_address_or_a_page_and_nothing_else_that_a_link_could_do() {
        for taken in ["kontakt@teamhub.pl", "it.help+hub@corp.example.com", "https://intranet/help", "https://example.com/contact?topic=hub#form"] {
            assert_eq!(contact(taken).unwrap(), taken);
        }

        assert_eq!(contact("  kontakt@teamhub.pl ").unwrap(), "kontakt@teamhub.pl");

        for refused in [
            "kontakt",
            "kontakt@teamhub",
            "kontakt@teamhub.",
            "@teamhub.pl",
            "mailto:kontakt@teamhub.pl",
            "kontakt@teamhub.pl?bcc=x@y.pl",
            "a@teamhub.pl,b@teamhub.pl",
            "Kontakt <kontakt@teamhub.pl>",
            "http://teamhub.pl/contact",
            "http://help@teamhub.pl/contact",
            "https://",
            "https://teamhub.pl/our contact",
            "javascript:alert(1)//@teamhub.pl",
            "+48 600 000 000",
        ] {
            let message = contact(refused).expect_err(refused).message;
            assert!(message.contains("TEAM_HUB_CONTACT") && message.contains("https://"), "{message}");
        }
    }
}
