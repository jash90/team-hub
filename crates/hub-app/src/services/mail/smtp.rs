//! An SMTP server (RFC 5321): its settings, the talk that hands it one mail, and what its refusals
//! mean. The talk is lettre's connection step by step, not its ready-made transport: that one looks
//! the server's name up by itself, past the addresses `Outbound` has judged, and does not say
//! whether it was the sender or the recipient the server refused.

use std::error::Error;
use std::io;
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use hub_core::{MailTroubleCause, SmtpSecurity};
use lettre::address::{Address, Envelope};
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart};
use lettre::transport::smtp::authentication::{Credentials, DEFAULT_MECHANISMS};
use lettre::transport::smtp::client::{Certificate, SmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail, Quit, Rcpt};
use lettre::transport::smtp::extension::ClientId;
use lettre::transport::smtp::response::{Response, Severity};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{sender_parts, Message, Refusal, FROM_SETTING};
use crate::app::{get_setting, set_setting, App};
use crate::error::{ApiError, ApiResult};
use crate::outbound::{Outbound, Unresolved, INTERNAL_ADDRESS};
use crate::secrets::{clear_secret, get_secret, secret_hint, set_password};

const SERVER_SETTING: &str = "mail.smtp";
pub(super) const PASSWORD_SECRET: &str = "mail:smtp";
/// How long the server may take to answer one step, and to take a mail altogether. What it says to
/// the mail itself it may take the rest of that time for: many look for spam and viruses first.
const STEP: Duration = Duration::from_secs(15);
const WHOLE_TALK: Duration = Duration::from_secs(45);
/// How much longer the queue, which keeps nobody waiting, gives it for that: as long as RFC 5321
/// (4.5.3.2.6) advises, because a mail whose answer nobody waited for is sent again and comes twice.
pub(super) const QUEUE_WAITS: Duration = Duration::from_secs(10 * 60);
/// A talk that is this much past its time does not end by itself.
const OVERDUE: Duration = Duration::from_secs(1);
/// How many talks go on at once, those left to end alone among them. Past that the server is not
/// asked, so that one which never ends them cannot use up the threads and connections of this machine.
const MOST_TALKS: usize = 100;
/// One clone for each talk that goes on.
static TALKS: LazyLock<Arc<()>> = LazyLock::new(Arc::default);
/// How long the goodbye may take, once the mail's lot is known.
const GOODBYE: Duration = Duration::from_secs(2);
/// How long nothing is sent after a fault that may pass by itself, and after one that somebody has
/// to fix.
pub(super) const MAY_PASS: Duration = Duration::from_secs(60);
const NEEDS_FIXING: Duration = Duration::from_secs(5 * 60);
const NOT_IN_TIME: &str = "The mail server did not answer in time";
/// What servers say of every mail, though only in their answer to its recipient: that they pass no
/// mail on, take none from whoever connected, or cannot check it now (Postfix, when what it asks does
/// not answer). Whole phrases: "relay" alone is in the name of many a server, and in Postfix's answer
/// about a person nobody knows ("User unknown in relay recipient table").
const OF_EVERY_MAIL: [&str; 8] = [
    "relay access denied",
    "relay denied",
    "relay not permitted",
    "relaying denied",
    "unable to relay",
    "for relay",
    "client host",
    "service unavailable",
];
const NEVER_IN_THE_OPEN: &str = "A password is never sent without encryption; choose STARTTLS or TLS, or leave the user name empty";

/// An SMTP server as it is stored, without its password, which is a secret of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    /// Empty when the server asks for no sign-in.
    #[serde(default)]
    pub username: String,
}

/// The server that is entered. Without a password the stored one stays, as long as it is for the
/// same server, port and user.
#[derive(Clone, Deserialize)]
pub struct SmtpPatch {
    #[serde(flatten)]
    pub server: Server,
    pub password: Option<String>,
}

pub(super) fn server(connection: &Connection) -> ApiResult<Option<Server>> {
    get_setting(connection, SERVER_SETTING)
}

