//! Alone in its own test binary, because it gives the process (the runner) an
//! `ANTHROPIC_BASE_URL` of its own, which every helper it starts would otherwise be handed.

mod support;

use std::time::Duration;

use hub_desktop_core::model::{ThreadEvent, ThreadState};
use serde_json::json;
use support::cloud::{github, open_headless, PERSON_GITHUB_TOKEN, PERSON_MODEL_KEY};
use support::{Bench, FakeHub};

const RUNNERS_OWN: &str = "https://anthropic-proxy.runner.example";
const ZAI_KEY: &str = "zai-person-key-0000000000000000000000";

/// A run for `provider` asking for `model`, delegated now with the keys the hub holds, carried
/// out until the server has its end too; its id and its thread's events.
async fn carried_out(bench: &Bench, hub: &FakeHub, issue: &str, provider: Option<&str>, model: Option<&str>) -> (i64, Vec<ThreadEvent>) {
    let run_id = hub.delegate_in(issue, "implement", "[fake:environment]", Some("acme/web"));

    {
        let mut state = hub.state();
        let index = state.runs.iter().position(|run| run["id"] == run_id).unwrap();

        if let Some(provider) = provider {
            state.runs[index]["provider"] = json!(provider);
        }

        if let Some(model) = model {
            state.runs[index]["model"] = json!(model);
        }
    }

    for _ in 0..400 {
        bench.desktop.tick(true).await.unwrap();

        let found = bench.desktop.run(move |core| Ok(core.threads()?.into_iter().find(|thread| thread.run_id == Some(run_id)))).await.unwrap();

        if let Some(thread) = found {
            let thread = bench.until_state(thread.id, ThreadState::Done).await;

            for _ in 0..200 {
                if hub.run(run_id)["run"]["state"] == "succeeded" {
                    break;
                }

                bench.desktop.tick(true).await.unwrap();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            return (run_id, bench.desktop.run(move |core| core.thread(thread.id)).await.unwrap().events);
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("run {run_id} never became a thread");
}

fn said(events: &[ThreadEvent], start: &str) -> String {
    events.iter().find(|event| event.text.starts_with(start)).map(|event| event.text.clone()).unwrap_or_default()
}

/// TEAM-36: the runner's own `ANTHROPIC_BASE_URL` (its proxy to Anthropic, say) reaches an
/// Anthropic run as before, from a server that still sends `anthropicApiKey` alone too; a z.ai
/// run is pointed at the address its key came with, never at the runner's.
#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_run_goes_to_its_own_address_and_an_anthropic_run_to_the_runners() {
    std::env::set_var("ANTHROPIC_BASE_URL", RUNNERS_OWN);

    let hub = FakeHub::start().await;
    let host = github("provider-address").await;
    let bench = open_headless("provider-address", &hub, &host, &[("ANTHROPIC_API_KEY", ""), ("RUNNER_GIT_BASE", "http://127.0.0.1:9")], |_| {}).await;

    // A server from before TEAM-34: the Anthropic key alone, under its old name.
    hub.state().person_keys = json!({ "anthropicApiKey": PERSON_MODEL_KEY, "githubToken": PERSON_GITHUB_TOKEN });

    let (_, events) = carried_out(&bench, &hub, "WEB-1", None, None).await;

    assert_eq!(said(&events, "Model key: "), format!("Model key: {} characters, ending in {}", PERSON_MODEL_KEY.len(), &PERSON_MODEL_KEY[PERSON_MODEL_KEY.len() - 8..]));
    assert_eq!(said(&events, "Provider: "), format!("Provider: ANTHROPIC_BASE_URL={RUNNERS_OWN}; model claude-opus-5-5"));

    hub.state().person_keys =
        json!({ "modelKey": { "provider": "zai", "apiKey": ZAI_KEY, "baseUrl": "https://api.z.ai/api/anthropic" }, "githubToken": PERSON_GITHUB_TOKEN });

    // An alias of Claude Code's, in any case, is the provider's default: as the thread's model
    // and behind every alias, never passed on as it is.
    let (run_id, events) = carried_out(&bench, &hub, "WEB-2", Some("zai"), Some("Best")).await;
    let provider = said(&events, "Provider: ");

    assert!(provider.starts_with("Provider: ANTHROPIC_BASE_URL=https://api.z.ai/api/anthropic "), "{provider}");
    assert!(!provider.contains(RUNNERS_OWN), "{provider}");
    assert!(provider.contains("ANTHROPIC_DEFAULT_OPUS_MODEL=glm-5.4 "), "{provider}");
    assert!(provider.ends_with("; model glm-5.4"), "{provider}");
    assert_eq!(said(&events, "Model key: "), "Model key: 0 characters, ending in ");
    // TEAM-99: the server records the model the gateway was asked for, not the alias the run named.
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");
    assert_eq!(hub.run(run_id)["run"]["model"], "glm-5.4", "the server is told the model the run really used");
}
