//! team-hub's own e2e suite (TEAM-24, `docs/e2e-jobs.md` → "Without a suite in the repository"):
//! the files of a suite of its own that tests any app by its address, whatever the repository is
//! written in, or with no repository at all. A runner explores in it when the repository has no
//! suite (or the project has no repository), and verifies the tests made from an exploration in
//! it; the pull request of those tests then brings the suite into the repository, where runners
//! find it as a suite of the repository's own afterwards.
//!
//! Nothing secret is in its files: the app's address comes from `APP_URL` and each test account's
//! login and password from `E2E_USER_<NAME>_USERNAME` and `E2E_USER_<NAME>_PASSWORD`, which the
//! claim of a job hands its runner from the account (TEAM-89), all in the job's environment. The versions are those team-hub's runners install for it, and those its own suite
//! (`e2e/package.json`) is tested with.

use serde::Serialize;

use crate::library_test::LibraryTest;
use crate::scenarios::ts_string;
use crate::settings::account_variable;
use crate::types::{E2eAccount, E2eScenarioFile, E2eSettings};

/// Where the suite goes in a repository unless the project's test settings name a folder.
pub const DEFAULT_FOLDER: &str = "e2e";
/// The packages of the suite, pinned: e2e and its web engine as team-hub's own suite has them, and
/// the AI SDK packages the organization's model is built with (the runner's `MODEL_PACKAGES`).
pub const PACKAGES: [(&str, &str); 6] = [
    ("e2e", "0.26.1"),
    ("@e2e-dev/web", "0.17.2"),
    ("ai", "7.0.186"),
    ("@ai-sdk/anthropic", "4.0.112"),
    ("@ai-sdk/openai-compatible", "3.0.97"),
    ("@ai-sdk/openai", "4.0.126"),
];
/// The variable the suite reads the address of the app from.
pub const APP_URL_VARIABLE: &str = "APP_URL";
/// The address the config falls back to without `APP_URL`, so that it still loads (`e2e list`).
const LOCAL_APP: &str = "http://localhost:3000";
/// Where the setup tests that sign in as the accounts go, inside the suite's folder.
pub const SETUP_FOLDER: &str = "tests/setup";

/// What the runner of an exploration or a `scenarios` job is handed with it: the suite's folder in
/// the repository and its files, for when it finds no suite there, or has no repository to check out.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scaffold {
    pub folder: String,
    pub files: Vec<E2eScenarioFile>,
}

/// The scaffold for a job of project `project_key` with `settings`: the tests made from an
/// exploration go into `tests_folder`, relative to the suite's folder.
pub fn for_job(project_key: &str, settings: &E2eSettings, tests_folder: &str) -> Scaffold {
    Scaffold { folder: folder_of(settings), files: files(project_key, &settings.accounts, tests_folder) }
}

/// The folder of the repository the suite goes into: the project's "Directory of the suite" when
/// one is set (a folder on which the runners then find the suite), else `DEFAULT_FOLDER`. So is a
/// directory the suite cannot go into, one with a part that is hidden or starts with `-` (such as
/// `.` or `.e2e`): runners refuse such a folder for it, and do not look for suites in a hidden one.
pub fn folder_of(settings: &E2eSettings) -> String {
    match settings.directory.trim() {
        directory if directory.is_empty() || directory.split('/').any(|part| part.starts_with(['.', '-'])) => DEFAULT_FOLDER.to_string(),
        directory => directory.to_string(),
    }
}

/// The suite's files, each path relative to its folder: `package.json`, `e2e.config.ts`, a setup
/// test for each of `accounts`, `README.md` and a `.gitignore` of what e2e and npm write there. Its
/// config finds the tests in `tests/` and in `tests_folder` (the folder the tests made from an
/// exploration go into, relative to the suite's).
pub fn files(project_key: &str, accounts: &[E2eAccount], tests_folder: &str) -> Vec<E2eScenarioFile> {
    let mut files = vec![
        E2eScenarioFile { path: "package.json".to_string(), content: package_json(project_key) },
        E2eScenarioFile { path: "e2e.config.ts".to_string(), content: config(accounts, tests_folder) },
    ];

    files.extend(accounts.iter().map(|account| E2eScenarioFile { path: setup_file(&account.name), content: setup(&account.name) }));
    files.push(E2eScenarioFile { path: "README.md".to_string(), content: readme(project_key, accounts) });
    files.push(E2eScenarioFile { path: ".gitignore".to_string(), content: "node_modules/\n.e2e/\n".to_string() });

    files
}