/// Whether there is a server, and a password if it asks for one, read without decrypting it.
pub(super) fn ready(connection: &Connection) -> ApiResult<bool> {
    Ok(match server(connection)? {
        Some(server) => server.username.is_empty() || secret_hint(connection, PASSWORD_SECRET)?.is_some(),
        None => false,
    })
}

/// `server` as it may be stored: a name or an address alone, one the server may connect to. It may
/// wait for a lookup, so call it outside a transaction.
pub(super) fn checked(app: &App, server: &Server) -> ApiResult<Server> {
    let host = clean_host(&server.host)
        .ok_or_else(|| ApiError::bad_request("The mail server has to be a name or an IP address alone, without a port or a path: smtp.example.com"))?;

    if server.port == 0 {
        return Err(ApiError::bad_request("The mail server's port has to be a number from 1 to 65535"));
    }

    let username = server.username.trim().to_string();

    if username.chars().any(char::is_control) {
        return Err(ApiError::bad_request("The user name and the password cannot have line breaks or other control characters"));
    }

    app.config.outbound.check_host(&host, server.port)?;

    Ok(Server { host, username, ..server.clone() })
}

fn clean_host(text: &str) -> Option<String> {
    let text = text.trim();

    if let Ok(ip) = text.parse::<std::net::IpAddr>() {
        return Some(ip.to_string());
    }

    match url::Host::parse(text).ok()? {
        url::Host::Domain(name) => Some(name.trim_end_matches('.').to_string()).filter(|name| !name.is_empty()),
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        url::Host::Ipv6(ip) => Some(ip.to_string()),
    }
}

/// Stores a `checked` server and its password, and says whether anything about them is new. A
/// password is taken only for a server it goes to encrypted, and the stored one stays only where it
/// was entered for: nobody gets it sent to another server by changing the address. Without a user
/// name it is forgotten.
pub(super) fn save(app: &App, connection: &Connection, server: &Server, password: Option<&str>) -> ApiResult<bool> {
    let before = self::server(connection)?;
    let typed = password.filter(|password| !password.is_empty());

    if server.username.is_empty() {
        if typed.is_some() {
            return Err(ApiError::bad_request("Enter the user name the password is for"));
        }

        clear_secret(connection, PASSWORD_SECRET)?;
    } else if server.security == SmtpSecurity::None {
        return Err(ApiError::bad_request(NEVER_IN_THE_OPEN));
    } else if let Some(password) = typed {
        if password.chars().any(char::is_control) {
            return Err(ApiError::bad_request("The user name and the password cannot have line breaks or other control characters"));
        }

        set_password(connection, &app.config.secret_key, PASSWORD_SECRET, password)?;
    } else if password.is_some() || secret_hint(connection, PASSWORD_SECRET)?.is_none() {
        return Err(ApiError::bad_request("Enter the password for this user name"));
    } else if before.as_ref().is_none_or(|before| (&before.host, before.port, &before.username) != (&server.host, server.port, &server.username)) {
        return Err(ApiError::bad_request("The settings point to another mail server or user; enter the password for it"));
    }

    set_setting(connection, SERVER_SETTING, server)?;

    Ok(typed.is_some() || before.as_ref() != Some(server))
}

/// One try to hand `message` to the server, which may take `longer` than `WHOLE_TALK` to say what
/// became of it. The idempotency key makes the mail's Message-ID, the same on every try: a server
/// keeps no such key, so a mail whose answer was lost may come again, and many mail systems then
/// show it once.
pub(super) fn deliver(app: &App, message: &Message, idempotency_key: &str, longer: Duration) -> Result<(), Refusal> {
    let read = app.read(|connection| {
        // From one snapshot: a save in the meantime must not pair the password with another server.
        let snapshot = connection.unchecked_transaction()?;

        Ok((
            server(&snapshot)?,
            get_secret(&snapshot, &app.config.secret_key, PASSWORD_SECRET)?,
            get_setting::<String>(&snapshot, FROM_SETTING)?.unwrap_or_default(),
        ))
    });
    let (server, password, from) = read.map_err(|error| Refusal::Broken { said: error.message })?;
    let Some(server) = server.filter(|server| !from.is_empty() && (server.username.is_empty() || password.is_some())) else {
        return Err(Refusal::NotSetUp);
    };
    let (name, sender) = sender_parts(&from);
    let sender = address(sender).ok_or_else(sender_refused)?;
    let recipient = address(&message.to).ok_or_else(|| Refusal::Failed {
        said: "The recipient is not written as an address an SMTP server takes".to_string(),
        again: false,
        trouble: None,
    })?;
    let letter = letter(&app.config.base_url, message, idempotency_key, name, &sender, &recipient).ok_or_else(sender_refused)?;

    Talk {
        server,
        password,
        sender,
        recipient,
        letter,
        outbound: app.config.outbound.clone(),
        ca: app.config.smtp_ca.clone(),
        name: own_name(&app.config.base_url),
        end: Instant::now() + WHOLE_TALK,
        longer,
        reached: Arc::new(Mutex::new(Step::Connection)),
    }
    .outcome()
}

