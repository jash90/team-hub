//! The model providers the `claude-code` helper works with on a runner (TEAM-36), and the
//! variables each one needs in the helper's environment. docs/engines-and-providers.md, "The
//! twelve pairs", has the evidence for every value here: Claude Code reaches z.ai and OpenRouter
//! through their Anthropic Messages endpoints, with the key as a bearer token and the model
//! aliases pointed at the provider's own model ids.
//!
//! What is set is the run's: its key, its address and its model. A runner's own
//! `ANTHROPIC_BASE_URL` reaches only an Anthropic run (it may be the runner's proxy to Anthropic);
//! a z.ai or OpenRouter run is never sent wherever the runner's environment points.

use crate::runs::ModelKey;

pub const ANTHROPIC: &str = "anthropic";
pub const ZAI: &str = "zai";
pub const OPENROUTER: &str = "openrouter";
pub const OPENAI: &str = "openai";

/// The providers the Claude Code helper takes a run for, as a runner announces them with the
/// engine: the pairs docs/engines-and-providers.md marks supported.
pub const CLAUDE_CODE_PROVIDERS: [&str; 3] = [ANTHROPIC, ZAI, OPENROUTER];

/// The providers the Codex helper takes a run for (TEAM-37): OpenAI alone, its key as
/// `policy::CODEX_KEY_VARIABLE`. No other provider's key is ever given to Codex, and no OpenAI
/// key to Claude Code (`claude_code_env`).
pub const CODEX_PROVIDERS: [&str; 1] = [OPENAI];

/// An Anthropic key, as Claude Code reads it ("API key sent as `X-Api-Key` header").
pub const API_KEY_VARIABLE: &str = "ANTHROPIC_API_KEY";
/// A gateway's key, as Claude Code reads it ("Sent as the `Authorization: Bearer` header").
pub const AUTH_TOKEN_VARIABLE: &str = "ANTHROPIC_AUTH_TOKEN";
pub const BASE_URL_VARIABLE: &str = "ANTHROPIC_BASE_URL";
/// What the model aliases resolve to (https://code.claude.com/docs/en/model-config, "Environment
/// variables"), and the model of subagents that name none. Each is set to the run's model, so
/// that no alias, and no background call, reaches the provider as a Claude id it does not serve.
pub const MODEL_VARIABLES: [&str; 5] = [
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
];
/// Off behind a gateway: a thread's few tracker tools gain nothing from being deferred, and a
/// gateway has to forward the deferral fields for it to work (https://code.claude.com/docs/en/mcp).
pub const TOOL_SEARCH_VARIABLE: &str = "ENABLE_TOOL_SEARCH";

/// Claude Code's model aliases (https://code.claude.com/docs/en/model-config, "Model aliases"):
/// the four it resolves through `MODEL_VARIABLES`, and `best`, `default` and `opusplan`, which
/// it resolves to one of those. Each is a run's way of saying "the provider's default".
const ALIASES: [&str; 7] = ["fable", "opus", "sonnet", "haiku", "best", "default", "opusplan"];

/// Every variable `claude_code_env` may set: what a runner hands its helper for a run's
/// provider, beside what it passes on from its own environment.
pub const SET_FOR_A_RUN: [&str; 9] = [
    API_KEY_VARIABLE,
    AUTH_TOKEN_VARIABLE,
    BASE_URL_VARIABLE,
    MODEL_VARIABLES[0],
    MODEL_VARIABLES[1],
    MODEL_VARIABLES[2],
    MODEL_VARIABLES[3],
    MODEL_VARIABLES[4],
    TOOL_SEARCH_VARIABLE,
];

/// The provider's name, as a person reads it.
pub fn name(provider: &str) -> &str {
    match provider {
        ANTHROPIC => "Anthropic",
        ZAI => "Z.AI",
        OPENROUTER => "OpenRouter",
        OPENAI => "OpenAI",
        other => other,
    }
}