/// The setup test that signs in as the account `name`, relative to the suite's folder.
pub fn setup_file(name: &str) -> String {
    format!("{SETUP_FOLDER}/{name}.setup.e2e.ts")
}

/// The test files the config finds: those in `tests/`, and in the folder the tests made from an
/// exploration go into when that is another one.
fn test_patterns(tests_folder: &str) -> Vec<String> {
    let mut patterns = vec!["tests/**/*.e2e.ts".to_string()];

    match tests_folder.trim_matches('/') {
        "tests" => {}
        inside if inside.starts_with("tests/") => {}
        "" => patterns.push("*.e2e.ts".to_string()),
        other => patterns.push(format!("{other}/**/*.e2e.ts")),
    }

    patterns
}

/// The suite's `package.json`, its fields in the order people write them.
fn package_json(project_key: &str) -> String {
    let text = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    let name: String = project_key.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let dependencies: Vec<String> = PACKAGES.iter().map(|(package, version)| format!("    {}: {}", text(package), text(version))).collect();

    format!(
        "{{\n  \"name\": {},\n  \"private\": true,\n  \"type\": \"module\",\n  \"description\": {},\n  \"scripts\": {{\n    \"e2e\": \"e2e run\",\n    \"explore\": \"e2e explore\"\n  }},\n  \"devDependencies\": {{\n{}\n  }},\n  \"engines\": {{\n    \"node\": \"^22.22.3 || >=24.8.0\"\n  }}\n}}\n",
        text(&format!("{}-e2e", if name.is_empty() { "app" } else { &name })),
        text("End-to-end tests of the app, run with the e2e framework; set up by team-hub (README.md)"),
        dependencies.join(",\n")
    )
}

/// The suite of a scenario's run (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario"): the suite
/// `files` makes for project `project_key`, its config also registering the secrets the scenario's
/// steps name (`test.secrets`, each read from the variable of its name, which the runner fills from
/// the project's secret), and the scenario's test in it. No other secret is registered: a test
/// account's login among them would be redacted inside the sign-in's own params.
///
/// Its config also gives the acting agent the hint about the file chooser (TEAM-88,
/// `file_chooser::FILE_CHOOSER_HINT`) as `agents.default.system`: the instructions of the agent
/// entry, which only the act loop reads (`docs/agents.mdx` of the e2e package: "A judge never sees
/// `system`"; "Keep instructions out of `agentContext`: it reaches the judges too"). The runner's
/// own config keeps the entry and adds the organization's model to it.
pub fn for_scenario_run(project_key: &str, settings: &E2eSettings, test: &LibraryTest) -> Scaffold {
    let mut files = files(project_key, &settings.accounts, "tests");

    for file in &mut files {
        if file.path == "e2e.config.ts" {
            file.content = config_with(&settings.accounts, "tests", &test.secrets, Some(crate::file_chooser::FILE_CHOOSER_HINT));
        }
    }

    files.push(E2eScenarioFile { path: test.file.clone(), content: test.code.clone() });

    Scaffold { folder: folder_of(settings), files }
}

fn config(accounts: &[E2eAccount], tests_folder: &str) -> String {
    config_with(accounts, tests_folder, &[], None)
}