fn sender_refused() -> Refusal {
    Refusal::Server {
        said: "The sender is not written as an address an SMTP server takes".to_string(),
        cause: MailTroubleCause::Sender,
        wait: NEEDS_FIXING,
    }
}

/// `text` as an address for an SMTP server, its domain in ASCII. None for one with other letters
/// before the at sign too: few servers take those (SMTPUTF8), and one that refuses them would do it
/// in its answer to the sender, as if every mail were refused.
fn address(text: &str) -> Option<Address> {
    let (local, domain) = text.trim().rsplit_once('@')?;
    let domain = if domain.is_ascii() { domain.to_string() } else { url::Host::parse(domain).ok()?.to_string() };

    Address::new(local, domain).ok().filter(|_| local.is_ascii())
}

/// The mail as it is sent, all of it in ASCII. None when the sender's name cannot be written.
fn letter(base_url: &str, message: &Message, idempotency_key: &str, name: Option<&str>, sender: &Address, recipient: &Address) -> Option<Vec<u8>> {
    let id = hex::encode(Sha256::digest(format!("{base_url}{idempotency_key}")));
    let mut letter = lettre::Message::builder()
        .envelope(Envelope::new(Some(sender.clone()), vec![recipient.clone()]).ok()?)
        .message_id(Some(format!("<{}@{}>", &id[..32], sender.domain())))
        .from(Mailbox::new(name.map(str::to_string), sender.clone()))
        .to(Mailbox::from(recipient.clone()))
        .subject(&message.subject)
        // So that nobody's holiday reply answers it (RFC 3834).
        .raw_header(HeaderValue::new(HeaderName::new_from_ascii_str("Auto-Submitted"), "auto-generated".to_string()));

    for (name, value) in &message.headers {
        letter = letter.raw_header(HeaderValue::new(HeaderName::new_from_ascii(name.clone()).ok()?, value.clone()));
    }

    Some(letter.multipart(MultiPart::alternative_plain_html(message.text.clone(), message.html.clone())).ok()?.formatted())
}

/// Who the server is told it talks to: the host people reach the instance at.
fn own_name(base_url: &str) -> ClientId {
    match url::Url::parse(base_url).ok().as_ref().and_then(url::Url::host) {
        Some(url::Host::Ipv4(ip)) => ClientId::Ipv4(ip),
        Some(url::Host::Ipv6(ip)) => ClientId::Ipv6(ip),
        Some(url::Host::Domain(name)) => ClientId::Domain(name.to_string()),
        None => ClientId::Domain("localhost".to_string()),
    }
}

/// What a step of the talk is for, in the order they are taken. It tells what its failure means.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
enum Step {
    Connection,
    Encryption,
    SignIn,
    Sender,
    /// The recipient, and whether the mail may follow: the server took the sender by then.
    Recipient,
    /// The mail itself, all of it: without an answer it may have arrived.
    Mail,
}

/// One mail on its way to the server, with all that the talk about it needs: that is held on a thread
/// of its own.
struct Talk {
    server: Server,
    password: Option<String>,
    sender: Address,
    recipient: Address,
    letter: Vec<u8>,
    outbound: Outbound,
    /// The authority for the SMTP server alone, beside the one `outbound` knows.
    ca: Option<Certificate>,
    /// Who the server is told it talks to.
    name: ClientId,
    end: Instant,
    /// How much later than `end` the server may say what became of the mail itself.
    longer: Duration,
    /// The step the talk is at.
    reached: Arc<Mutex<Step>>,
}

