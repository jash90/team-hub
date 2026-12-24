//! A connection to the server that is lost without a word (the computer slept, a proxy forgot it)
//! brings neither data nor an end. The app has to notice by itself and connect again.

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use hub_desktop_core::model::AppEvent;
use serde_json::json;
use support::{open_with, FakeHub, TempDir, TOKEN};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Stands between the app and the server, and can stop passing on what the live streams open at
/// that moment say, without closing them.
struct Between {
    url: String,
    /// How many live streams were opened.
    streams: Arc<AtomicUsize>,
    /// Streams up to this one are frozen.
    frozen: Arc<AtomicUsize>,
}

impl Between {
    async fn start(hub: &FakeHub) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = hub.url.trim_start_matches("http://").to_string();
        let (streams, frozen) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (opened, stopped) = (Arc::clone(&streams), Arc::clone(&frozen));

        tokio::spawn(async move {
            while let Ok((app, _)) = listener.accept().await {
                tokio::spawn(pass_on(app, server.clone(), Arc::clone(&opened), Arc::clone(&stopped)));
            }
        });

        Self { url, streams, frozen }
    }

    fn freeze_open_streams(&self) {
        self.frozen.store(self.streams.load(Ordering::SeqCst), Ordering::SeqCst);
    }
}

async fn pass_on(mut app: TcpStream, server: String, opened: Arc<AtomicUsize>, frozen: Arc<AtomicUsize>) {
    let Ok(mut server) = TcpStream::connect(server).await else { return };
    let (mut asked, mut said) = ([0u8; 16 * 1024], [0u8; 16 * 1024]);
    let mut stream = None;

    loop {
        tokio::select! {
            read = app.read(&mut asked) => {
                let Ok(count @ 1..) = read else { return };

                if asked[..count].starts_with(b"GET /api/stream") {
                    stream = Some(opened.fetch_add(1, Ordering::SeqCst) + 1);
                }

                if server.write_all(&asked[..count]).await.is_err() {
                    return;
                }
            }
            read = server.read(&mut said) => {
                let Ok(count @ 1..) = read else { return };
                let lost = stream.is_some_and(|number| number <= frozen.load(Ordering::SeqCst));

                if !lost && app.write_all(&said[..count]).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn within(limit: Duration, what: &str, done: impl Fn() -> bool) {
    let waited = tokio::time::timeout(limit, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    assert!(waited.await.is_ok(), "{what} did not happen within {limit:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_stream_that_went_silent_is_opened_again_and_brings_news() {
    let hub = FakeHub::start().await;
    let between = Between::start(&hub).await;
    // The fake server says something every 200 ms.
    let bench = open_with(TempDir::new("lost-stream"), |options| options.stream_silence = Duration::from_secs(1));
    let url = between.url.clone();

    bench.desktop.run(move |core| core.connect(&url, TOKEN)).await.unwrap();
    bench.desktop.start_background();
    within(Duration::from_secs(5), "the first live stream", || between.streams.load(Ordering::SeqCst) == 1).await;

    // Longer than the silence allowed: a stream that only has no news stays open.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(between.streams.load(Ordering::SeqCst), 1, "a quiet stream is not a dead one");

    between.freeze_open_streams();
    within(Duration::from_secs(10), "a second live stream", || between.streams.load(Ordering::SeqCst) == 2).await;

    // Said again until it is heard: the server may not have the new stream yet.
    let heard = Arc::new(AtomicBool::new(false));
    let (mut events, hears) = (bench.desktop.subscribe(), Arc::clone(&heard));

    tokio::spawn(async move {
        while let Ok(event) = events.recv().await {
            if matches!(&event, AppEvent::DataChanged { scope, issue_key } if scope == "issue" && issue_key.as_deref() == Some("WEB-1")) {
                hears.store(true, Ordering::SeqCst);
            }
        }
    });
    within(Duration::from_secs(5), "news on the new stream", || {
        let news = json!({ "id": 1, "kind": "issue.updated", "payload": { "issueKey": "WEB-1" } });
        let _ = hub.state.lock().unwrap().live.send(news.to_string());

        heard.load(Ordering::SeqCst)
    })
    .await;

    bench.desktop.close();
}