/// Where Claude Code reaches a gateway provider when the server says no address: the same
/// addresses the server sends (`AgentEngine::base_url`). https://docs.z.ai/devpack/tool/claude:
/// `"ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic"`;
/// https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration: `https://openrouter.ai/api`,
/// not `…/api/v1` (Claude Code appends `/v1/messages`).
pub fn default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        ZAI => Some("https://api.z.ai/api/anthropic"),
        OPENROUTER => Some("https://openrouter.ai/api"),
        _ => None,
    }
}

/// The model of a run that names none, for a provider other than Anthropic (whose runs take the
/// runner's default model): the server's default for that provider
/// (`modules/agents/src/providers/mod.rs`, `default_model`).
pub fn default_model(provider: &str) -> Option<&'static str> {
    match provider {
        ZAI => Some("glm-5.4"),
        OPENROUTER => Some("anthropic/claude-sonnet-5.5"),
        _ => None,
    }
}

/// The model Claude Code is pointed at for a run of `provider` that asked for `model`: the
/// provider's own id. An alias, or no model, is the provider's default. A model of another vendor
/// is refused, with what to ask for instead: on z.ai a Claude id would reach z.ai as it is, and on
/// OpenRouter only `anthropic/…` models are supported with Claude Code ("only guaranteed to work
/// with the Anthropic first-party provider").
pub fn provider_model(provider: &str, model: &str) -> Result<String, String> {
    let model = model.trim();
    let plain = model.strip_suffix("[1m]").unwrap_or(model).to_ascii_lowercase();
    let Some(default) = default_model(provider) else { return Ok(model.to_string()) };

    if model.is_empty() || ALIASES.contains(&plain.as_str()) {
        return Ok(default.to_string());
    }

    let fits = match provider {
        ZAI => !plain.starts_with("claude") && !plain.contains('/'),
        _ => plain.starts_with("anthropic/") || plain.starts_with("~anthropic/"),
    };

    if fits {
        Ok(model.to_string())
    } else {
        let wanted = if provider == ZAI { "one of its GLM models" } else { "an anthropic/… model" };

        Err(format!(
            "{model} is not a model Claude Code can use on {}: a run there takes {wanted}, such as {default}, or no model.",
            name(provider)
        ))
    }
}

/// An address a key may be sent to: https, or plain http to this machine alone (TEAM-99). The
/// address is parsed as the WHATWG URL Standard has it, as the helper's own runtime reads it, and
/// its host compared, never a prefix of it: `http://localhost:x@evil.example/` names `evil.example`
/// as its host. No user name or password, which only serves to dress one host up as another; no
/// whitespace, control character or backslash, which the parser drops or reads as `/` and a
/// helper's client might not. The address itself goes to the helper as it was given.
fn sendable(url: &str) -> bool {
    let well_formed = !url.is_empty() && !url.chars().any(|character| character.is_whitespace() || character.is_control() || character == '\\');
    let Some(parsed) = url::Url::parse(url).ok().filter(|_| well_formed) else { return false };
    let no_userinfo = parsed.username().is_empty() && parsed.password().is_none();
    let this_machine = match parsed.host() {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(address)) => address == std::net::Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(address)) => address == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    };

    no_userinfo
        && parsed.host().is_some()
        && match parsed.scheme() {
            "https" => true,
            "http" => this_machine,
            _ => false,
        }
}