impl Talk {
    /// Holds the talk, and says what became of the mail once that is known or its time is over.
    ///
    /// The limits of a connection are for one read, and an answer takes as many as the server sends
    /// it in: one that sends a character now and then would hold whoever waits for hours. Such a talk
    /// is left to end alone, as a lookup that hangs is (`Outbound`), and takes no further step.
    fn outcome(self) -> Result<(), Refusal> {
        let going_on = TALKS.clone();

        if Arc::strong_count(&TALKS) > MOST_TALKS + 1 {
            return Err(no_answer(Step::Connection, NOT_IN_TIME.to_string()));
        }

        let (end, longer, reached) = (self.end + OVERDUE, self.longer, self.reached.clone());
        let at = || *reached.lock().expect("nothing panics while it holds this");
        let (tell, hear) = mpsc::sync_channel(1);

        // One that cannot start, or that panics, gives no answer either.
        let _ = thread::Builder::new().name("smtp".to_string()).spawn(move || {
            let _going_on = going_on;
            self.hold(&tell);
        });

        let mut heard = hear.recv_timeout(end.saturating_duration_since(Instant::now()));

        if heard == Err(mpsc::RecvTimeoutError::Timeout) && at() == Step::Mail {
            heard = hear.recv_timeout(longer);
        }

        heard.unwrap_or_else(|_| Err(no_answer(at(), NOT_IN_TIME.to_string())))
    }

    fn hold(&self, tell: &mpsc::SyncSender<Result<(), Refusal>>) {
        let mut connection = match self.connect() {
            Ok(connection) => connection,
            Err(refusal) => {
                let _ = tell.send(Err(refusal));
                return;
            }
        };
        let _ = tell.send(self.hand_over(&mut connection));

        // The mail's lot is known, and nobody waits for the goodbye.
        let _ = connection.set_timeout(Some(GOODBYE));
        let _ = connection.command(Quit);
    }

    /// Begins `step`, and says how long it may take. An error once the talk's time is over: nobody
    /// may be waiting any more, and a mail handed over then would be sent again.
    fn begin(&self, step: Step) -> Result<Duration, Refusal> {
        let mut reached = self.reached.lock().expect("nothing panics while it holds this");
        let left = self.end.saturating_duration_since(Instant::now());

        if left.is_zero() {
            return Err(no_answer(*reached, NOT_IN_TIME.to_string()));
        }

        *reached = step;

        Ok(if step == Step::Mail { left + self.longer } else { left.min(STEP) })
    }

    /// Takes one step, or says what its failure means.
    fn step<T>(
        &self,
        connection: &mut SmtpConnection,
        step: Step,
        take: impl FnOnce(&mut SmtpConnection) -> Result<T, lettre::transport::smtp::Error>,
    ) -> Result<T, Refusal> {
        let _ = connection.set_timeout(Some(self.begin(step)?));

        take(connection).map_err(|error| self.refused(step, &error))
    }

