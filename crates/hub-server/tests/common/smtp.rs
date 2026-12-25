//! Stands in for an SMTP server in tests that send mail.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// The one password the server takes, for whatever user.
pub const PASSWORD: &str = "zażółć hasło 42";

/// The authority that issued the server's certificate, for localhost and smtp.example.com.
pub fn authority() -> PathBuf {
    fixture("smtp-test-authority.pem")
}

pub fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Encryption {
    Never,
    /// Offered with STARTTLS.
    Offered,
    FromTheStart,
}

/// What came with one mail, whether it was taken in the end or not.
#[derive(Clone)]
pub struct Letter {
    pub from: String,
    pub to: String,
    pub user: Option<String>,
    pub encrypted: bool,
    pub raw: String,
}

/// Keeps what it was sent and answers what it is told to.
pub struct Smtp {
    pub letters: Mutex<Vec<Letter>>,
    /// What was said on each connection, the oldest first.
    pub talks: Mutex<Vec<Vec<String>>>,
    encryption: Encryption,
    /// The ways to sign in it offers (`PLAIN LOGIN`), which it then demands; none to ask for nothing.
    sign_in: &'static str,
    answers: Mutex<Vec<(String, String)>>,
}

pub trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

impl Smtp {
    /// A server on a port of its own on this machine.
    pub fn start(encryption: Encryption, sign_in: &'static str) -> (Arc<Self>, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let smtp = Arc::new(Self { letters: Mutex::default(), talks: Mutex::default(), encryption, sign_in, answers: Mutex::default() });
        let it = smtp.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (it, stream) = (it.clone(), stream.unwrap());
                std::thread::spawn(move || it.talk(stream));
            }
        });

        (smtp, port)
    }

    /// The next `command` gets `answer` instead of what the server would say, or no answer at all
    /// but the end of the connection when it is empty. The greeting is `CONNECT`, and what is said
    /// to a whole mail `MESSAGE`.
    pub fn answer(&self, command: &str, answer: &str) {
        self.answers.lock().unwrap().push((command.to_string(), answer.to_string()));
    }

    pub fn count(&self) -> usize {
        self.letters.lock().unwrap().len()
    }

    pub fn last(&self) -> Letter {
        self.letters.lock().unwrap().last().expect("a mail").clone()
    }

    /// What was said on the last connection.
    pub fn last_talk(&self) -> Vec<String> {
        self.talks.lock().unwrap().last().expect("a connection").clone()
    }

    /// Says `usual`, or what the test told it to. Whether it was the usual; none once the connection is over.
    fn say(&self, stream: &mut dyn Stream, command: &str, usual: &str) -> Option<bool> {
        let told = {
            let mut answers = self.answers.lock().unwrap();
            let next = answers.iter().position(|(about, _)| about == command);

            next.map(|index| answers.remove(index).1)
        };
        let answer = told.as_deref().unwrap_or(usual);

        if answer.is_empty() {
            return None;
        }

        stream.write_all(format!("{answer}\r\n").as_bytes()).ok()?;
        stream.flush().ok()?;

        Some(told.is_none())
    }

    fn talk(&self, stream: TcpStream) -> Option<()> {
        let talk = {
            let mut talks = self.talks.lock().unwrap();
            talks.push(Vec::new());
            talks.len() - 1
        };
        let mut encrypted = self.encryption == Encryption::FromTheStart;
        let mut stream: Box<dyn Stream> = if encrypted { encrypt(Box::new(stream)) } else { Box::new(stream) };
        let (mut user, mut from, mut to) = (None, String::new(), String::new());
        self.say(&mut stream, "CONNECT", "220 smtp.example.com ESMTP")?;

        loop {
            let line = read_line(&mut stream)?;
            self.talks.lock().unwrap()[talk].push(line.clone());
            let command = line.split([' ', ':']).next().unwrap_or_default().to_uppercase();
            let signed_in = user.is_some() || self.sign_in.is_empty();

            match command.as_str() {
                "EHLO" => {
                    let mut said = vec!["smtp.example.com".to_string()];

                    if self.encryption == Encryption::Offered && !encrypted {
                        said.push("STARTTLS".to_string());
                    }

                    if !self.sign_in.is_empty() && (encrypted || self.encryption == Encryption::Never) {
                        said.push(format!("AUTH {}", self.sign_in));
                    }

                    said.push("8BITMIME".to_string());
                    let last = said.len() - 1;
                    let said: Vec<String> = said.iter().enumerate().map(|(index, line)| format!("250{}{line}", if index == last { ' ' } else { '-' })).collect();
                    self.say(&mut stream, "EHLO", &said.join("\r\n"))?;
                }
                "STARTTLS" => {
                    if self.say(&mut stream, "STARTTLS", "220 Go ahead")? {
                        stream = encrypt(stream);
                        encrypted = true;
                    }
                }
                "AUTH" => {
                    let (name, password) = if line.starts_with("AUTH LOGIN") {
                        let mut ask = |question: &str| {
                            stream.write_all(format!("334 {}\r\n", base64::engine::general_purpose::STANDARD.encode(question)).as_bytes()).ok()?;

                            read_line(&mut stream).map(|line| decoded(&line))
                        };

                        (ask("Username:")?, ask("Password:")?)
                    } else {
                        let parts = decoded(line.rsplit(' ').next().unwrap());
                        let mut parts = parts.split('\0').skip(1).map(str::to_string);

                        (parts.next()?, parts.next()?)
                    };
                    let usual = if password == PASSWORD { "235 2.7.0 Signed in" } else { "535 5.7.8 Wrong user name or password" };

                    if self.say(&mut stream, "AUTH", usual)? && password == PASSWORD {
                        user = Some(name);
                    }
                }
                "MAIL" if !signed_in => {
                    self.say(&mut stream, "MAIL", "530 5.7.0 Authentication required")?;
                }
                "MAIL" => {
                    from = between_brackets(&line);
                    self.say(&mut stream, "MAIL", "250 2.1.0 Ok")?;
                }
                "RCPT" => {
                    to = between_brackets(&line);
                    self.say(&mut stream, "RCPT", "250 2.1.5 Ok")?;
                }
                "DATA" => {
                    if !self.say(&mut stream, "DATA", "354 End with a dot")? {
                        continue;
                    }

                    let mut raw = String::new();

                    loop {
                        let line = read_line(&mut stream)?;

                        if line == "." {
                            break;
                        }

                        raw.push_str(line.strip_prefix('.').unwrap_or(&line));
                        raw.push_str("\r\n");
                    }

                    self.letters.lock().unwrap().push(Letter { from: from.clone(), to: to.clone(), user: user.clone(), encrypted, raw });
                    self.say(&mut stream, "MESSAGE", "250 2.0.0 Ok: queued")?;
                }
                "QUIT" => {
                    self.say(&mut stream, "QUIT", "221 2.0.0 Bye")?;
                    return None;
                }
                _ => {
                    self.say(&mut stream, &command, "500 5.5.2 Unknown command")?;
                }
            }
        }
    }
}