/// The variables the `claude-code` helper is given for a run whose requester's key is `key`
/// and whose model is `model`. Anthropic: the key as `ANTHROPIC_API_KEY`, and the address the
/// server named if any (else the runner's own, or Anthropic's). Z.AI and OpenRouter: the key as
/// `ANTHROPIC_AUTH_TOKEN` with `ANTHROPIC_API_KEY` empty (OpenRouter: "Explicitly blank out
/// `ANTHROPIC_API_KEY`"), the run's address, every model alias set to the run's model, and tool
/// search off. Err for a provider Claude Code cannot use, an address a key must not go to, or a
/// model of another vendor; the thread then does not start.
pub fn claude_code_env(key: &ModelKey, model: &str) -> Result<Vec<(&'static str, String)>, String> {
    let provider = key.provider.as_str();
    let named = key.base_url.as_deref().map(str::trim).filter(|url| !url.is_empty());

    if !CLAUDE_CODE_PROVIDERS.contains(&provider) {
        return Err(format!("Claude Code does not work with {}; this run needs another engine.", name(provider)));
    }

    if let Some(url) = named.filter(|url| !sendable(url)) {
        return Err(format!("The address given for {} is not one a key may be sent to: {url}", name(provider)));
    }

    if provider == ANTHROPIC {
        let mut env = vec![(API_KEY_VARIABLE, key.api_key.expose().to_string())];

        env.extend(named.map(|url| (BASE_URL_VARIABLE, url.to_string())));

        return Ok(env);
    }

    let address = named.or(default_base_url(provider)).unwrap_or_default();
    let model = provider_model(provider, model)?;
    let mut env = vec![
        (BASE_URL_VARIABLE, address.to_string()),
        (AUTH_TOKEN_VARIABLE, key.api_key.expose().to_string()),
        (API_KEY_VARIABLE, String::new()),
        (TOOL_SEARCH_VARIABLE, "false".to_string()),
    ];

    env.extend(MODEL_VARIABLES.iter().map(|variable| (*variable, model.clone())));

    Ok(env)
}

/// The variables the `codex` helper is given for a run whose requester's key is `key`: the key
/// as `CODEX_API_KEY`, which `codex exec` reads, for an OpenAI key alone. Err for any other
/// provider's key (an Anthropic, Z.AI or OpenRouter key would be sent to OpenAI); the thread then
/// does not start.
pub fn codex_env(key: &ModelKey) -> Result<Vec<(&'static str, String)>, String> {
    if !CODEX_PROVIDERS.contains(&key.provider.as_str()) {
        return Err(format!("Codex works with an OpenAI key alone, and this run came with a key for {}; it needs another engine.", name(&key.provider)));
    }

    Ok(vec![(crate::policy::CODEX_KEY_VARIABLE, key.api_key.expose().to_string())])
}

