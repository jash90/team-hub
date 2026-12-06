//! Stands in for Resend in tests that send mail.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

/// Stands in for Resend: keeps what it was sent and answers what it is told to.
#[derive(Default)]
pub struct Resend {
    pub sent: Mutex<Vec<(Vec<String>, Value)>>,
    pub answers: Mutex<Vec<(u16, Value)>>,
}

impl Resend {
    pub fn start() -> (Arc<Self>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let resend = Arc::new(Self::default());
        let it = resend.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = Vec::new();

                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();

                    if line.trim().is_empty() {
                        break;
                    }

                    head.push(line.trim().to_string());
                }

                let length =
                    head.iter().find_map(|line| line.to_lowercase().strip_prefix("content-length: ").map(|n| n.parse().unwrap())).unwrap_or(0);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                it.sent.lock().unwrap().push((head, serde_json::from_slice(&body).unwrap()));

                let mut answers = it.answers.lock().unwrap();
                let (status, answer) = if answers.is_empty() { (200, json!({ "id": "1" })) } else { answers.remove(0) };
                let answer = answer.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });

        (resend, url)
    }

    pub fn answer(&self, status: u16, body: Value) {
        self.answers.lock().unwrap().push((status, body));
    }

    pub fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }

    pub fn last(&self) -> Value {
        self.sent.lock().unwrap().last().unwrap().1.clone()
    }
}