/// `stream` as a server encrypts it, with the certificate for localhost and smtp.example.com.
pub fn encrypt(stream: Box<dyn Stream>) -> Box<dyn Stream> {
    let certificate = CertificateDer::from_pem_file(fixture("smtp-test-server.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_file(fixture("smtp-test-server-key-not-a-secret.pem")).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();

    Box::new(rustls::StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), stream))
}

/// Byte by byte, so that nothing of the encrypted talk after STARTTLS is taken in with the line.
fn read_line(stream: &mut dyn Stream) -> Option<String> {
    let mut line = Vec::new();

    while !line.ends_with(b"\r\n") {
        let mut byte = [0];

        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }

        line.push(byte[0]);
    }

    line.truncate(line.len() - 2);

    Some(String::from_utf8(line).expect("a line of text"))
}

fn decoded(text: &str) -> String {
    String::from_utf8(base64::engine::general_purpose::STANDARD.decode(text).expect("base64")).expect("text")
}

fn between_brackets(line: &str) -> String {
    line.split_once('<').and_then(|(_, rest)| rest.split_once('>')).expect("an address").0.to_string()
}

impl Letter {
    fn head(&self) -> String {
        self.raw.split_once("\r\n\r\n").expect("a head and a body").0.replace("\r\n ", " ").replace("\r\n\t", "\t")
    }

    /// The names of the headers, as often as they come.
    pub fn header_names(&self) -> Vec<String> {
        self.head().split("\r\n").map(|line| line.split_once(": ").expect("a header").0.to_string()).collect()
    }

    /// A header as its reader sees it: unfolded, its encoded words decoded (RFC 2047).
    pub fn header(&self, name: &str) -> String {
        let head = self.head();
        let value = head.split("\r\n").find_map(|line| line.strip_prefix(&format!("{name}: "))).unwrap_or_else(|| panic!("no {name}: {head}"));
        let mut read = String::new();
        let mut after_encoded = false;

        for word in value.split(' ') {
            let encoded = word.strip_prefix("=?utf-8?b?").and_then(|word| word.strip_suffix("?="));

            // The space between two encoded words is not part of the text.
            if !read.is_empty() && !(after_encoded && encoded.is_some()) {
                read.push(' ');
            }

            read.push_str(&encoded.map_or_else(|| word.to_string(), decoded));
            after_encoded = encoded.is_some();
        }

        read
    }

    /// The text of the part of `kind` (`text/plain`), as its reader sees it.
    pub fn part(&self, kind: &str) -> String {
        let content = self.header("Content-Type");
        let boundary = content.split_once("boundary=\"").and_then(|(_, rest)| rest.split_once('"')).expect("a boundary").0;
        let part = self.raw.split(&format!("--{boundary}")).find(|part| part.contains(&format!("Content-Type: {kind}"))).expect("a part of that kind");
        let (head, body) = part.split_once("\r\n\r\n").expect("a head and a body");
        let body = body.strip_suffix("\r\n").unwrap_or(body);

        if head.contains("Content-Transfer-Encoding: base64") {
            decoded(&body.replace("\r\n", ""))
        } else if head.contains("Content-Transfer-Encoding: quoted-printable") {
            unquoted(&body.replace("=\r\n", ""))
        } else {
            body.to_string()
        }
        .replace("\r\n", "\n")
    }
}

/// Decodes quoted-printable, its soft line ends taken out already.
fn unquoted(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();

    while let Some((first, after)) = rest.split_first() {
        if *first == b'=' {
            bytes.push(u8::from_str_radix(std::str::from_utf8(&after[..2]).unwrap(), 16).unwrap());
            rest = &after[2..];
        } else {
            bytes.push(*first);
            rest = after;
        }
    }

    String::from_utf8(bytes).expect("text")
}