/// The variable a provider's key is in for the `claude-code` helper.
pub fn key_variable(provider: &str) -> &'static str {
    if provider == ANTHROPIC {
        API_KEY_VARIABLE
    } else {
        AUTH_TOKEN_VARIABLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::Secret;

    fn key(provider: &str, base_url: Option<&str>) -> ModelKey {
        ModelKey { provider: provider.to_string(), api_key: Secret::new(format!("{provider}-key-0123456789")), base_url: base_url.map(String::from) }
    }

    fn value<'a>(env: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
        env.iter().find(|(known, _)| *known == name).map(|(_, value)| value.as_str())
    }

    #[test]
    fn an_anthropic_run_gets_its_key_as_an_api_key_and_nothing_else() {
        let env = claude_code_env(&key(ANTHROPIC, None), "claude-opus-5-5").unwrap();

        assert_eq!(env, vec![(API_KEY_VARIABLE, "anthropic-key-0123456789".to_string())]);

        // An address the server names for Anthropic is the run's; none leaves the runner's own.
        let env = claude_code_env(&key(ANTHROPIC, Some("https://proxy.example/anthropic")), "claude-opus-5-5").unwrap();

        assert_eq!(value(&env, BASE_URL_VARIABLE), Some("https://proxy.example/anthropic"));
    }

    #[test]
    fn a_zai_run_gets_a_bearer_token_its_address_glm_for_every_alias_and_no_tool_search() {
        let env = claude_code_env(&key(ZAI, Some("https://api.z.ai/api/anthropic")), "glm-5.4").unwrap();
        let names: Vec<&str> = env.iter().map(|(name, _)| *name).collect();

        assert_eq!(value(&env, BASE_URL_VARIABLE), Some("https://api.z.ai/api/anthropic"));
        assert_eq!(value(&env, AUTH_TOKEN_VARIABLE), Some("zai-key-0123456789"));
        assert_eq!(value(&env, API_KEY_VARIABLE), Some(""), "the key is never sent as an Anthropic key");
        assert_eq!(value(&env, TOOL_SEARCH_VARIABLE), Some("false"));

        for variable in MODEL_VARIABLES {
            assert_eq!(value(&env, variable), Some("glm-5.4"), "{variable}");
        }

        // Nothing beyond the list a runner documents.
        assert!(names.iter().all(|name| SET_FOR_A_RUN.contains(name)), "{names:?}");
        assert_eq!(names.len(), SET_FOR_A_RUN.len());
    }

    #[test]
    fn a_gateway_run_without_an_address_goes_to_the_providers_own_never_nowhere() {
        let zai = claude_code_env(&key(ZAI, None), "glm-5.4").unwrap();
        let openrouter = claude_code_env(&key(OPENROUTER, Some("  ")), "anthropic/claude-opus-5.5").unwrap();

        assert_eq!(value(&zai, BASE_URL_VARIABLE), Some("https://api.z.ai/api/anthropic"));
        assert_eq!(value(&openrouter, BASE_URL_VARIABLE), Some("https://openrouter.ai/api"));
        assert_eq!(value(&openrouter, AUTH_TOKEN_VARIABLE), Some("openrouter-key-0123456789"));
        assert_eq!(value(&openrouter, MODEL_VARIABLES[3]), Some("anthropic/claude-opus-5.5"));
    }

    #[test]
    fn the_main_model_is_mapped_too_an_alias_or_none_to_the_providers_default() {
        assert_eq!(provider_model(ZAI, "").unwrap(), "glm-5.4");
        assert_eq!(provider_model(ZAI, "sonnet").unwrap(), "glm-5.4");
        assert_eq!(provider_model(ZAI, "opus[1m]").unwrap(), "glm-5.4");
        assert_eq!(provider_model(ZAI, "glm-5.3-flash").unwrap(), "glm-5.3-flash");
        assert_eq!(provider_model(OPENROUTER, "Haiku").unwrap(), "anthropic/claude-sonnet-5.5");
        assert_eq!(provider_model(OPENROUTER, "anthropic/claude-opus-5.5@preset/claude-code").unwrap(), "anthropic/claude-opus-5.5@preset/claude-code");
        assert_eq!(provider_model(ANTHROPIC, "claude-opus-5-5").unwrap(), "claude-opus-5-5");

        // Every alias of a z.ai run is the run's model, never a Claude id.
        let env = claude_code_env(&key(ZAI, None), "fable").unwrap();

        assert!(env.iter().filter(|(name, _)| MODEL_VARIABLES.contains(name)).all(|(_, model)| model == "glm-5.4"), "{env:?}");
    }

    #[test]
    fn every_alias_of_claude_code_is_the_providers_default_never_a_model_id() {
        for alias in ["best", "default", "opusplan", "Best", "OPUSPLAN[1m]"] {
            assert_eq!(provider_model(ZAI, alias).unwrap(), "glm-5.4", "{alias}");
            assert_eq!(provider_model(OPENROUTER, alias).unwrap(), "anthropic/claude-sonnet-5.5", "{alias}");

            let env = claude_code_env(&key(ZAI, None), alias).unwrap();

            for variable in MODEL_VARIABLES {
                assert_eq!(value(&env, variable), Some("glm-5.4"), "{alias}: {variable}");
            }
        }
    }

    #[test]
    fn a_model_of_another_vendor_is_refused_with_what_to_ask_for() {
        let claude_on_zai = provider_model(ZAI, "claude-opus-5-5").unwrap_err();
        let gpt_on_openrouter = claude_code_env(&key(OPENROUTER, None), "openai/gpt-6.2").unwrap_err();

        assert!(claude_on_zai.contains("claude-opus-5-5") && claude_on_zai.contains("Z.AI") && claude_on_zai.contains("glm-5.4"), "{claude_on_zai}");
        assert!(gpt_on_openrouter.contains("anthropic/") && gpt_on_openrouter.contains("OpenRouter"), "{gpt_on_openrouter}");
        assert!(provider_model(OPENROUTER, "claude-opus-5-5").is_err(), "a bare Claude id is not an OpenRouter id");
        assert!(provider_model(ZAI, "z-ai/glm-5.4").is_err());
    }

    #[test]
    fn no_runner_passes_on_a_key_or_a_model_of_its_own_only_its_address_to_anthropic() {
        for name in SET_FOR_A_RUN.iter().filter(|name| **name != BASE_URL_VARIABLE) {
            assert!(!crate::policy::PASSED_TO_A_HEADLESS_HELPER.contains(name), "{name}");
        }
    }

    #[test]
    fn a_key_goes_only_to_https_or_to_this_machine_and_a_provider_claude_code_cannot_use_is_refused() {
        for bad in ["http://api.z.ai/api/anthropic", "ftp://example.com", "https://a b", "http://localhost.evil.example/"] {
            let refused = claude_code_env(&key(ZAI, Some(bad)), "glm-5.4").unwrap_err();

            assert!(refused.contains("not one a key may be sent to"), "{bad}: {refused}");
            assert!(!refused.contains("zai-key"), "the key is not in the message");
        }

        assert!(claude_code_env(&key(ZAI, Some("http://127.0.0.1:4100")), "glm-5.4").is_ok());

        // Not even with an address of its own.
        for given in [None, Some("https://api.openai.com/v1")] {
            let openai = claude_code_env(&key("openai", given), "gpt-6.2").unwrap_err();

            assert!(openai.contains("does not work with OpenAI"), "{openai}");
        }
    }

    /// TEAM-99: the address is parsed and its host compared, so no prefix of it can pass for
    /// this machine while it names another host, and no address carries a user name.
    #[test]
    fn an_address_is_judged_by_its_parsed_host_never_by_a_prefix_and_never_with_a_user_name() {
        for bad in [
            // A user name that looks like this machine, before the host that would get the key.
            "http://localhost@evil.example/",
            "http://localhost:@evil.example/",
            "http://localhost:80@evil.example/",
            "http://localhost:4100@evil.example/api",
            "http://127.0.0.1:4100@evil.example",
            "http://127.0.0.1@evil.example",
            "http://[::1]:4100@evil.example/",
            "http:localhost@evil.example",
            // A user name or password at all, even over https.
            "https://user:secret@api.z.ai/api/anthropic",
            "https://user@openrouter.ai/api",
            "https://:secret@openrouter.ai/api",
            // A host that only starts like this machine's.
            "http://localhost.evil.example/",
            "http://127.0.0.1.evil.example/",
            "http://localhost./",
            // What one parser drops or turns into `/` and another might not.
            "http://localhost\\@evil.example/",
            "http://local\thost/",
            "http://localhost\n.evil.example/",
            // Other schemes, or none, or no host.
            "ws://localhost/",
            "file:///etc/passwd",
            "localhost:4100",
            "//api.z.ai/api/anthropic",
            "https://",
            "http://10.0.0.5/",
            "http://[::2]/",
        ] {
            assert!(!sendable(bad), "{bad}");
            assert!(
                claude_code_env(&key(ZAI, Some(bad)), "glm-5.4").is_err_and(|message| message.contains("not one a key may be sent to")),
                "{bad}"
            );
        }

        for good in [
            "https://api.z.ai/api/anthropic",
            "https://openrouter.ai/api",
            "https://proxy.example:8443/anthropic/",
            "http://localhost",
            "http://localhost/",
            "http://LOCALHOST:1/x",
            "http://127.0.0.1",
            "http://127.0.0.1:4100/api",
            "http://[::1]:4100",
            "http://[::1]/",
        ] {
            assert!(sendable(good), "{good}");

            let env = claude_code_env(&key(ZAI, Some(good)), "glm-5.4").unwrap();

            assert_eq!(value(&env, BASE_URL_VARIABLE), Some(good), "the address goes to the helper as it was given");
        }
    }

    #[test]
    fn codex_gets_an_openai_key_alone_as_codex_api_key_and_never_another_providers() {
        assert_eq!(codex_env(&key(OPENAI, None)).unwrap(), vec![(crate::policy::CODEX_KEY_VARIABLE, "openai-key-0123456789".to_string())]);

        for provider in [ANTHROPIC, ZAI, OPENROUTER] {
            let refused = codex_env(&key(provider, None)).unwrap_err();

            assert!(refused.contains("OpenAI key alone") && refused.contains(name(provider)), "{refused}");
            assert!(!refused.contains("-key-0123456789"), "the key is not in the message");
        }
    }
}