    /// A connection that is encrypted as the settings want it, to an address the server may connect
    /// to: the name is looked up once, and what it led to is judged and connected to.
    fn connect(&self) -> Result<SmtpConnection, Refusal> {
        let Server { host, port, security, .. } = &self.server;
        let addresses = self.outbound.addresses(host, *port, Some(self.begin(Step::Connection)?)).map_err(|unresolved| match unresolved {
            Unresolved::Refused(_) => Refusal::Server { said: INTERNAL_ADDRESS.to_string(), cause: MailTroubleCause::Connection, wait: NEEDS_FIXING },
            Unresolved::Failed(error) => unreachable_server(&error.to_string()),
        })?;
        let mut encryption = TlsParameters::builder(host.clone());

        for ca in [self.outbound.ca(), self.ca.as_ref()].into_iter().flatten() {
            encryption = encryption.add_root_certificate(ca.clone());
        }

        let encryption = encryption.build().map_err(|error| self.refused(Step::Encryption, &error))?;
        let from_the_start = (*security == SmtpSecurity::Tls).then_some(&encryption);
        let mut connected = Err(unreachable_server("the name leads to no address"));

        // Another address is tried only when this one cannot be reached. When none can, the first
        // tells why: the others may be ones this machine has no way to, such as IPv6.
        for (index, address) in addresses.into_iter().enumerate() {
            let tried = self.begin(Step::Connection).and_then(|wait| {
                SmtpConnection::connect(address, Some(wait), &self.name, from_the_start, None).map_err(|error| self.refused(Step::Connection, &error))
            });
            let elsewhere = matches!(&tried, Err(Refusal::Server { cause: MailTroubleCause::Connection, .. }));

            if index == 0 || !elsewhere {
                connected = tried;
            }

            if !elsewhere {
                break;
            }
        }

        let mut connection = connected?;

        if *security == SmtpSecurity::Starttls {
            // Never without it: somebody on the way could hide the offer to read what follows.
            if !connection.can_starttls() {
                return Err(Refusal::Server {
                    said: "The mail server does not offer to encrypt the connection (STARTTLS), so nothing was sent to it".to_string(),
                    cause: MailTroubleCause::Encryption,
                    wait: NEEDS_FIXING,
                });
            }

            self.step(&mut connection, Step::Encryption, |connection| connection.starttls(&encryption, &self.name))?;
        }

        Ok(connection)
    }

    /// Signs in, when the server asks for it, and hands the mail over.
    fn hand_over(&self, connection: &mut SmtpConnection) -> Result<(), Refusal> {
        if let Some(password) = self.password.as_ref().filter(|_| !self.server.username.is_empty()) {
            // `save` stores no such settings; a password does not leave without encryption all the same.
            if !connection.is_encrypted() {
                return Err(Refusal::Server { said: NEVER_IN_THE_OPEN.to_string(), cause: MailTroubleCause::Encryption, wait: NEEDS_FIXING });
            }

            let credentials = Credentials::new(self.server.username.clone(), password.clone());
            self.step(connection, Step::SignIn, |connection| connection.auth(DEFAULT_MECHANISMS, &credentials))?;
        }

        self.step(connection, Step::Sender, |connection| connection.command(Mail::new(Some(self.sender.clone()), Vec::new())))?;
        self.step(connection, Step::Recipient, |connection| connection.command(Rcpt::new(self.recipient.clone(), Vec::new())))?;
        let ready = self.step(connection, Step::Recipient, |connection| connection.command(Data))?;
        expected(&ready, Severity::PositiveIntermediate, Step::Recipient)?;
        let taken = self.step(connection, Step::Mail, |connection| connection.message(&self.letter))?;

        expected(&taken, Severity::PositiveCompletion, Step::Mail)
    }

