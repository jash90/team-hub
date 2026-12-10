//! A fake Jira with a realistic project of 60 issues, for trying the import by hand:
//!
//! ```text
//! cargo run -p hub-mod-jira --example fake_jira -- 8195 cloud
//! cargo run -p hub-mod-jira --example fake_jira -- 8196 server
//! cargo run -p hub-mod-jira --example fake_jira -- 8195 cloud 0 kanban
//! ```
//!
//! Cloud accepts the e-mail `admin@example.com` with the token `demo-token-1234`; Server
//! accepts `demo-token-1234` as a personal access token (no e-mail).
//! With `kanban` the project is a team-managed one whose board has a backlog and no sprints.
//! The team-hub that imports from it must be allowed to call this machine:
//! `TEAM_HUB_ALLOWED_PRIVATE_HOSTS=127.0.0.1,::1`.

#[path = "../tests/common/fake.rs"]
mod fake;

use base64::Engine;

const EMAIL: &str = "admin@example.com";
const TOKEN: &str = "demo-token-1234";

#[tokio::main]
async fn main() {
    let mut arguments = std::env::args().skip(1);
    let port: u16 = arguments.next().and_then(|port| port.parse().ok()).unwrap_or(8195);
    let cloud = arguments.next().is_none_or(|flavour| flavour != "server");
    let accepts = if cloud {
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{EMAIL}:{TOKEN}")))
    } else {
        format!("Bearer {TOKEN}")
    };
    let mut upstream = fake::demo(cloud, &accepts);

    // Small pages, so an import of 60 issues takes a few of them.
    upstream.page_size = 20;
    upstream.delay = arguments.next().and_then(|delay| delay.parse().ok()).unwrap_or(0);

    if arguments.next().is_some_and(|board| board == "kanban") {
        let waiting = upstream.issues.iter().filter(|issue| issue.status == "Backlog" || issue.status == "To Do").map(|issue| issue.key.clone());

        upstream.backlog = waiting.collect();
        upstream.team_managed = true;
        upstream.backlog_english_only = true;
        upstream.features = vec!["jsw.agility.board".to_string(), "jsw.agility.backlog".to_string()];
        upstream.projects[0].statuses.push(("Rejected".to_string(), "done".to_string()));
        upstream.projects[0].boards[0].columns.push(vec!["Rejected".to_string()]);
    }

    let issues = upstream.issues.len();
    let fake = fake::Fake::serve(upstream, &format!("127.0.0.1:{port}")).await;

    println!("A fake Jira {} with {issues} issues of the project WEB is at {}", if cloud { "Cloud" } else { "Server" }, fake.base_url);
    println!("{}token: {TOKEN}", if cloud { format!("e-mail: {EMAIL}, ") } else { String::new() });

    let _ = tokio::signal::ctrl_c().await;
}