/// `config`, registering `secrets` as e2e secrets when there are any: each `NAME: process.env.NAME`;
/// with `system`, the instructions of the acting agent (`agents.default.system`).
fn config_with(accounts: &[E2eAccount], tests_folder: &str, secrets: &[String], system: Option<&str>) -> String {
    let instructed = match system {
        Some(system) => format!(
            "\x20 // How the acting agent works here: only the act loop reads it, never a judge.\n\x20 agents: {{ default: {{ system: {} }} }},\n",
            ts_string(system)
        ),
        None => String::new(),
    };
    let registered = match secrets.is_empty() {
        true => String::new(),
        false => format!(
            "\x20 // The secrets the steps of the scenario name: the model sees only their names, the reports <secret:NAME>.\n\x20 secrets: {{ {} }},\n",
            secrets.iter().map(|name| format!("{}: process.env.{name}", ts_string(name))).collect::<Vec<_>>().join(", ")
        ),
    };
    let entries: String = accounts
        .iter()
        .map(|account| {
            let (username, password) = variables_of(&account.name);

            format!("  {}: [process.env.{username}, process.env.{password}],\n", ts_string(&account.name))
        })
        .collect();
    let patterns: Vec<String> = test_patterns(tests_folder).iter().map(|pattern| ts_string(pattern)).collect();

    format!(
        "// The e2e suite team-hub set up for this app (README.md beside this file says how to run it).\n\
         // Nothing secret is written here: the address of the app comes from {APP_URL_VARIABLE}, and each test\n\
         // account's login and password from the variables named below, which team-hub's runners fill\n\
         // from the project's test accounts (Project settings → Tests).\n\
         import type {{ E2EConfig }} from 'e2e';\n\
         import {{ web }} from '@e2e-dev/web';\n\
         \n\
         /** Each test account, and the variables that hold its login and password. */\n\
         const accounts: Record<string, [string | undefined, string | undefined]> = {{\n\
         {entries}\
         }};\n\
         \n\
         // An account is declared only with both values, its password at least 6 characters: e2e refuses a\n\
         // config with a password missing or shorter.\n\
         const credentials = Object.fromEntries(\n\
         \x20 Object.entries(accounts).flatMap(([name, [username, password]]) =>\n\
         \x20   username && password && [...password].length >= 6 ? [[name, {{ username, password }}]] : [],\n\
         \x20 ),\n\
         );\n\
         \n\
         export default {{\n\
         \x20 targets: [{{ name: 'chromium', engine: web(), app: {{ url: process.env.{APP_URL_VARIABLE} ?? {} }} }}],\n\
         \x20 tests: [{}],\n\
         \x20 ...(Object.keys(credentials).length === 0 ? {{}} : {{ credentials }}),\n\
         {registered}\
         {instructed}\
         }} satisfies E2EConfig;\n",
        ts_string(LOCAL_APP),
        patterns.join(", "),
    )
}

/// A setup test that signs in as the account `name` and saves its session under that name: a
/// generic sign-in, as an agent step given the account's user name and password (the model sees
/// the password only as a handle, and the runner types it), checked by an assertion before the
/// session is saved (`docs/authentication.mdx` of the e2e package).
fn setup(name: &str) -> String {
    let quoted = ts_string(name);

    format!(
        "// Generated by team-hub: signs in as the test account {quoted} and saves its session, for the tests and\n\
         // explorations that start signed in as it (`session: {quoted}`, `e2e explore --session {name}`).\n\
         // Its user name and password come from e2e.config.ts; the agent types them and never sees the password.\n\
         import {{ credentials, test }} from 'e2e';\n\
         \n\
         test.setup({}, {{ sessions: [{quoted}] }}, async ({{ app, agent, session }}) => {{\n\
         \x20 const account = credentials.user({quoted});\n\
         \n\
         \x20 await app.open();\n\
         \x20 await agent.act('Sign in with the given user name and password', {{ params: {{ username: account.username, password: account.password }} }});\n\
         \x20 await agent.assert('A user is signed in');\n\
         \x20 await session.save({quoted});\n\
         }});\n",
        ts_string(&format!("sign in as {name}"))
    )
}

/// The variables the suite reads the login and the password of the account `name` from: those e2e
/// itself reads a credential from (`settings::account_variable`), and team-hub's runners fill.
fn variables_of(name: &str) -> (String, String) {
    let name = account_variable(name);

    (format!("E2E_USER_{name}_USERNAME"), format!("E2E_USER_{name}_PASSWORD"))
}