    /// What it means that `step` failed.
    ///
    /// Until the server has taken the sender, the next mail would meet the same: nothing is sent for
    /// a while, and no mail loses a try. After that it is this one mail that did not go. It never
    /// stops the others, whatever is said: the oldest is sent first, and it would be in their way
    /// for good.
    fn refused(&self, step: Step, error: &lettre::transport::smtp::Error) -> Refusal {
        let words = self.without_password(&error.source().map(ToString::to_string).unwrap_or_default());
        let Some(code) = error.status().map(u16::from) else { return broken(step, error, &words) };
        let about = enhanced(&words);
        let lower = words.to_lowercase();
        let names = |address: &Address| lower.contains(&address.to_string().to_lowercase());
        // Bad sender's address, bad sender's domain (RFC 3463), and Exchange's "Client does not have
        // permissions to send as this sender". Others only name the sender.
        let about_sender = matches!(about, "1.7" | "1.8" | "7.60") || (names(&self.sender) && !names(&self.recipient));
        let said = format!("{code} {words}");
        let said = match step {
            Step::Connection => format!("The mail server refused the connection: {said}"),
            Step::Encryption => format!("The mail server did not switch encryption on: {said}"),
            Step::SignIn => format!("The mail server refused the sign-in: {said}"),
            Step::Sender => format!("The mail server did not take the sender: {said}"),
            Step::Recipient | Step::Mail => format!("The mail server did not take the message: {said}"),
        };
        // It asks to sign in, or to encrypt first, at whatever step it noticed.
        let asked = (code == 530).then(|| if lower.contains("starttls") { MailTroubleCause::Encryption } else { MailTroubleCause::Key });

        if step >= Step::Recipient {
            // An address or a mailbox (RFC 3463: 5.1, 5.2) is one person's. What is wrong with the server
            // itself (5.3, but for a mail that is too big) or closes it (421, but for what 4.7 says of a
            // recipient) is there for every mail, as are the day's mails used up (Gmail's 5.4.5). Postfix
            // says only here that it does not take the sender, or whoever connected.
            let about_person = about.starts_with("1.") || about.starts_with("2.");
            let about_server = about == "4.5"
                || (about.starts_with("3.") && about != "3.4")
                || (code == 421 && !about.starts_with("7."))
                || OF_EVERY_MAIL.iter().any(|words| lower.contains(words));
            let cause = asked
                .or(about_sender.then_some(MailTroubleCause::Sender))
                .or((about_server && !about_person).then_some(MailTroubleCause::Other));

            return match cause {
                Some(cause) => Refusal::NotTaken { said, cause, lost: false },
                // What a server's rules forbid (5.7), somebody can allow; a mailbox that is not there, nobody.
                None => Refusal::Failed { said, again: error.is_transient() || about.starts_with("7."), trouble: None },
            };
        }

        let cause = asked.unwrap_or(match step {
            Step::Encryption => MailTroubleCause::Encryption,
            Step::SignIn if error.is_permanent() => MailTroubleCause::Key,
            Step::Sender if error.is_permanent() || about_sender => MailTroubleCause::Sender,
            _ => MailTroubleCause::Other,
        });

        Refusal::Server { said, cause, wait: if error.is_permanent() { NEEDS_FIXING } else { MAY_PASS } }
    }

    /// What the server said, without the password: one that does not know the command to sign in may
    /// repeat it, whole or cut.
    fn without_password(&self, words: &str) -> String {
        let Some(password) = self.password.as_deref() else { return words.to_string() };
        let encoded = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        let sent = [encoded(password), encoded(&format!("\0{}\0{password}", self.server.username))];
        let repeats = |word: &str| {
            let word = word.trim_matches(|character: char| !character.is_ascii_alphanumeric() && !"+/=".contains(character));

            sent.iter().any(|sent| word.contains(sent.as_str()) || (word.len() >= 8 && sent.contains(word)))
        };

        words
            .replace(password, "[password]")
            .split_whitespace()
            .map(|word| if repeats(word) { "[password]" } else { word })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// A yes of another kind than `step` asks for answers some other command: the two no longer follow
/// each other, and what became of the mail is not known.
fn expected(answer: &Response, severity: Severity, step: Step) -> Result<(), Refusal> {
    if answer.code().severity == severity {
        return Ok(());
    }

    let said = format!("The mail server did not take the message: {}", answer.code());

    Err(Refusal::NotTaken { said, cause: MailTroubleCause::Other, lost: step == Step::Mail })
}

/// The enhanced status code `words` start with (RFC 3463), without its class: `7.1` for
/// `5.7.1 Relay access denied`.
fn enhanced(words: &str) -> &str {
    match words.split_whitespace().next().and_then(|first| first.split_once('.')) {
        Some(("4" | "5", rest)) => rest,
        _ => "",
    }
}

fn unreachable_server(why: &str) -> Refusal {
    Refusal::Server { said: format!("Could not connect to the mail server: {why}"), cause: MailTroubleCause::Connection, wait: MAY_PASS }
}

/// What it means that `step` got no answer, for the reason `said` gives.
fn no_answer(step: Step, said: String) -> Refusal {
    if step >= Step::Recipient {
        return Refusal::NotTaken { said, cause: MailTroubleCause::Connection, lost: step == Step::Mail };
    }

    Refusal::Server { said, cause: MailTroubleCause::Connection, wait: MAY_PASS }
}

/// What it means that `step` got no answer at all, or none that SMTP knows.
fn broken(step: Step, error: &lettre::transport::smtp::Error, words: &str) -> Refusal {
    let kind = network_fault(error);

    // The TLS library's own refusals: a certificate nobody vouches for or for another name, or an
    // answer without encryption where there has to be one.
    if step < Step::Recipient && (error.is_tls() || kind == Some(io::ErrorKind::InvalidData)) {
        return Refusal::Server {
            said: format!("The connection to the mail server could not be encrypted: {words}"),
            cause: MailTroubleCause::Encryption,
            wait: NEEDS_FIXING,
        };
    }

    if step == Step::SignIn && error.is_client() {
        return Refusal::Server {
            said: "The mail server offers no sign-in with a user name and a password".to_string(),
            cause: MailTroubleCause::Key,
            wait: NEEDS_FIXING,
        };
    }

    let said = match kind {
        Some(io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => NOT_IN_TIME.to_string(),
        // Without encryption its end is an answer that never came whole.
        _ if kind == Some(io::ErrorKind::UnexpectedEof) || words == "incomplete response" => "The mail server closed the connection without an answer".to_string(),
        _ if step == Step::Connection => return unreachable_server(words),
        _ => format!("The connection to the mail server broke: {words}"),
    };

    no_answer(step, said)
}

/// The kind of the network's fault behind `error`, when it is one.
fn network_fault(error: &lettre::transport::smtp::Error) -> Option<io::ErrorKind> {
    let mut source = error.source();

    while let Some(inner) = source {
        if let Some(fault) = inner.downcast_ref::<io::Error>() {
            return Some(fault.kind());
        }

        source = inner.source();
    }

    None
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Read, Write};

    use super::*;

    #[test]
    fn a_line_break_in_a_subject_a_name_or_a_header_adds_no_header_and_no_recipient() {
        let message = Message {
            to: "ola@example.com".to_string(),
            subject: "News\r\nBcc: eve@example.com\r\n\r\nHello".to_string(),
            text: ".\r\nRCPT TO:<eve@example.com>\n".to_string(),
            html: String::new(),
            headers: vec![("List-Unsubscribe".to_string(), "<https://hub.example/>\r\nBcc: eve@example.com".to_string())],
        };
        let (sender, recipient) = (address("hello@hub.dev").unwrap(), address("ola@example.com").unwrap());
        let letter = letter("https://hub.example/", &message, "once", Some("Team\r\nBcc: eve@example.com\r\nHub"), &sender, &recipient);

        // A name with a line break is not even stored; here it makes no mail at all, or a harmless one.
        for letter in letter.iter().chain(&super::letter("https://hub.example/", &message, "once", Some("TeamHub"), &sender, &recipient)) {
            let letter = std::str::from_utf8(letter).unwrap();
            let (head, _) = letter.split_once("\r\n\r\n").unwrap();
            let names: Vec<&str> = head.split("\r\n").filter(|line| !line.starts_with([' ', '\t'])).filter_map(|line| line.split_once(':')).map(|(name, _)| name).collect();
            assert_eq!(names, ["Message-ID", "From", "To", "Subject", "Auto-Submitted", "List-Unsubscribe", "MIME-Version", "Date", "Content-Type"], "{letter}");
            assert!(!head.replace("\r\n", "").contains(['\r', '\n']), "{letter}");
        }

        for hostile in ["ola@example.com>\r\nRCPT TO:<eve@example.com", "ola@example.com> SIZE=1", "@example.com", "ola@", "ola"] {
            assert!(address(hostile).is_none(), "{hostile}");
        }
    }

    #[test]
    fn a_server_that_says_nothing_is_one_that_did_not_answer_in_time() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let error = SmtpConnection::connect(silent.local_addr().unwrap(), Some(Duration::from_millis(50)), &own_name(""), None, None).err().unwrap();

        for step in [Step::Connection, Step::Recipient, Step::Mail] {
            assert_eq!(broken(step, &error, ""), late(step), "{step:?}");
        }
    }

    /// What is said of a talk that got no answer in time at `step`.
    fn late(step: Step) -> Refusal {
        let (said, cause) = ("The mail server did not answer in time".to_string(), MailTroubleCause::Connection);

        match step {
            Step::Recipient | Step::Mail => Refusal::NotTaken { said, cause, lost: step == Step::Mail },
            _ => Refusal::Server { said, cause, wait: MAY_PASS },
        }
    }

    /// A talk of 300 milliseconds, and `longer` for the mail itself, with a server that says each of
    /// `answers` in its turn and then does `last`.
    fn talk(answers: &'static [&'static str], last: impl FnOnce(&mut std::net::TcpStream) + Send + 'static, longer: Duration) -> Talk {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = io::BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);

            for answer in answers {
                stream.write_all(answer.as_bytes()).unwrap();
                let _ = lines.find(|line| !answer.starts_with("354") || line == ".");
            }

            last(&mut stream);
        });

        Talk {
            server: Server { host: "127.0.0.1".to_string(), port, security: SmtpSecurity::None, username: String::new() },
            password: None,
            sender: address("hello@hub.dev").unwrap(),
            recipient: address("ola@example.com").unwrap(),
            letter: b"Subject: Hello\r\n\r\nHello\r\n".to_vec(),
            outbound: Outbound::for_tests(),
            ca: None,
            name: own_name(""),
            end: Instant::now() + Duration::from_millis(300),
            longer,
            reached: Arc::new(Mutex::new(Step::Connection)),
        }
    }

    #[test]
    fn a_talk_is_over_when_its_time_is_and_the_queue_gives_the_last_answer_more() {
        const OK: &str = "250 Ok\r\n";
        const TO_THE_END: &[&str] = &["220 Hello\r\n", OK, OK, OK, "354 Go on\r\n"];
        // A character now and then, each in good time, for longer than anybody should wait.
        let drip = |stream: &mut std::net::TcpStream| (0..500).for_each(|_| {
            let _ = stream.write_all(b"2");
            thread::sleep(Duration::from_millis(10));
        });

        for (answers, step) in [(0, Step::Connection), (2, Step::Sender), (3, Step::Recipient), (5, Step::Mail)] {
            let began = Instant::now();
            assert_eq!(talk(&TO_THE_END[..answers], drip, Duration::ZERO).outcome(), Err(late(step)));
            assert!(began.elapsed() < Duration::from_secs(4), "{step:?}: {:?}", began.elapsed());
        }

        let slow = |stream: &mut std::net::TcpStream| {
            thread::sleep(Duration::from_secs(3));
            let _ = stream.write_all(OK.as_bytes());
        };
        assert_eq!(talk(TO_THE_END, slow, Duration::ZERO).outcome(), Err(late(Step::Mail)), "somebody waits");
        assert_eq!(talk(TO_THE_END, slow, Duration::from_secs(10)).outcome(), Ok(()), "nobody does");

        // The word to go on comes once the time is over: nothing follows it.
        let (tell, hear) = mpsc::channel();
        let late_word = move |stream: &mut std::net::TcpStream| {
            (0..150).for_each(|_| {
                let _ = stream.write_all(b"354-Wait\r\n");
                thread::sleep(Duration::from_millis(10));
            });
            let _ = stream.write_all(b"354 Go on\r\n");
            let mut heard = String::new();
            let _ = stream.read_to_string(&mut heard);
            let _ = tell.send(heard);
        };
        assert_eq!(talk(&TO_THE_END[..4], late_word, Duration::from_secs(10)).outcome(), Err(late(Step::Recipient)));
        assert_eq!(hear.recv().unwrap(), "QUIT\r\n");

        let others: Vec<Arc<()>> = (0..MOST_TALKS).map(|_| TALKS.clone()).collect();
        assert_eq!(talk(TO_THE_END, |_| (), Duration::ZERO).outcome(), Err(late(Step::Connection)), "too many go on");
        drop(others);
    }

    #[test]
    fn the_server_hears_the_host_of_the_instance() {
        for (base_url, name) in [("https://hub.example/", "hub.example"), ("http://localhost:8080", "localhost"), ("http://10.1.2.3:8080", "[10.1.2.3]"), ("", "localhost")] {
            assert_eq!(own_name(base_url).to_string(), name);
        }
    }
}