fn readme(project_key: &str, accounts: &[E2eAccount]) -> String {
    let variables: String = accounts
        .iter()
        .map(|account| {
            let (username, password) = variables_of(&account.name);

            format!("- `{username}` and `{password}`: the login and password of the test account `{}`\n", account.name)
        })
        .collect();
    let example: String = accounts
        .iter()
        .map(|account| {
            let (username, password) = variables_of(&account.name);

            format!("{username}=… {password}=… ")
        })
        .collect();

    format!(
        "# End-to-end tests\n\
         \n\
         The e2e suite of project {project_key}, set up by team-hub: it tests the app by its address with the\n\
         [e2e framework](https://e2e.com/docs), whatever the app is written in. It needs nothing of the app's own\n\
         code or dependencies, only Node.js 22.22 or newer.\n\
         \n\
         ## Running it\n\
         \n\
         ```\n\
         npm install\n\
         npx e2e-web install chromium\n\
         {APP_URL_VARIABLE}=https://staging.example.com {example}npx e2e run\n\
         ```\n\
         \n\
         The variables it reads:\n\
         \n\
         - `{APP_URL_VARIABLE}`: the address of the app under test ({LOCAL_APP} without it)\n\
         {variables}\
         \n\
         team-hub's runners fill the accounts' variables from the project's test accounts (Project settings → Tests).\n\
         Add `{APP_URL_VARIABLE}` there under Variables as well: they fill it with the app to explore only while the\n\
         suite is team-hub's own, not once it is in the repository.\n\
         \n\
         Tests and explorations take agent steps, which need a model: team-hub's runners add the organization's\n\
         model. To run them elsewhere, set `agents.default.model` in `e2e.config.ts` (https://e2e.com/docs/models).\n\
         \n\
         ## Repro tests\n\
         \n\
         The tests made from the findings of an exploration are tagged `bugbash`: each fails until its finding is\n\
         fixed. Leave them out of the runs that gate merges:\n\
         \n\
         ```\n\
         npx e2e run --exclude-tag bugbash\n\
         ```\n\
         \n\
         ## Exploring\n\
         \n\
         ```\n\
         npx e2e explore 'Explore the checkout like a first-time buyer; stop before paying'\n\
         ```\n\
         \n\
         `--session <account>` starts signed in as a test account: its setup test in `{SETUP_FOLDER}/` signs in first.\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str) -> E2eAccount {
        E2eAccount { name: name.into(), login: format!("{name}@example.test"), has_password: true }
    }

    #[test]
    fn the_suite_is_a_package_with_pinned_versions_a_config_a_setup_test_per_account_and_a_readme() {
        let accounts = [account("admin"), account("team.lead")];
        let files = files("WEB", &accounts, "tests");
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();

        assert_eq!(paths, ["package.json", "e2e.config.ts", "tests/setup/admin.setup.e2e.ts", "tests/setup/team.lead.setup.e2e.ts", "README.md", ".gitignore"]);

        let manifest: serde_json::Value = serde_json::from_str(&files[0].content).unwrap();
        assert!(files[0].content.starts_with("{\n  \"name\": \"web-e2e\",\n  \"private\": true,"), "{}", files[0].content);
        assert_eq!(manifest["name"], "web-e2e");
        assert_eq!(manifest["scripts"], serde_json::json!({ "e2e": "e2e run", "explore": "e2e explore" }));
        assert_eq!(manifest["devDependencies"]["e2e"], "0.26.1");
        assert_eq!(manifest["devDependencies"]["@e2e-dev/web"], "0.17.2");
        // The AI SDK packages the organization's model is built with, OpenAI's own among them (TEAM-115).
        assert_eq!(manifest["devDependencies"]["@ai-sdk/openai"], "4.0.126");
        assert_eq!(manifest["devDependencies"]["@ai-sdk/openai-compatible"], "3.0.97");
        assert_eq!(manifest["devDependencies"].as_object().unwrap().len(), 6);
        assert_eq!(manifest["devDependencies"].as_object().unwrap().len(), PACKAGES.len());

        // The config imports the framework (so runners find it as a suite), reads the address and each
        // account from the environment, from the variables e2e reads a credential from, and declares
        // only the accounts whose values are there. No login is written in it.
        let config = &files[1].content;
        assert!(config.contains("import type { E2EConfig } from 'e2e';"), "{config}");
        assert!(config.contains("app: { url: process.env.APP_URL ?? \"http://localhost:3000\" }"), "{config}");
        assert!(config.contains("  \"admin\": [process.env.E2E_USER_ADMIN_USERNAME, process.env.E2E_USER_ADMIN_PASSWORD],\n"), "{config}");
        assert!(config.contains("  \"team.lead\": [process.env.E2E_USER_TEAM_LEAD_USERNAME, process.env.E2E_USER_TEAM_LEAD_PASSWORD],\n"), "{config}");
        assert!(files.iter().all(|file| !file.content.contains("@example.test")), "no login in the suite's files");
        // e2e refuses a password shorter than 6 characters (code points) as it refuses a missing one.
        assert!(config.contains("username && password && [...password].length >= 6 ? [[name, { username, password }]] : [],"), "{config}");
        assert!(config.contains("tests: [\"tests/**/*.e2e.ts\"],"), "{config}");

        // A setup test per account saves the session of its name.
        let setup = &files[2].content;
        assert!(setup.contains("test.setup(\"sign in as admin\", { sessions: [\"admin\"] }, async ({ app, agent, session }) => {"), "{setup}");
        assert!(setup.contains("const account = credentials.user(\"admin\");"), "{setup}");
        assert!(setup.contains("params: { username: account.username, password: account.password }"), "{setup}");
        assert!(setup.contains("await session.save(\"admin\");"), "{setup}");

        let readme = &files[4].content;
        assert!(readme.contains("npx e2e run --exclude-tag bugbash"), "{readme}");
        assert!(
            readme.contains("APP_URL=https://staging.example.com E2E_USER_ADMIN_USERNAME=… E2E_USER_ADMIN_PASSWORD=… E2E_USER_TEAM_LEAD_USERNAME=… E2E_USER_TEAM_LEAD_PASSWORD=… npx e2e run"),
            "{readme}"
        );
        assert!(readme.contains("`E2E_USER_ADMIN_USERNAME` and `E2E_USER_ADMIN_PASSWORD`: the login and password of the test account `admin`"), "{readme}");
    }

    /// The config of an exploration's and a `scenarios` job's suite, byte for byte as it was before
    /// scenarios ran in it (TEAM-84), with each account read from the variables e2e reads a credential
/// from (TEAM-89): it registers no secret.
    const EXPLORE_CONFIG: &str = r#"// The e2e suite team-hub set up for this app (README.md beside this file says how to run it).
// Nothing secret is written here: the address of the app comes from APP_URL, and each test
// account's login and password from the variables named below, which team-hub's runners fill
// from the project's test accounts (Project settings → Tests).
import type { E2EConfig } from 'e2e';
import { web } from '@e2e-dev/web';

/** Each test account, and the variables that hold its login and password. */
const accounts: Record<string, [string | undefined, string | undefined]> = {
  "admin": [process.env.E2E_USER_ADMIN_USERNAME, process.env.E2E_USER_ADMIN_PASSWORD],
};

// An account is declared only with both values, its password at least 6 characters: e2e refuses a
// config with a password missing or shorter.
const credentials = Object.fromEntries(
  Object.entries(accounts).flatMap(([name, [username, password]]) =>
    username && password && [...password].length >= 6 ? [[name, { username, password }]] : [],
  ),
);

export default {
  targets: [{ name: 'chromium', engine: web(), app: { url: process.env.APP_URL ?? "http://localhost:3000" } }],
  tests: ["tests/**/*.e2e.ts"],
  ...(Object.keys(credentials).length === 0 ? {} : { credentials }),
} satisfies E2EConfig;
"#;

    fn settings_with(accounts: Vec<E2eAccount>) -> E2eSettings {
        E2eSettings {
            repo: None,
            project_repo: None,
            git_ref: "main".into(),
            directory: String::new(),
            install_command: String::new(),
            run_args: String::new(),
            video: crate::types::E2eVideoMode::On,
            trace: crate::types::E2eTraceMode::On,
            env: Default::default(),
            secret_names: Vec::new(),
            timeout_minutes: 30,
            scenario_batch_size: 10,
            app_url: None,
            accounts,
            former_account_secrets: Vec::new(),
            may_need_own_suite: true,
            repo_unreachable: false,
        }
    }

    #[test]
    fn the_suite_of_an_exploration_stays_as_it_was_and_registers_no_secret() {
        let settings = settings_with(vec![account("admin")]);
        let scaffold = for_job("WEB", &settings, "tests");

        assert_eq!(scaffold.files[1].path, "e2e.config.ts");
        assert_eq!(scaffold.files[1].content, EXPLORE_CONFIG);
        assert!(scaffold.files.iter().all(|file| !file.content.contains("secrets:")));
        // The hint about the file chooser (TEAM-88) rides with the goal, never in the sign-in a setup test does.
        assert!(scaffold.files.iter().all(|file| !file.content.contains(crate::file_chooser::FILE_CHOOSER_HINT)));
    }

    #[test]
    fn the_suite_of_a_scenario_run_registers_the_secrets_its_steps_name_and_holds_its_test() {
        let settings = settings_with(vec![account("admin")]);
        let test = LibraryTest { file: crate::library_test::TEST_FILE.into(), code: "test('x', async () => {});\n".into(), secrets: vec!["CARD".into(), "TOKEN".into()], files: Vec::new() };
        let scaffold = for_scenario_run("WEB", &settings, &test);
        let paths: Vec<&str> = scaffold.files.iter().map(|file| file.path.as_str()).collect();

        assert_eq!(scaffold.folder, "e2e");
        assert_eq!(paths, ["package.json", "e2e.config.ts", "tests/setup/admin.setup.e2e.ts", "README.md", ".gitignore", "tests/scenario.e2e.ts"]);
        assert_eq!(scaffold.files[5].content, test.code);

        // The exploration's config with a few lines more: the referenced secrets, read from the
        // environment, and the hint about the file chooser for the acting agent alone (TEAM-88).
        let expected = EXPLORE_CONFIG.replace(
            "  ...(Object.keys(credentials).length === 0 ? {} : { credentials }),\n",
            &format!(
                "  ...(Object.keys(credentials).length === 0 ? {{}} : {{ credentials }}),\n  // The secrets the steps of the scenario name: the model sees only their names, the reports <secret:NAME>.\n  secrets: {{ \"CARD\": process.env.CARD, \"TOKEN\": process.env.TOKEN }},\n  // How the acting agent works here: only the act loop reads it, never a judge.\n  agents: {{ default: {{ system: {} }} }},\n",
                ts_string(crate::file_chooser::FILE_CHOOSER_HINT)
            ),
        );
        assert_eq!(scaffold.files[1].content, expected);
        assert_eq!(scaffold.files[1].content.matches(crate::file_chooser::FILE_CHOOSER_HINT).count(), 1);
        // Not in the scenario's test: `agentContext` would reach the judges too.
        assert!(!scaffold.files[5].content.contains("agentContext"));
        // A test account's login is never registered: it would be redacted inside the sign-in's params.
        assert!(!scaffold.files[1].content.contains("E2E_USER_ADMIN_USERNAME\":"), "{}", scaffold.files[1].content);
    }

    #[test]
    fn without_accounts_the_config_declares_none_and_finds_the_tests_in_the_folder_they_go_into() {
        let files = files("WEB", &[], "regression/cart");
        let config = &files[1].content;

        assert_eq!(files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["package.json", "e2e.config.ts", "README.md", ".gitignore"]);
        assert!(config.contains("const accounts: Record<string, [string | undefined, string | undefined]> = {\n};"), "{config}");
        assert!(config.contains("tests: [\"tests/**/*.e2e.ts\", \"regression/cart/**/*.e2e.ts\"],"), "{config}");
        assert!(super::config(&[], "").contains("tests: [\"tests/**/*.e2e.ts\", \"*.e2e.ts\"],"));
        assert!(super::config(&[], "tests/cart").contains("tests: [\"tests/**/*.e2e.ts\"],"));
    }

    #[test]
    fn the_suite_goes_into_the_folder_the_settings_name_else_e2e() {
        let mut settings = E2eSettings {
            repo: None,
            project_repo: None,
            git_ref: "main".into(),
            directory: String::new(),
            install_command: String::new(),
            run_args: String::new(),
            video: crate::types::E2eVideoMode::On,
            trace: crate::types::E2eTraceMode::On,
            env: Default::default(),
            secret_names: Vec::new(),
            timeout_minutes: 30,
            scenario_batch_size: 10,
            app_url: None,
            accounts: Vec::new(),
            former_account_secrets: Vec::new(),
            may_need_own_suite: true,
            repo_unreachable: false,
        };

        assert_eq!(folder_of(&settings), "e2e");
        settings.directory = "tests/browser".into();
        assert_eq!(folder_of(&settings), "tests/browser");

        // One the runners would refuse for it, or not find a suite in.
        for directory in [".", ".e2e", "-x", "apps/.x", "apps/-x"] {
            settings.directory = directory.into();
            assert_eq!(folder_of(&settings), "e2e", "{directory}");
        }
    }
}
