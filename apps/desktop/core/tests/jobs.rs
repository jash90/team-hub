//! Test jobs (docs/e2e-jobs.md) carried out by the headless core against the fake team-hub:
//! a repository on the stand-in for GitHub whose "e2e" writes a report and a few files, so
//! the whole life of a job runs without a browser.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;

use hub_desktop_core::jobs::JobUser;
use serde_json::{json, Value};
use support::cloud::{github, holds, job_runner, open_headless, GitHost, GITHUB_TOKEN};
use support::{git, group_alive, write, Bench, FakeHub, TOKEN};

const RESULT: &str = "login-signs-in-0123456789abcdef";

/// The suite's `e2e`: writes what the framework would (a report, files under
/// `<output>/results`), prints, and misbehaves on request (`SUITE_MODE`).
const FAKE_E2E: &str = r#"#!/usr/bin/env node
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');

const args = process.argv.slice(2);
const mode = process.env.SUITE_MODE || 'pass';
const flag = (name) => (args.find((arg) => arg.startsWith(`--${name}=`)) || '').split('=')[1];
// An option given as two arguments (`--max-steps 100`).
const option = (name) => (args.includes(`--${name}`) ? args[args.indexOf(`--${name}`) + 1] : undefined);
const output = flag('output') || (args.includes('--output') ? args[args.indexOf('--output') + 1] : '.e2e');
const results = path.join(output, 'results');
const attempt = path.join(results, 'login-signs-in-0123456789abcdef', 'attempt-1');
const probe = (file) => { try { fs.readFileSync(file); return 'read'; } catch (error) { return error.code; } };
const plant = (file) => { try { fs.writeFileSync(file, 'planted'); return 'written'; } catch (error) { return error.code; } };
const owner = (file) => { try { return fs.lstatSync(file).uid; } catch (error) { return error.code; } };

if (args[0] === 'list') {
  // An e2e from before `list` does not know the command.
  if (mode === 'no-list') {
    console.error("error: unknown command 'list'");
    process.exit(1);
  }
  console.error('collecting tests');
  console.error(`listing in ${process.cwd()}`);
  const pair = (target, file = 'tests/login.e2e.ts') => ({ id: `p-${target}`, file, title: 'signs in', titlePath: ['Login', 'signs in'], kind: 'test',
    tags: ['smoke'], source: { file, line: 7, column: 3 }, sessions: [], target, agent: 'default', disposition: 'run' });
  // The test files below `tests/` (the folder its config finds tests in), unless it finds none there.
  const found = mode === 'unlisted' || !fs.existsSync('tests') ? [] : fs.readdirSync('tests').filter((name) => name.endsWith('.e2e.ts')).map((name) => pair('chromium', `tests/${name}`));
  console.log(JSON.stringify({ pairs: [pair('chromium'), pair('webkit'), ...found] }, null, 2));
  process.exit(0);
}

if (args[0] === 'run' && args.includes('--config') && args.some((arg) => arg.endsWith('.e2e.ts'))) {
  // Tests made from an exploration: each regression test passes, each repro test fails on its assertion.
  console.log(`model key ${process.env.TEAM_HUB_MODEL_KEY}`);
  const files = args.slice(1).filter((arg) => arg.endsWith('.e2e.ts'));
  const config = fs.readFileSync(args[args.indexOf('--config') + 1], 'utf8');
  const results = files.flatMap((file) => [...fs.readFileSync(file, 'utf8').matchAll(/^test\(("(?:[^"\\]|\\.)*")/gm)].map((match, index) => {
    const repro = file.includes('.bugbash.');
    return { id: `${index}`.padStart(32, '0'), titlePath: [JSON.parse(match[1])], file, status: repro ? 'failed' : 'passed',
      attempts: [{ index: 0, status: repro ? 'failed' : 'passed', error: repro ? { code: 'ASSERTION_FAILED', message: 'the total stays' } : null }] };
  }));
  fs.mkdirSync(output, { recursive: true });
  fs.writeFileSync(path.join(output, 'report.json'), JSON.stringify({ schemaVersion: 'report-1', run: { id: 'verify-1', status: 'failed', results },
    seen: { args, config, key: process.env.TEAM_HUB_MODEL_KEY ?? null, cwd: process.cwd(),
      // The test files of a scenario's run, as the runner put them into the suite (TEAM-89).
      fixtures: fs.existsSync('fixtures') ? Object.fromEntries(fs.readdirSync('fixtures').map((name) => [name, fs.readFileSync(path.join('fixtures', name), 'utf8')])) : null } }));
  console.log(`${results.length} tests, report written`);
  process.exit(1);
}

console.log(`e2e ${args.join(' ')}`);
console.log(`pid ${process.pid}`);
console.error('a line on standard error');
console.log(`signing in with ${process.env.SUITE_PASSWORD}`);

if (args[0] === 'explore') {
  console.log(`model key ${process.env.TEAM_HUB_MODEL_KEY}`);
  // The requester's Codex sign-in (TEAM-134), whole and its access token alone, as a suite could print them.
  if (process.env.E2E_OAUTH_CREDENTIALS) {
    console.log(`oauth ${process.env.E2E_OAUTH_CREDENTIALS}`);
    console.log(`access ${JSON.parse(process.env.E2E_OAUTH_CREDENTIALS).openai.access}`);
  }
  // What the runner's config prints when the suite's e2e has no e2e/oauth/chatgpt, before it fails to load.
  if (process.env.SUITE_NO_CHATGPT) {
    console.log("[runner] The suite's e2e has no e2e/oauth/chatgpt, which exploring on a Codex sign-in needs");
    console.error("CONFIG_INVALID: Package subpath './oauth/chatgpt' is not defined by \"exports\" in node_modules/e2e/package.json");
    process.exit(1);
  }
  // What the runner's config prints when the suite's own model wins.
  if (process.env.SUITE_OWN_MODEL) console.log("[runner] Model: the suite's own model");
  // The Codex sign-in at its usage limit (TEAM-156): what the runner's config prints with when it resets
  // (none for "silent", which the config could not tell), then e2e's error line. Without a report, unless
  // SUITE_USAGE_LIMIT_REPORT, as when the limit came after the exploration's first steps.
  if (process.env.SUITE_USAGE_LIMIT) {
    if (process.env.SUITE_USAGE_LIMIT !== 'silent') console.log(`[runner] Codex usage limit; resets at ${process.env.SUITE_USAGE_LIMIT}`);
    console.log('               MODEL_PROVIDER_FAILED: model provider failed: The usage limit has been reached');
    if (!process.env.SUITE_USAGE_LIMIT_REPORT) process.exit(1);
  }
  // The desktop app's Claude helper (TEAM-157): its address and token, as a suite could print them, and
  // the model it was started for. On request (SUITE_CLAUDE_LIMIT) the subscription's usage limit as Claude
  // Code meets it, which the helper itself says to the app, then the executor's line; no report unless
  // SUITE_CLAUDE_LIMIT_REPORT.
  if (process.env.TEAM_HUB_CLAUDE_BRIDGE) {
    const bridge = process.env.TEAM_HUB_CLAUDE_BRIDGE;
    const [url, token] = [bridge.slice(0, bridge.lastIndexOf('|')), bridge.slice(bridge.lastIndexOf('|') + 1)];
    const ask = (route, body, as = token) => require('node:child_process').execFileSync(process.execPath, ['-e',
      `fetch(${JSON.stringify(url + route)}, { method: 'POST', headers: { authorization: 'Bearer ' + ${JSON.stringify(as)} }, body: ${JSON.stringify(JSON.stringify(body))} })` +
      `.then((r) => r.text().then((t) => process.stdout.write(r.status + ' ' + t)))`]).toString();
    console.log(`bridge ${bridge}`);
    console.log(`token ${token}`);
    console.log(`helper ${ask('/whoami', {})}`);
    console.log(`helper without the token ${ask('/whoami', {}, 'not-the-token')}`);
    if (process.env.SUITE_CLAUDE_LIMIT) {
      const resetsAt = process.env.SUITE_CLAUDE_LIMIT === 'silent' ? null : Number(process.env.SUITE_CLAUDE_LIMIT);
      ask('/limit', { resetsAt });
      console.log(`[runner] Claude usage limit; resets at ${resetsAt ?? 'unknown'}`);
      // As e2e 0.26 does when the limit comes before the first step: a report of nothing explored.
      if (process.env.SUITE_CLAUDE_LIMIT_EMPTY_REPORT) {
        fs.mkdirSync(output, { recursive: true });
        fs.writeFileSync(path.join(output, 'report.json'), JSON.stringify({ schemaVersion: 'report-1', run: { id: 'run-1', status: 'error', exitCode: 3,
          explore: { goal: args[1], ended: 'aborted', steps: [], findings: [] }, results: [{ id: '0123456789abcdef0123456789abcdef', file: 'explore', status: 'failed', attempts: [] }] } }));
        process.exit(3);
      }
      if (!process.env.SUITE_CLAUDE_LIMIT_REPORT) process.exit(1);
    }
  }
  // What it prints when the suite's agent has an executor of its own and takes no brief (TEAM-29).
  if (process.env.SUITE_OWN_EXECUTOR) console.log("[runner] The suite's agent has an executor of its own, which takes no instructions: it explores without what team-hub knows from earlier explorations");
}

if (mode === 'no-report') {
  console.error('COLLECTION_ERROR: tests/login.e2e.ts does not compile');
  process.exit(3);
}

// An e2e from before `--max-steps` and `--timeout` does not know them.
if (mode === 'no-budgets' && (args.includes('--max-steps') || args.includes('--timeout'))) {
  console.error(`error: unknown option '${args.includes('--max-steps') ? '--max-steps' : '--timeout'}'`);
  process.exit(1);
}

if (mode === 'no-model') {
  console.error("MODEL_UNAVAILABLE: explore runs the built-in agent, which requires a model, and agents.default has none: set model on it to an AI SDK model instance");
  process.exit(1);
}

if (mode === 'slow') {
  // Leaves a child behind on purpose: ending the job has to take it along.
  spawn('sleep', ['600'], { stdio: 'ignore' });
  let count = 0;
  setInterval(() => {
    console.log(`step ${++count}`);
    if (count === 5 && process.env.SUITE_STARTED) fs.writeFileSync(process.env.SUITE_STARTED, '');
  }, 100);
} else {
  fs.mkdirSync(path.join(attempt, 'screenshots'), { recursive: true });
  fs.mkdirSync(path.join(attempt, 'video'), { recursive: true });
  fs.mkdirSync(path.join(attempt, 'downloads'), { recursive: true });
  fs.writeFileSync(path.join(attempt, 'screenshots', '001-failure.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]));
  fs.symlinkSync('/etc/hostname', path.join(attempt, 'downloads', 'link.txt'));
  const config = args.includes('--config') ? fs.readFileSync(args[args.indexOf('--config') + 1], 'utf8') : null;
  fs.writeFileSync(path.join(attempt, 'downloads', 'env.json'), JSON.stringify({
    env: process.env, args, cwd: process.cwd(), uid: process.getuid(), config,
    // What a job's own code can do with the model's packages the runner linked in.
    packages: args[0] === 'explore' ? { read: probe('node_modules/ai/package.json'), linkOwner: owner('node_modules/ai'), planted: plant('node_modules/ai/planted.js') } : null,
    // The config of the suite it runs in, and whether its packages are a link (team-hub's own suite).
    suiteConfig: fs.existsSync('e2e.config.ts') ? fs.readFileSync('e2e.config.ts', 'utf8') : null,
    linkedModules: fs.existsSync('node_modules') && fs.lstatSync('node_modules').isSymbolicLink(),
    owners: { folder: owner('.'), modules: owner('node_modules') },
    probes: Object.fromEntries((process.env.SUITE_PROBE || '').split(',').filter(Boolean).map((file) => [file, probe(file)])),
  }));
  const artifacts = [
    { id: 'a:0', kind: 'screenshot', mediaType: 'image/png', path: 'login-signs-in-0123456789abcdef/attempt-1/screenshots/001-failure.png', size: 7 },
    { id: 'a:1', kind: 'download', mediaType: 'application/json', path: 'login-signs-in-0123456789abcdef/attempt-1/downloads/env.json' },
    { id: 'a:2', kind: 'download', mediaType: 'text/plain', path: 'login-signs-in-0123456789abcdef/attempt-1/downloads/never-written.txt' },
    { id: 'a:3', kind: 'download', mediaType: 'text/plain', path: 'login-signs-in-0123456789abcdef/attempt-1/downloads/link.txt' },
    { id: 'a:4', kind: 'download', mediaType: 'text/plain', path: '../../../../../../../../etc/hostname' },
    { id: 'a:5', kind: 'video', mediaType: 'video/mp4', url: 'https://recordings.example/1', startedAt: '2026-11-13T10:00:00.000Z' },
  ];
  if (flag('video') !== 'off') {
    fs.writeFileSync(path.join(attempt, 'video', 'video.webm'), 'WEBM-BYTES');
    artifacts.push({ id: 'a:6', kind: 'video', mediaType: 'video/webm', path: 'login-signs-in-0123456789abcdef/attempt-1/video/video.webm', startedAt: '2026-11-13T10:00:00.100Z' });
  }
  if (flag('trace') !== 'off') {
    fs.writeFileSync(path.join(results, 'login-signs-in-0123456789abcdef', 'trace.md'), '# signs in\n');
  }
  const explores = args[0] === 'explore';
  const failed = mode === 'fail' || explores;
  // An exploration's one result is under the virtual file `explore`; an issue it found fails it.
  const explore = explores ? { goal: args[1], budgets: { maxSteps: Number(option('max-steps') ?? 8), timeoutMs: Number(option('timeout') ?? 600000) }, ended: 'finished', summary: 'The cart total lags.', steps: [],
    findings: [{ id: 'f1', index: 0, kind: 'issue', severity: 4, title: 'Total does not update', expected: 'a new total', actual: 'the old one', reproduction: ['Open /cart'], reportedAt: '2026-11-13T10:00:01.000Z' }] } : undefined;
  fs.writeFileSync(path.join(output, 'report.json'), JSON.stringify({ schemaVersion: 'report-1', run: {
    id: 'run-1', status: failed ? 'failed' : 'passed', exitCode: failed ? 1 : 0, explore,
    results: [{ id: '0123456789abcdef0123456789abcdef', file: explores ? 'explore' : 'tests/login.e2e.ts', status: failed ? 'failed' : 'passed', attempts: [{ index: 0, artifacts }] }],
  } }));
  console.log('1 test, report written');
  process.exit(failed ? 1 : 0);
}
"#;

/// A suite's config as accounting-app writes it: what makes a folder a suite is that it imports
/// the framework.
const SUITE_CONFIG: &str = "import { web } from '@e2e-dev/web';\nimport type { E2EConfig } from 'e2e';\n\nexport default { targets: [{ name: 'dev', engine: web() }] } satisfies E2EConfig;\n";

const FAKE_E2E_WEB: &str = r#"#!/usr/bin/env node
const fs = require('node:fs');
const path = require('node:path');
const folder = process.env.PLAYWRIGHT_BROWSERS_PATH;
const marker = path.join(folder, 'installs.txt');
fs.mkdirSync(folder, { recursive: true });
fs.appendFileSync(marker, `${process.argv.slice(2).join(' ')}\n`);
fs.appendFileSync(path.join(folder, 'model-key-seen.txt'), `browser install: ${process.env.TEAM_HUB_MODEL_KEY ?? 'none'}\n`);
fs.appendFileSync(path.join(folder, 'oauth-seen.txt'), `browser install: ${process.env.E2E_OAUTH_CREDENTIALS ?? 'none'}\n`);
console.log(`browser ready in ${folder}`);
"#;

/// Makes `npx e2e` and `npx e2e-web` the two scripts above, without asking a registry.
const INSTALL: &str = "set -e\nmkdir -p node_modules/.bin\n[ -n \"$SUITE_WITHOUT_E2E_PACKAGE\" ] || mkdir -p node_modules/e2e\nln -sf ../../tools/e2e.js node_modules/.bin/e2e\nln -sf ../../tools/e2e-web.js node_modules/.bin/e2e-web\n\
     mkdir -p \"$PLAYWRIGHT_BROWSERS_PATH\"\necho \"install: ${TEAM_HUB_MODEL_KEY:-none}\" >> \"$PLAYWRIGHT_BROWSERS_PATH/model-key-seen.txt\"\n\
     echo \"install: ${E2E_OAUTH_CREDENTIALS:-none}\" >> \"$PLAYWRIGHT_BROWSERS_PATH/oauth-seen.txt\"\necho installed\n";

static TOKENS: Once = Once::new();

/// The tests whose jobs run as `nobody` take turns: at its end a job's runner ends whatever that
/// user still runs (`kill -9 -1` as it), which would take the other test's job along.
static AS_NOBODY: std::sync::LazyLock<tokio::sync::Mutex<()>> = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The runner's own secrets, in the test process's environment as they are in a container's; and
/// the fake npm first on its PATH (`fake_npm`), set at the same moment, before any runner starts.
fn tokens_in_the_environment() {
    TOKENS.call_once(|| {
        std::env::set_var("TEAM_HUB_TOKEN", TOKEN);
        std::env::set_var("GITHUB_TOKEN", GITHUB_TOKEN);
        std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-not-for-test-suites");
        fake_npm();
    });
}

fn settings(mode: &str) -> Value {
    json!({
        "repo": "acme/web", "ref": "main", "directory": "e2e", "installCommand": "sh install.sh", "runArgs": "--workers 2",
        "video": "on", "trace": "on", "env": { "SUITE_URL": "http://app.test:8080", "SUITE_MODE": mode }, "secretNames": ["SUITE_PASSWORD"],
        "timeoutMinutes": 30,
    })
}

async fn ready(label: &str, mode: &str) -> (Bench, FakeHub, GitHost) {
    tokens_in_the_environment();

    let hub = FakeHub::start().await;
    let host = github(label).await;
    let seed = host.seed();

    write(&seed, "e2e/package.json", "{ \"name\": \"fake-suite\", \"private\": true, \"devDependencies\": { \"e2e\": \"0.25.0\" } }\n");
    write(&seed, "e2e/e2e.config.ts", SUITE_CONFIG);
    write(&seed, "e2e/install.sh", INSTALL);
    write(&seed, "e2e/tools/e2e.js", FAKE_E2E);
    write(&seed, "e2e/tools/e2e-web.js", FAKE_E2E_WEB);
    // A report that came with the repository: it must not pass for a run's.
    write(&seed, "e2e/.e2e/report.json", "{ \"schemaVersion\": \"report-1\", \"run\": { \"id\": \"stale\" } }\n");
    git(&seed, &["add", "--all"]);
    git(&seed, &["update-index", "--chmod=+x", "e2e/tools/e2e.js", "e2e/tools/e2e-web.js"]);
    git(&seed, &["commit", "-m", "A suite"]);
    git(&seed, &["push", "origin", "HEAD:main"]);
    hub.set_e2e(settings(mode), &[("SUITE_PASSWORD", "hunter2hunter2")]);

    let bench = open_headless(label, &hub, &host, &[], |_| {}).await;

    (bench, hub, host)
}

fn steps(hub: &FakeHub, job: i64) -> Vec<String> {
    let path = format!("/jobs/{job}");

    hub.state()
        .writes
        .iter()
        .filter(|(method, to, body)| method == "PATCH" && *to == path && body["step"].is_string())
        .map(|(_, _, body)| body["step"].as_str().unwrap().to_string())
        .fold(Vec::new(), |mut steps, step| {
            if steps.last() != Some(&step) {
                steps.push(step);
            }

            steps
        })
}

async fn eventually(what: &str, holds: impl Fn() -> bool) {
    for _ in 0..300 {
        if holds() {
            return;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("never: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_is_checked_out_run_and_its_report_and_files_come_back() {
    let (bench, hub, host) = ready("job", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_job(None, Some("tests/login.e2e.ts --grep \"signs in\""), "retain-on-failure", None);

    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert!(!runner.run_next(&mut stopped).await.unwrap(), "nothing else is queued");

    let done = hub.job(job);
    let run_id = done["runId"].as_i64().expect("the report is tied to the job");

    assert_eq!((&done["state"], &done["error"], &done["commit"]), (&json!("succeeded"), &Value::Null, &json!(host.tip("main"))));
    assert_eq!(steps(&hub, job), vec!["cloning", "installing", "running", "uploading"]);
    assert_eq!(done["runnerName"], "Cloud runner");
    // This run's report, not the one that came with the repository.
    assert_eq!(hub.state().e2e.reports[&run_id]["run"]["id"], "run-1");

    // Every file the report names that is on disk, under the path the report names it by,
    // and the trace page; the one never written, the link out of the folder and the path
    // that climbs out of it are left behind.
    let artifacts = hub.artifacts_of(run_id);
    let under = |rest: &str| format!("{RESULT}/{rest}");
    let mut paths: Vec<&str> = artifacts.keys().map(String::as_str).collect();

    paths.sort_unstable();
    assert_eq!(
        paths,
        vec![
            under("attempt-1/downloads/env.json").as_str(),
            under("attempt-1/screenshots/001-failure.png").as_str(),
            under("attempt-1/video/video.webm").as_str(),
            under("trace.md").as_str(),
        ]
    );
    assert_eq!(artifacts[&under("attempt-1/screenshots/001-failure.png")], ("image/png".to_string(), vec![0x89, 0x50, 0x4e, 0x47, 1, 2, 3]));
    assert_eq!(artifacts[&under("attempt-1/video/video.webm")], ("video/webm".to_string(), b"WEBM-BYTES".to_vec()));
    assert_eq!(artifacts[&under("trace.md")], ("text/markdown".to_string(), b"# signs in\n".to_vec()));

    // What the suite's process was given: the settings' variables and secrets, a home in the
    // job's folder, the browsers' folder, CI, and none of the runner's own.
    let seen: Value = serde_json::from_slice(&artifacts[&under("attempt-1/downloads/env.json")].1).unwrap();
    let env = seen["env"].as_object().unwrap();
    let job_folder = bench.data.path().join("jobs").join(job.to_string());

    for (name, value) in [("SUITE_URL", "http://app.test:8080"), ("SUITE_MODE", "pass"), ("SUITE_PASSWORD", "hunter2hunter2"), ("CI", "1")] {
        assert_eq!(env.get(name), Some(&json!(value)), "{name}");
    }

    assert_eq!(env["HOME"], job_folder.join("home").to_str().unwrap());
    assert_eq!(env["PLAYWRIGHT_BROWSERS_PATH"], bench.data.path().join("browsers").to_str().unwrap());
    assert_eq!(seen["cwd"], job_folder.join("src/e2e").to_str().unwrap());

    let given = ["PATH", "HOME", "CI", "PLAYWRIGHT_BROWSERS_PATH", "SUITE_URL", "SUITE_MODE", "SUITE_PASSWORD"];
    let added_by_npx = |name: &str| name.starts_with("npm_") || ["NODE", "INIT_CWD", "COLOR", "EDITOR", "PWD", "_"].contains(&name);
    // macOS gives the first to every process it starts, and its `sh` counts its depth.
    let added_by_macos = |name: &str| cfg!(target_os = "macos") && ["__CF_USER_TEXT_ENCODING", "SHLVL"].contains(&name);

    assert!(
        env.keys().all(|name| given.contains(&name.as_str()) || added_by_npx(name) || added_by_macos(name)),
        "{:?}",
        env.keys().collect::<Vec<_>>()
    );
    assert!(std::env::var("TEAM_HUB_TOKEN").is_ok(), "the runner's own environment has them");
    assert!(
        !seen.to_string().contains(TOKEN) && !seen.to_string().contains(GITHUB_TOKEN) && !seen.to_string().contains("sk-ant-not-for-test-suites")
    );

    // The arguments: the filter as typed, the job's recording modes, then the settings' own.
    assert_eq!(seen["args"], json!(["run", "tests/login.e2e.ts", "--grep", "signs in", "--video=retain-on-failure", "--trace=on", "--workers", "2"]));

    // The log has the runner's steps and what the suite printed on both streams; the secret
    // the suite printed is masked.
    let log = hub.job_log(job);
    let has = |text: &str| log.iter().any(|line| line.contains(text));

    assert!(has("$ sh -c sh install.sh") && has("installed") && has("$ npx --no -- e2e-web install chromium") && has("browser ready in"), "{log:#?}");
    assert!(has("a line on standard error") && has("1 test, report written") && has("4 files sent"), "{log:#?}");
    assert!(has("signing in with ***") && !has("hunter2hunter2"), "{log:#?}");
    assert!(has("never-written.txt is named by the report but is not a file") && has("link.txt is named by the report"), "{log:#?}");

    // The job's folder is gone; the browsers' folder stays for the next job.
    assert!(!job_folder.exists());
    assert_eq!(std::fs::read_to_string(bench.data.path().join("browsers/installs.txt")).unwrap(), "install chromium\n");

    // A second job: video off, another ref spelled as a commit, its own browser.
    let commit = host.tip("main");

    hub.state().e2e.settings["env"]["CHROMIUM_EXECUTABLE"] = json!("/opt/chromium");
    hub.state().e2e.settings["env"]["SUITE_MODE"] = json!("fail");

    let second = hub.queue_job(Some(&commit[..12]), None, "off", None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(second);
    let files = hub.artifacts_of(done["runId"].as_i64().unwrap());

    // The suite's tests failed (exit code 1) and the report still arrived: the job succeeded.
    assert_eq!((&done["state"], &done["commit"]), (&json!("succeeded"), &json!(commit)));
    assert!(!files.contains_key(&under("attempt-1/video/video.webm")) && files.contains_key(&under("trace.md")));
    assert!(hub.job_log(second).iter().any(|line| line.contains("e2e run ended with exit code 1")));
    assert!(!hub.job_log(second).iter().any(|line| line.contains("e2e-web install")), "a suite with its own browser installs none");
    assert_eq!(std::fs::read_to_string(bench.data.path().join("browsers/installs.txt")).unwrap(), "install chromium\n");

    // Neither the clone nor anything else under the data folder holds a token.
    assert_eq!(holds(bench.data.path(), GITHUB_TOKEN), Vec::<PathBuf>::new());
    assert_eq!(std::fs::read_dir(bench.data.path().join("jobs")).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_claim_says_who_asks_and_a_job_sent_to_another_runner_is_left_alone() {
    let (bench, hub, _host) = ready("claim", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let elsewhere = hub.queue_job(None, None, "off", Some("desktop-0000"));

    bench.desktop.tick(true).await.unwrap();
    assert!(!runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(elsewhere)["state"], "queued");

    let claim = hub.state().e2e.claims[0].clone();
    let heartbeat = hub.state().runners[0].clone();

    assert_eq!(claim["runnerId"], heartbeat["runnerId"]);
    assert_eq!((&claim["runnerName"], &claim["interactive"], &claim["pinnedOnly"]), (&json!("Cloud runner"), &json!(false), &json!(false)));
    assert_eq!(claim["version"], hub_desktop_core::VERSION);
    assert!(claim.get("projects").is_none());

    let here = hub.queue_job(None, None, "off", claim["runnerId"].as_str());

    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(here)["state"], "succeeded");

    // A server from before test jobs is asked, answers that it has none, and nothing breaks.
    hub.state().e2e.off = true;
    assert!(runner.run_next(&mut stopped).await.unwrap_err().is_not_found());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_output_reaches_the_log_while_the_suite_runs_and_a_cancel_ends_it_with_everything_it_started() {
    let (bench, hub, _host) = ready("cancel", "slow").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_job(None, None, "on", None);
    let running = tokio::spawn(async move { runner.run_next(&mut stopped).await });

    // Lines arrive in several small batches while the job is still running.
    eventually("ten steps in the log", || hub.job_log(job).iter().filter(|line| line.starts_with("step ")).count() >= 10).await;
    assert_eq!((&hub.job(job)["state"], &hub.job(job)["step"]), (&json!("running"), &json!("running")));
    assert!(
        hub.state().e2e.log_batches.len() >= 3 && hub.state().e2e.log_batches.iter().all(|lines| *lines < 40),
        "{:?}",
        hub.state().e2e.log_batches
    );

    let pid: u32 = hub.job_log(job).iter().find_map(|line| line.strip_prefix("pid ").and_then(|pid| pid.parse().ok())).unwrap();
    let group = std::process::Command::new("ps").args(["-o", "pgid=", "-p", &pid.to_string()]).output().unwrap();
    let group: u32 = String::from_utf8_lossy(&group.stdout).trim().parse().unwrap();

    assert!(group_alive(group));
    hub.cancel_job(job);
    assert!(tokio::time::timeout(Duration::from_secs(10), running).await.unwrap().unwrap().unwrap());

    let done = hub.job(job);

    assert_eq!(done["state"], "cancelled");
    assert!(hub.job_log(job).iter().any(|line| line.starts_with("step ")));
    assert!(done["runId"].is_null());
    assert!(!group_alive(group), "the suite and the sleep it started are gone");
    assert!(!bench.data.path().join("jobs").join(job.to_string()).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_runner_started_during_a_job_leaves_its_folder_alone() {
    let (bench, hub, _host) = ready("second-runner", "slow").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_job(None, None, "on", None);
    let running = tokio::spawn(async move { runner.run_next(&mut stopped).await });
    let (folder, lock) = (bench.data.path().join("jobs").join(job.to_string()), bench.data.path().join("job-locks").join(format!("{job}.lock")));

    eventually("the suite is running", || hub.job_log(job).iter().any(|line| line.starts_with("step "))).await;
    assert!(folder.is_dir() && lock.is_file());

    // Another TeamHub process on the same data folder starts (the app, `hub-dev-server --test-jobs`, `hub tests run --here`).
    let (_second, _stop_second, _stopped_second) = job_runner(&bench, JobUser::Same);

    assert!(folder.is_dir(), "the running job's folder is left alone");
    assert_eq!(hub.job(job)["state"], "running");

    hub.cancel_job(job);
    assert!(tokio::time::timeout(Duration::from_secs(10), running).await.unwrap().unwrap().unwrap());
    assert_eq!(hub.job(job)["state"], "cancelled");
    assert!(!folder.exists() && !lock.exists(), "the job's own process removes both at its end");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_another_process_holds_the_lock_of_fails_and_its_folder_is_left_alone() {
    use hub_desktop_core::jobs::{JobLock, JobLockAttempt};

    let (bench, hub, _host) = ready("held-lock", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_job(None, None, "on", None);
    let folders = hub_desktop_core::headless::Folders::under(bench.data.path());
    let folder = folders.jobs.join(job.to_string());

    // Two servers gave the same job id: the other process is running it in this folder.
    write(&folder, "e2e/kept.txt", "theirs");
    let JobLockAttempt::Taken(theirs) = JobLock::take(&folders.job_locks, &job.to_string()).unwrap() else { panic!("the lock was free") };

    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "failed");
    assert_eq!(hub.job(job)["error"], format!("Job {job} is already running on this computer in another TeamHub process."));
    assert_eq!(std::fs::read_to_string(folder.join("e2e/kept.txt")).unwrap(), "theirs");
    assert!(folders.job_locks.join(format!("{job}.lock")).is_file());

    theirs.release();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_past_its_time_is_stopped_and_one_without_a_report_fails_with_the_reason() {
    let (bench, hub, _host) = ready("timeout", "slow").await;
    let folders = hub_desktop_core::headless::Folders::under(bench.data.path());
    let mut options = hub_desktop_core::jobs::JobOptions::new(folders, JobUser::Same);

    options.log_every = Duration::from_millis(200);
    options.look_every = Duration::from_millis(500);

    let core = std::sync::Arc::clone(bench.desktop.core());
    let (_stop, mut stopped) = tokio::sync::watch::channel(false);
    // Written by the suite itself after a few lines, whatever becomes of them.
    let printed = bench.data.path().join("suite-printed");

    hub.state().e2e.settings["env"]["SUITE_STARTED"] = json!(printed);

    // The limit counts from the start of the job, so on a busy machine the checkout and the
    // install may use it up. Minutes of a tenth of a second (three seconds in all), then longer
    // ones, until the suite was printing when it was stopped. Every one is to be stopped in time.
    for minute in [100, 200, 400, 800, 1600].map(Duration::from_millis) {
        options.minute = minute;

        let runner = hub_desktop_core::jobs::JobRunner::new(std::sync::Arc::clone(&core), options.clone());
        let job = hub.queue_job(None, None, "on", None);
        let started = std::time::Instant::now();

        assert!(runner.run_next(&mut stopped).await.unwrap());

        let (done, took) = (hub.job(job), started.elapsed());

        assert_eq!((&done["state"], &done["error"]), (&json!("failed"), &json!("Stopped after 30 minutes, the project's limit for a job.")));
        assert!(took >= minute * 30 && took < minute * 30 + Duration::from_secs(10), "{took:?}");
        assert!(hub.job_log(job).last().unwrap().contains("Stopped after 30 minutes"));

        if printed.exists() {
            assert!(hub.job_log(job).iter().any(|line| line.starts_with("step ")), "{:?}", hub.job_log(job));
            break;
        }
    }

    assert!(printed.exists(), "the suite was never reached");

    // The next one is to end by itself, however busy the machine is.
    options.minute = Duration::from_secs(60);

    let runner = hub_desktop_core::jobs::JobRunner::new(core, options);

    // No report: the suite's exit code and where the report was looked for.
    hub.state().e2e.settings["env"]["SUITE_MODE"] = json!("no-report");

    let job = hub.queue_job(None, None, "on", None);

    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "failed");
    assert_eq!(hub.job(job)["error"], "The suite left no report at e2e/.e2e/report.json (e2e run ended with exit code 3). Its output is in the log.");
    assert!(hub.job_log(job).iter().any(|line| line.contains("COLLECTION_ERROR")));
    assert!(hub.state().e2e.reports.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_cannot_be_prepared_fails_with_what_went_wrong() {
    let (bench, hub, _host) = ready("unprepared", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let mut failure = async |change: &dyn Fn(&mut Value), reference: Option<&str>| {
        let before = hub.state().e2e.settings.clone();

        change(&mut hub.state().e2e.settings);

        let job = hub.queue_job(reference, None, "off", None);

        assert!(runner.run_next(&mut stopped).await.unwrap());
        hub.state().e2e.settings = before;

        (hub.job(job)["state"].clone(), hub.job(job)["error"].as_str().unwrap().to_string())
    };

    let (state, error) = failure(&|_| {}, Some("no-such-branch")).await;
    assert_eq!(state, "failed");
    assert!(error.starts_with("acme/web could not be checked out at no-such-branch: "), "{error}");

    let (_, error) = failure(&|settings| settings["repo"] = json!("acme/unknown"), None).await;
    assert!(error.starts_with("acme/web could not be checked out") || error.contains("git clone"), "{error}");

    let (_, error) = failure(&|settings| settings["installCommand"] = json!("echo no lockfile >&2; exit 7"), None).await;
    assert_eq!(error, "The install command ended with exit code 7: echo no lockfile >&2; exit 7");

    let (_, error) = failure(&|settings| settings["runArgs"] = json!("--output /tmp/elsewhere"), None).await;
    assert!(error.contains("is not a folder inside the suite"), "{error}");

    // A runner that is root and has no user for jobs runs none, and says what to do.
    let (rootless, _stop, mut stopped) = job_runner(&bench, JobUser::Missing { name: "job".into() });
    let job = hub.queue_job(None, None, "off", None);

    assert!(rootless.run_next(&mut stopped).await.unwrap());
    assert!(hub.job(job)["error"].as_str().unwrap().starts_with("This runner runs as root and has no user \"job\""));
    assert!(!bench.data.path().join("jobs").join(job.to_string()).exists());
}

/// Only where the tests themselves run as root (a container): the job runs as `nobody`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn as_root_a_job_runs_as_another_user_who_cannot_read_the_runners_state_or_clones() {
    let _turn = AS_NOBODY.lock().await;
    let user = JobUser::for_runner("nobody");
    let JobUser::Other { uid, .. } = user.clone() else {
        eprintln!("skipped: not root, or there is no user called nobody ({user:?})");

        return;
    };
    let (bench, hub, _host) = ready("job-user", "pass").await;
    let data = bench.data.path();
    let state_file = data.join("state/desktop.db");
    let clone_file = data.join("repos/acme/web/.git/config");
    let probe = format!("{},{},{}", state_file.display(), clone_file.display(), data.join("state/settings.json").display());

    hub.state().e2e.settings["env"]["SUITE_PROBE"] = json!(probe);

    let (runner, _stop, mut stopped) = job_runner(&bench, user);
    let job = hub.queue_job(None, None, "off", None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);

    assert_eq!(done["state"], "succeeded", "{:#?}", hub.job_log(job));

    let files = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&files[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    assert_eq!(seen["uid"], uid);
    assert!(state_file.exists() && clone_file.exists());
    assert_eq!(
        seen["probes"],
        json!({ state_file.to_str().unwrap(): "EACCES", clone_file.to_str().unwrap(): "EACCES", data.join("state/settings.json").to_str().unwrap(): "EACCES" })
    );
    // The browsers it installed are its own, for the next job.
    assert!(data.join("browsers/installs.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_runner_checks_a_job_out_with_the_requesters_token_or_fails_with_the_reason() {
    use support::cloud::PERSON_GITHUB_TOKEN;

    tokens_in_the_environment();

    let hub = FakeHub::start().await;
    let host = github("shared-job").await;
    let seed = host.seed();

    write(&seed, "e2e/package.json", "{ \"name\": \"fake-suite\", \"private\": true, \"devDependencies\": { \"e2e\": \"0.25.0\" } }\n");
    write(&seed, "e2e/e2e.config.ts", SUITE_CONFIG);
    write(&seed, "e2e/install.sh", INSTALL);
    write(&seed, "e2e/tools/e2e.js", FAKE_E2E);
    write(&seed, "e2e/tools/e2e-web.js", FAKE_E2E_WEB);
    git(&seed, &["add", "--all"]);
    git(&seed, &["update-index", "--chmod=+x", "e2e/tools/e2e.js", "e2e/tools/e2e-web.js"]);
    git(&seed, &["commit", "-m", "A suite"]);
    git(&seed, &["push", "origin", "HEAD:main"]);
    hub.set_e2e(settings("pass"), &[]);
    hub.state().person_keys = json!({ "githubToken": PERSON_GITHUB_TOKEN });

    // Its own address for git leads nowhere: the job is cloned from where the hub says.
    let variables = [("ANTHROPIC_API_KEY", ""), ("RUNNER_GIT_BASE", "http://127.0.0.1:9")];
    let bench = open_headless("shared-job", &hub, &host, &variables, |_| {}).await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_job(None, None, "off", None);

    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "succeeded", "{:#?}", hub.job_log(job));
    let claim = hub.state().e2e.claims[0].clone();

    assert_eq!((&claim["shared"], &claim["interactive"]), (&json!(true), &json!(false)));
    assert_eq!(holds(bench.data.path(), PERSON_GITHUB_TOKEN), Vec::<PathBuf>::new());

    // Another person's token cannot read the repository: their job fails, although the
    // clone the first job made is right there.
    hub.state().person_keys = json!({ "githubToken": "ghp_cannot_read_this_repository_0000000" });

    let denied = hub.queue_job(None, None, "off", None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let error = hub.job(denied)["error"].as_str().unwrap().to_string();

    assert_eq!(hub.job(denied)["state"], "failed");
    assert!(error.contains("The GitHub access TeamHub gave cannot read acme/web") && error.contains("GitHub App"), "{error}");

    // A token that is not an administrator's: the claim is refused, and that is an answer, not a crash.
    hub.state().refuses_shared = true;
    assert!(runner.run_next(&mut stopped).await.unwrap_err().to_string().contains("administrator"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_job_installs_the_suite_lists_its_tests_and_sends_them_not_to_the_log() {
    let (bench, hub, _host) = ready("list", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_list_job("main");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    assert_eq!(ended["state"], "succeeded", "{ended:#}");
    assert_eq!(steps(&hub, job), ["cloning", "installing", "listing", "uploading"]);
    assert!(ended["commit"].is_string(), "the commit it checked out is said before the tests are sent");

    let listed = hub.state().e2e.lists.get(&job).cloned().expect("the tests found");
    assert_eq!(listed["pairs"].as_array().unwrap().len(), 2);
    assert_eq!(listed["pairs"][0]["titlePath"], json!(["Login", "signs in"]));

    let log = hub.job_log(job);
    let has = |text: &str| log.iter().any(|line| line.contains(text));
    assert!(has("$ npx --no -- e2e list --reporter json") && has("collecting tests"), "stderr still reaches the log: {log:#?}");
    assert!(!has("titlePath"), "the listing itself is not the log's: {log:#?}");
    assert!(!has("e2e-web install"), "listing needs no browser: {log:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suite_whose_e2e_cannot_list_fails_the_list_job_with_the_version_it_needs() {
    let (bench, hub, _host) = ready("old-e2e", "no-list").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_list_job("main");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    assert_eq!(ended["state"], "failed");
    assert!(ended["error"].as_str().unwrap().contains("needs e2e 0.23 or newer"), "{ended:#}");
    assert!(hub.state().e2e.lists.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_opens_the_address_it_was_asked_for_toward_its_goal_and_its_report_comes_back() {
    let (bench, hub, _host) = ready("explore", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let goal = "Explore the cart like a first-time buyer; stop before paying";
    // A retry mode records nothing in an exploration, which is one attempt.
    let job = hub.queue_explore_job(goal, "http://127.0.0.1:4173/shop", "on-first-retry");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let run_id = done["runId"].as_i64().expect("the report is tied to the job");

    // An issue found exits 1, and the report still arrived: the job succeeded.
    assert_eq!((&done["state"], &done["error"]), (&json!("succeeded"), &Value::Null));
    assert_eq!(steps(&hub, job), vec!["cloning", "installing", "exploring", "uploading"]);
    assert_eq!(hub.state().e2e.reports[&run_id]["run"]["explore"]["goal"], goal);

    let artifacts = hub.artifacts_of(run_id);
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    // The goal is one argument, before the options; no run arguments; the job's own config.
    assert_eq!(
        seen["args"],
        json!(["explore", goal, "--config", "e2e.team-hub-explore.config.ts", "--output", ".e2e", "--video=on", "--trace=on"])
    );
    // That config is the suite's own, pointed at the job's address and starting no app itself.
    let config = seen["config"].as_str().expect("the config the exploration ran with");
    assert!(config.contains("import config from \"./e2e.config.ts\";"), "{config}");
    assert!(config.contains("const url = \"http://127.0.0.1:4173/shop\";"), "{config}");
    assert!(config.contains("app: { ...first.app, url, command: undefined, readyUrl: undefined }"), "{config}");
    assert_eq!(seen["env"]["SUITE_PASSWORD"], "hunter2hunter2", "the project's secrets, as for a run");

    let log = hub.job_log(job);
    assert!(log.iter().any(|line| line.contains("Exploring http://127.0.0.1:4173/shop")), "{log:#?}");
    assert!(log.iter().any(|line| line.contains("e2e explore ended with exit code 1")), "{log:#?}");
    // The form the test of an exploration that never starts looks for.
    assert!(log.iter().any(|line| line.starts_with("$ npx --no -- e2e explore ")), "{log:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_hands_its_agent_what_earlier_runs_left_as_instructions_and_never_in_the_goal() {
    let (bench, hub, _host) = ready("explore-brief", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let brief = "What team-hub knows about this app.\n\nKnown findings, already reported:\n- Cart total does not update (at /cart)";
    hub.state().e2e.brief = json!(brief);
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    // The goal is the person's alone.
    assert_eq!(seen["args"], json!(["explore", "Explore the cart", "--config", "e2e.team-hub-explore.config.ts", "--output", ".e2e", "--video=on", "--trace=on"]));
    // The brief is in the config, for the instructions of the suite's default agent.
    let config = seen["config"].as_str().expect("the config the exploration ran with");
    assert!(config.contains("import suite from \"./e2e.config.ts\";"), "{config}");
    assert!(config.contains(&format!("const brief = {};", serde_json::to_string(brief).unwrap())), "{config}");
    assert!(config.contains("system: [suiteAgent?.system, brief]"), "{config}");
    assert!(config.contains("const url = \"http://127.0.0.1:4173\";"), "{config}");
    // Handed: the server keeps it for the report.
    assert!(said_brief_dropped(&hub, job).is_empty());
}

/// The bodies of the job's writes that said the suite's agent explored without the brief.
fn said_brief_dropped(hub: &FakeHub, job: i64) -> Vec<Value> {
    let path = format!("/jobs/{job}");

    hub.state().writes.iter().filter(|(method, to, body)| method == "PATCH" && *to == path && body["briefDropped"] == true).map(|(_, _, body)| body.clone()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn when_the_suites_agent_has_an_executor_of_its_own_the_server_hears_that_it_explored_without_the_brief() {
    let (bench, hub, _host) = ready("explore-own-executor", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    hub.state().e2e.brief = json!("What team-hub knows about this app.");
    // The suite's default agent has an executor, so the generated config says it keeps the suite as it is.
    hub.state().e2e.settings["env"]["SUITE_OWN_EXECUTOR"] = json!("1");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    assert_eq!(hub.job(job)["state"], "succeeded");
    // Once e2e said it, with the words after: the step to uploading, before the report is sent.
    let told = said_brief_dropped(&hub, job);
    assert_eq!(told.last().map(|body| body["step"].clone()), Some(json!("uploading")), "{told:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_config_of_an_exploration_is_never_written_through_a_link_the_repository_left_at_its_path() {
    let (bench, hub, host) = ready("explore-link", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    // A file of the runner's, outside the job's folder.
    let target = bench.data.path().join("precious.txt");
    std::fs::write(&target, "keep me").unwrap();

    // The repository puts a link where the runner writes the exploration's config.
    let seed = host.seed();
    std::os::unix::fs::symlink(&target, seed.join("e2e/e2e.team-hub-explore.config.ts")).unwrap();
    // Only the link: adding everything again would take the tools' executable bit away.
    git(&seed, &["add", "e2e/e2e.team-hub-explore.config.ts"]);
    git(&seed, &["commit", "-m", "A link"]);
    git(&seed, &["push", "origin", "HEAD:main"]);

    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");

    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    assert!(seen["config"].as_str().unwrap().contains("const url = \"http://127.0.0.1:4173\";"), "{seen:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_without_a_goal_or_an_address_fails_before_e2e_explore_runs() {
    let (bench, hub, _host) = ready("explore-nothing", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let no_address = hub.queue_explore_job("Explore the app", "", "on");
    let no_goal = hub.queue_explore_job("  ", "http://127.0.0.1:4173", "on");

    for (job, why) in [(no_address, "no address of an app to explore"), (no_goal, "no goal")] {
        assert!(runner.run_next(&mut stopped).await.unwrap());

        let ended = hub.job(job);
        assert_eq!(ended["state"], "failed");
        assert!(ended["error"].as_str().unwrap().contains(why), "{ended:#}");
        assert!(ended["runId"].is_null());
        assert_eq!(steps(&hub, job), ["cloning", "installing", "exploring"]);
        assert!(!hub.job_log(job).iter().any(|line| line.starts_with("$ npx --no -- e2e explore")), "{:?}", hub.job_log(job));
    }
}

const REGRESSION: &str = "// Generated by team-hub.\nimport { test } from 'e2e';\n\ntest(\"Cart quantities\", { tags: [\"exploration\"] }, async ({ app, agent }) => {\n  await app.open();\n  await agent.act(\"Change the quantities\");\n});\n";
const REPRO: &str = "// Generated by team-hub.\nimport { test } from 'e2e';\n\ntest(\"Cart total does not \\\"update\\\"\", { tags: [\"bugbash\", \"exploration\"] }, async ({ app, agent }) => {\n  await app.open(\"/cart\");\n  await agent.assert(\"The total follows\");\n});\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_scenarios_job_writes_its_tests_into_the_suite_verifies_them_once_and_sends_the_report() {
    let (bench, hub, _host) = ready("scenarios", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_scenarios_job(&[("tests/exploration-15.e2e.ts", REGRESSION), ("tests/exploration-15.bugbash.e2e.ts", REPRO)]);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!((&done["state"], &done["error"]), (&json!("succeeded"), &Value::Null), "{done:#}");
    assert_eq!(steps(&hub, job), vec!["cloning", "installing", "verifying", "uploading"]);

    // The report went to the job, with the suite's folder; nothing became a run of the project.
    let (suite, report) = hub.state().e2e.scenario_reports[&job].clone();
    assert_eq!(suite, "e2e");
    assert!(hub.state().e2e.reports.is_empty());
    let titles: Vec<&str> = report["run"]["results"].as_array().unwrap().iter().map(|result| result["titlePath"][0].as_str().unwrap()).collect();
    assert_eq!(titles, ["Cart quantities", "Cart total does not \"update\""]);

    // Their files alone, once, with the config that keeps the suite's own and adds the organization's model.
    let seen = &report["seen"];
    assert_eq!(
        seen["args"],
        json!(["run", "tests/exploration-15.e2e.ts", "tests/exploration-15.bugbash.e2e.ts", "--config", "e2e.team-hub-scenarios.config.ts", "--output", ".e2e", "--retries", "0", "--video=off", "--trace=off"])
    );
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("import config from \"./e2e.config.ts\";") && !config.contains("targets"), "{config}");

    let log = hub.job_log(job);
    assert!(log.iter().any(|line| line == "$ npx --no -- e2e list --reporter json"), "{log:#?}");
    assert!(log.iter().any(|line| line.contains("2 verified, 0 left out")), "{log:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenarios_job_takes_the_organizations_model_with_its_key_in_the_run_of_its_tests_alone() {
    let (bench, hub, _host) = ready("scenarios-model", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    organization_model(&hub, &bench, "messages");
    let job = hub.queue_scenarios_job(&[("tests/exploration-15.e2e.ts", REGRESSION)]);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    assert_eq!(hub.job(job)["state"], "succeeded", "{:#}", hub.job(job));
    let (_, report) = hub.state().e2e.scenario_reports[&job].clone();
    let seen = &report["seen"];
    // The model is built in the config, from the key in the environment of that e2e run alone.
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("createAnthropic({ apiKey: process.env.TEAM_HUB_MODEL_KEY, baseURL: \"http://127.0.0.1:4010/v1\" })(\"claude-sonnet-5-5\")"), "{config}");
    assert!(!config.contains("sk-org-model-key-0001"), "the key is in no file: {config}");
    assert_eq!(seen["key"], "sk-org-model-key-0001");
    let browsers = hub_desktop_core::headless::Folders::under(bench.data.path()).browsers;
    assert_eq!(std::fs::read_to_string(browsers.join("model-key-seen.txt")).unwrap(), "install: none\nbrowser install: none\n");

    // The log never shows the key.
    let log = hub.job_log(job);
    assert!(log.iter().any(|line| line == "model key ***"), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains("sk-org-model-key-0001")), "{log:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenarios_job_whose_files_the_suites_config_does_not_find_fails_with_why_before_running_them() {
    let (bench, hub, _host) = ready("scenarios-unlisted", "unlisted").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_scenarios_job(&[("tests/exploration-15.e2e.ts", REGRESSION)]);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    assert_eq!(ended["state"], "failed");
    assert!(ended["error"].as_str().unwrap().contains("do not include tests/exploration-15.e2e.ts"), "{ended:#}");
    assert!(!hub.job_log(job).iter().any(|line| line.starts_with("$ npx --no -- e2e run")), "{:?}", hub.job_log(job));
    assert!(hub.state().e2e.scenario_reports.is_empty());
}

/// The organization's model as a claim hands it (TEAM-27), and the runner's folder of the model's
/// packages filled as an install would, so that no registry is asked: as loose as npm could leave
/// them, put in place by the runner's own code, which makes them the runner's alone.
fn organization_model(hub: &FakeHub, bench: &Bench, wire: &str) {
    let versions = hub_desktop_core::headless::Folders::under(bench.data.path()).model_packages;
    let (installing, packages) = (versions.join(".installing-fixture"), hub_desktop_core::jobs::model_packages_folder(&versions));
    for (name, _) in hub_desktop_core::jobs::MODEL_PACKAGES {
        write(&installing.join("node_modules").join(name), "package.json", "{}");
    }
    loosen(&versions);
    hub_desktop_core::jobs::put_model_packages_in_place(&installing, &packages, "installed").unwrap();

    handed_model(hub, wire);
}

/// The organization's model as a claim hands it, with nothing installed for it yet: Anthropic's for
/// "messages", OpenAI's for "openai" (which the server sends as "chat"), OpenRouter's for "chat".
fn handed_model(hub: &FakeHub, wire: &str) {
    hub.state().e2e.model = match wire {
        "messages" => json!({ "provider": "anthropic", "providerName": "Anthropic", "wire": "messages", "apiUrl": "http://127.0.0.1:4010",
                              "model": "claude-sonnet-5-5", "apiKey": "sk-org-model-key-0001" }),
        "openai" => json!({ "provider": "openai", "providerName": "OpenAI", "wire": "chat", "apiUrl": "http://127.0.0.1:4010/v1/", "model": "gpt-6.2-sol",
                            "apiKey": "sk-org-model-key-0001", "systemRole": "developer", "maxTokensField": "max_completion_tokens" }),
        _ => json!({ "provider": "openrouter", "providerName": "OpenRouter", "wire": "chat", "apiUrl": "http://127.0.0.1:4010/api/v1", "model": "openai/gpt-6.2-sol",
                     "apiKey": "sk-org-model-key-0001", "systemRole": "system", "maxTokensField": "max_tokens" }),
    };
}

/// Everything below `path` writable and readable by everybody.
fn loosen(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = if path.is_dir() { 0o777 } else { 0o666 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();

        if path.is_dir() {
            std::fs::read_dir(path).unwrap().for_each(|entry| loosen(&entry.unwrap().path()));
        }
    }
}

/// The bodies of the job's writes that said the suite's own model ran instead of the organization's.
fn said_suite_model(hub: &FakeHub, job: i64) -> Vec<Value> {
    let path = format!("/jobs/{job}");

    hub.state().writes.iter().filter(|(method, to, body)| method == "PATCH" && *to == path && body["suiteModel"] == true).map(|(_, _, body)| body.clone()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_takes_the_organizations_model_with_its_key_in_the_explore_command_alone() {
    let (bench, hub, _host) = ready("explore-model", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    organization_model(&hub, &bench, "messages");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    {
        let mut state = hub.state();
        let index = state.e2e.jobs.iter().position(|queued| queued["id"] == job).unwrap();
        state.e2e.jobs[index]["session"] = json!("admin");
    }

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    // Signed in as the session the job names.
    assert_eq!(
        seen["args"],
        json!(["explore", "Explore the cart", "--config", "e2e.team-hub-explore.config.ts", "--output", ".e2e", "--session", "admin", "--video=on", "--trace=on"])
    );
    // The model is built in the config, from the key in the environment of e2e explore.
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("createAnthropic({ apiKey: process.env.TEAM_HUB_MODEL_KEY, baseURL: \"http://127.0.0.1:4010/v1\" })(\"claude-sonnet-5-5\")"), "{config}");
    assert!(!config.contains("sk-org-model-key-0001"), "the key is in no file: {config}");
    assert_eq!(seen["env"]["TEAM_HUB_MODEL_KEY"], "sk-org-model-key-0001");

    // Not in the install command's environment, nor the browser's install.
    let browsers = hub_desktop_core::headless::Folders::under(bench.data.path()).browsers;
    let seen_elsewhere = std::fs::read_to_string(browsers.join("model-key-seen.txt")).unwrap();
    assert_eq!(seen_elsewhere, "install: none\nbrowser install: none\n");

    // The packages the suite lacks are linked into its node_modules for the job; the log names
    // them, and never shows the key.
    let log = hub.job_log(job);
    assert!(log.iter().any(|line| line.contains("Added ai, @ai-sdk/anthropic for the organization's model")), "{log:#?}");
    assert!(log.iter().any(|line| line == "model key ***"), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains("sk-org-model-key-0001")), "{log:#?}");
    assert!(said_suite_model(&hub, job).is_empty());
}

/// Queues an exploration with the steps and the time limit given (TEAM-133).
fn queue_budgeted_exploration(hub: &FakeHub, max_steps: Option<i64>, timeout_ms: Option<i64>) -> i64 {
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    let mut state = hub.state();
    let index = state.e2e.jobs.iter().position(|queued| queued["id"] == job).unwrap();

    state.e2e.jobs[index]["maxSteps"] = json!(max_steps);
    state.e2e.jobs[index]["timeoutMs"] = json!(timeout_ms);

    job
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_passes_the_steps_and_the_time_limit_it_names_to_e2e_explore() {
    let (bench, hub, _host) = ready("explore-budgets", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = queue_budgeted_exploration(&hub, Some(100), Some(7_200_000));

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let run_id = done["runId"].as_i64().unwrap();
    let artifacts = hub.artifacts_of(run_id);
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    // After the options of every exploration, as two arguments each.
    assert_eq!(
        seen["args"],
        json!([
            "explore", "Explore the cart", "--config", "e2e.team-hub-explore.config.ts", "--output", ".e2e", "--video=on", "--trace=on",
            "--max-steps", "100", "--timeout", "7200000"
        ])
    );
    // e2e reports the budgets it explored with.
    assert_eq!(hub.state().e2e.reports[&run_id]["run"]["explore"]["budgets"], json!({ "maxSteps": 100, "timeoutMs": 7_200_000 }));

    // Without them, the command line is as before TEAM-133.
    let plain = queue_budgeted_exploration(&hub, None, None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let done = hub.job(plain);
    let run_id = done["runId"].as_i64().unwrap();
    let seen: Value = serde_json::from_slice(&hub.artifacts_of(run_id)[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    assert_eq!(
        seen["args"],
        json!(["explore", "Explore the cart", "--config", "e2e.team-hub-explore.config.ts", "--output", ".e2e", "--video=on", "--trace=on"])
    );
    assert_eq!(hub.state().e2e.reports[&run_id]["run"]["explore"]["budgets"], json!({ "maxSteps": 8, "timeoutMs": 600_000 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_with_budgets_in_a_suite_whose_e2e_does_not_know_them_fails_saying_so() {
    let (bench, hub, _host) = ready("explore-no-budgets", "no-budgets").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = queue_budgeted_exploration(&hub, Some(20), None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "failed");
    assert_eq!(
        done["error"],
        "The exploration left no report at e2e/.e2e/report.json (e2e explore ended with exit code 1). Its output is in the log; exploring with steps or a time limit needs an e2e in the suite whose explore command takes --max-steps and --timeout."
    );
    assert!(hub.job_log(job).iter().any(|line| line == "error: unknown option '--max-steps'"), "{:#?}", hub.job_log(job));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_whose_time_limit_is_past_the_projects_limit_is_stopped_at_its_own_and_says_so() {
    let (bench, hub, _host) = ready("explore-past-limit", "slow").await;
    let folders = hub_desktop_core::headless::Folders::under(bench.data.path());
    let mut options = hub_desktop_core::jobs::JobOptions::new(folders, JobUser::Same);

    options.log_every = Duration::from_millis(200);
    options.look_every = Duration::from_millis(500);
    // The project's limit is 30 minutes of 20 ms; the exploration's 120 minutes and the margin of 15
    // are 135 of them.
    options.minute = Duration::from_millis(20);

    let runner = hub_desktop_core::jobs::JobRunner::new(std::sync::Arc::clone(bench.desktop.core()), options.clone());
    let (_stop, mut stopped) = tokio::sync::watch::channel(false);
    let job = queue_budgeted_exploration(&hub, None, Some(7_200_000));
    let started = std::time::Instant::now();

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let (done, took) = (hub.job(job), started.elapsed());

    assert_eq!(
        (&done["state"], &done["error"]),
        (&json!("failed"), &json!("Stopped after 135 minutes, the exploration's time limit of 120 minutes plus 15 for cloning, installing and uploading."))
    );
    assert!(took >= options.minute * 135 && took < options.minute * 135 + Duration::from_secs(10), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn when_the_config_says_the_suite_brings_its_own_model_the_server_hears_it() {
    let (bench, hub, _host) = ready("explore-own-model", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    organization_model(&hub, &bench, "messages");
    // The suite's config has a model of its own, so the generated config says so.
    hub.state().e2e.settings["env"]["SUITE_OWN_MODEL"] = json!("1");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    assert_eq!(hub.job(job)["state"], "succeeded");
    // Once e2e said it, with the words after: the step to uploading at the latest.
    let told = said_suite_model(&hub, job);
    assert_eq!(told.last().map(|body| body["step"].clone()), Some(json!("uploading")), "{told:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_with_a_chat_model_builds_it_for_the_providers_request() {
    let (bench, hub, _host) = ready("explore-chat", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    organization_model(&hub, &bench, "chat");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    let config = seen["config"].as_str().unwrap();

    assert!(config.contains("await import(\"@ai-sdk/openai-compatible\")") && config.contains("provider.chatModel(\"openai/gpt-6.2-sol\")"), "{config}");
    assert!(config.contains("baseURL: \"http://127.0.0.1:4010/api/v1\"") && !config.contains("transformRequestBody"), "{config}");
    assert!(!config.contains("@ai-sdk/openai\"") && !config.contains("providerOptions"), "{config}");
    assert!(hub.job_log(job).iter().any(|line| line.contains("Added ai, @ai-sdk/openai-compatible for the organization's model")), "{:#?}", hub.job_log(job));
}

/// TEAM-115: OpenAI refuses function tools beside a reasoning effort on Chat Completions, so its model
/// is built for the Responses API with its own package, though the server still says "chat".
#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_with_openais_model_builds_it_for_the_responses_api() {
    let (bench, hub, _host) = ready("explore-openai", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    organization_model(&hub, &bench, "openai");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    let config = seen["config"].as_str().unwrap();

    assert!(config.contains("await import(\"@ai-sdk/openai\")"), "{config}");
    assert!(config.contains("createOpenAI({ apiKey: process.env.TEAM_HUB_MODEL_KEY, baseURL: \"http://127.0.0.1:4010/v1\" })"), "{config}");
    assert!(config.contains("provider.responses(\"gpt-6.2-sol\")") && config.contains("openai: { store: false, ...own?.providerOptions?.openai }"), "{config}");
    assert!(!config.contains("openai-compatible") && !config.contains("chatModel") && !config.contains("max_completion_tokens"), "{config}");
    assert!(!config.contains("sk-org-model-key-0001"), "the key is in no file: {config}");
    assert!(hub.job_log(job).iter().any(|line| line.contains("Added ai, @ai-sdk/openai for the organization's model")), "{:#?}", hub.job_log(job));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_organizations_model_an_exploration_leaves_it_to_the_suite_and_quotes_e2e_when_none_is_there() {
    let (bench, hub, _host) = ready("explore-no-model", "no-model").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    let error = ended["error"].as_str().unwrap();
    assert_eq!(ended["state"], "failed");
    // e2e's own line, not a guess at why.
    assert!(error.ends_with("(e2e explore ended with exit code 1): MODEL_UNAVAILABLE: explore runs the built-in agent, which requires a model, and agents.default has none: set model on it to an AI SDK model instance"), "{error}");
    assert!(!error.contains("explore command"), "{error}");
    let log = hub.job_log(job);
    assert!(log.iter().any(|line| line.contains("Model: the suite's own model (team-hub handed no model key of the organization)")), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains("for the organization's model")), "{log:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn when_the_models_packages_cannot_be_added_the_suites_own_model_is_used() {
    let (bench, hub, _host) = ready("explore-no-package", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    organization_model(&hub, &bench, "messages");
    // A suite whose e2e is not in a node_modules folder the runner can find.
    hub.state().e2e.settings["env"]["SUITE_WITHOUT_E2E_PACKAGE"] = json!("1");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    assert!(!seen["config"].as_str().unwrap().contains("agents"), "{seen:#}");
    assert!(seen["env"].get("TEAM_HUB_MODEL_KEY").is_none(), "no key without its model: {seen:#}");
    let log = hub.job_log(job);
    assert!(
        log.iter().any(|line| line == "[runner] The organization's model could not be added: the suite has no e2e in a node_modules folder. The suite's own model is used."),
        "{log:#?}"
    );
    // The server hears it with the step to exploring, before the model could have run.
    assert_eq!(said_suite_model(&hub, job).first().map(|body| body["step"].clone()), Some(json!("exploring")));
}

/// A fake `npm` first on the runner's PATH, for the one-time install of the model's packages: what
/// it does is said by the file `npm-mode` beside the folder it installs in (the runner's folder of
/// the model's packages): "fill" installs them, "fail" fails as a registry that refuses would,
/// "hang" waits. Anywhere else it is the real npm.
fn fake_npm() {
    let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("fake-npm");
    write(
        &bin,
        "npm",
        "#!/bin/sh\nhere=\"$(dirname \"$PWD\")\"\n[ -f \"$here/npm-mode\" ] || { PATH=\"${PATH#*:}\" exec npm \"$@\"; }\n\
         echo \"$*\" >> \"$here/npm-calls.txt\"\n\
         case \"$(cat \"$here/npm-mode\")\" in\n\
           fill) for name in ai @ai-sdk/anthropic @ai-sdk/openai-compatible @ai-sdk/openai; do mkdir -p \"node_modules/$name\"; echo '{}' > \"node_modules/$name/package.json\"; done\n\
                 # team-hub's own suite: e2e and its web engine are the fake ones in `tools` beside.\n\
                 if grep -q '\"e2e\"' package.json; then mkdir -p node_modules/e2e node_modules/.bin; echo '{}' > node_modules/e2e/package.json; \
                 ln -s \"$here/tools/e2e.js\" node_modules/.bin/e2e; ln -s \"$here/tools/e2e-web.js\" node_modules/.bin/e2e-web; fi ;;\n\
           fail) echo 'npm error code E404' >&2; echo 'npm error 404 Not Found - GET https://registry.npmjs.org/ai' >&2; exit 1 ;;\n\
           hang) echo $$ > \"$here/npm.pid\"; exec sleep 600 ;;\n\
         esac\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(bin.join("npm"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()));
}

/// The runner's folder of the model's packages, with the fake npm told what to do there.
fn npm_does(bench: &Bench, mode: &str) -> PathBuf {
    let versions = hub_desktop_core::headless::Folders::under(bench.data.path()).model_packages;
    write(&versions, "npm-mode", mode);

    versions
}

/// What is left of installs that did not finish.
fn unfinished_installs(versions: &Path) -> Vec<String> {
    std::fs::read_dir(versions)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".installing-"))
        .collect()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_models_packages_are_installed_once_for_the_runner_and_kept_for_the_jobs_after() {
    let (bench, hub, _host) = ready("explore-install", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let versions = npm_does(&bench, "fill");
    handed_model(&hub, "messages");

    let first = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());

    assert_eq!(hub.job(first)["state"], "succeeded", "{:#?}", hub.job_log(first));
    let log = hub.job_log(first);
    assert!(
        log.iter().any(|line| line == "[runner] Installing ai 7.0.186, @ai-sdk/anthropic 4.0.112, @ai-sdk/openai-compatible 3.0.97, @ai-sdk/openai 4.0.126 for the organization's model, once for this runner"),
        "{log:#?}"
    );
    assert!(log.iter().any(|line| line.contains("Added ai, @ai-sdk/anthropic for the organization's model")), "{log:#?}");
    assert!(hub_desktop_core::jobs::model_packages_folder(&versions).join(".complete").is_file());
    assert!(unfinished_installs(&versions).is_empty());
    assert!(said_suite_model(&hub, first).is_empty());

    // The next exploration takes them as they are: npm ran once, without the packages' scripts.
    let second = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(second)["state"], "succeeded");
    assert!(!hub.job_log(second).iter().any(|line| line.contains("Installing ai")));
    let calls = std::fs::read_to_string(versions.join("npm-calls.txt")).unwrap();
    assert_eq!(calls, "install --ignore-scripts --no-audit --no-fund --omit=dev --loglevel=error\n");
}

/// TEAM-115: OpenAI's model needs `@ai-sdk/openai`, which the runner installs with the others and links
/// for the job, where the suite's code finds it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_with_openais_model_installs_and_links_its_own_package() {
    let (bench, hub, _host) = ready("explore-install-openai", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let versions = npm_does(&bench, "fill");
    handed_model(&hub, "openai");
    hub.state().e2e.settings["env"]["SUITE_PROBE"] = json!("node_modules/@ai-sdk/openai/package.json");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!(done["state"], "succeeded", "{log:#?}");
    assert!(
        log.iter().any(|line| line == "[runner] Installing ai 7.0.186, @ai-sdk/anthropic 4.0.112, @ai-sdk/openai-compatible 3.0.97, @ai-sdk/openai 4.0.126 for the organization's model, once for this runner"),
        "{log:#?}"
    );
    assert!(log.iter().any(|line| line.contains("Added ai, @ai-sdk/openai for the organization's model")), "{log:#?}");
    assert!(hub_desktop_core::jobs::model_packages_folder(&versions).join("node_modules/@ai-sdk/openai/package.json").is_file());
    let seen = seen_env(&hub, done["runId"].as_i64().unwrap());
    assert_eq!(seen["probes"], json!({ "node_modules/@ai-sdk/openai/package.json": "read" }), "{seen:#}");
    assert!(said_suite_model(&hub, job).is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn when_npm_cannot_install_the_models_packages_the_suites_own_model_is_used_and_nothing_half_installed_stays() {
    let (bench, hub, _host) = ready("explore-npm-fails", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let versions = npm_does(&bench, "fail");
    handed_model(&hub, "messages");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let log = hub.job_log(job);
    // npm's own last lines, then why the suite's own model is used.
    assert!(log.iter().any(|line| line == "npm error 404 Not Found - GET https://registry.npmjs.org/ai"), "{log:#?}");
    assert!(
        log.iter().any(|line| line.starts_with("[runner] The organization's model could not be added: npm could not install the model's packages (ai 7.0.186")
            && line.ends_with("The suite's own model is used.")),
        "{log:#?}"
    );
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    assert!(seen["env"].get("TEAM_HUB_MODEL_KEY").is_none(), "no key without its model: {seen:#}");
    assert_eq!(said_suite_model(&hub, job).first().map(|body| body["step"].clone()), Some(json!("exploring")));
    assert!(unfinished_installs(&versions).is_empty());
    assert!(!hub_desktop_core::jobs::model_packages_folder(&versions).exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_the_install_of_the_models_packages_ends_npm_and_the_job() {
    let (bench, hub, _host) = ready("explore-npm-hangs", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let versions = npm_does(&bench, "hang");
    handed_model(&hub, "messages");
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    let running = tokio::spawn(async move { runner.run_next(&mut stopped).await });

    eventually("npm installing", || versions.join("npm.pid").is_file() && !std::fs::read_to_string(versions.join("npm.pid")).unwrap().trim().is_empty()).await;
    let pid: u32 = std::fs::read_to_string(versions.join("npm.pid")).unwrap().trim().parse().unwrap();
    hub.cancel_job(job);
    assert!(tokio::time::timeout(Duration::from_secs(10), running).await.unwrap().unwrap().unwrap());

    assert_eq!(hub.job(job)["state"], "cancelled", "{:#?}", hub.job_log(job));
    let alive = || {
        let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
        let state = String::from_utf8_lossy(&state.stdout).trim().to_string();

        !state.is_empty() && !state.starts_with('Z')
    };
    eventually("npm gone", || !alive()).await;
    assert!(unfinished_installs(&versions).is_empty());
    assert!(!hub_desktop_core::jobs::model_packages_folder(&versions).exists());
}

/// Only where the tests themselves run as root (a container), as the cloud runner does: the job
/// runs as `nobody`, reads the model's packages the runner linked in, and cannot change them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn as_root_the_model_packages_are_linked_for_the_jobs_user_who_reads_them_and_cannot_change_them() {
    let _turn = AS_NOBODY.lock().await;
    let user = JobUser::for_runner("nobody");
    let JobUser::Other { uid, .. } = user.clone() else {
        eprintln!("skipped: not root, or there is no user called nobody ({user:?})");

        return;
    };
    let (bench, hub, _host) = ready("explore-as-root", "pass").await;
    organization_model(&hub, &bench, "messages");
    let (runner, _stop, mut stopped) = job_runner(&bench, user);
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{:#?}", hub.job_log(job));
    let files = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&files[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    assert_eq!(seen["uid"], uid);
    // The link is the job's user's; what it leads to is the runner's.
    assert_eq!(seen["packages"], json!({ "read": "read", "linkOwner": uid, "planted": "EACCES" }));
    let packages = hub_desktop_core::jobs::model_packages_folder(&hub_desktop_core::headless::Folders::under(bench.data.path()).model_packages);
    assert!(!packages.join("node_modules/ai/planted.js").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_says_the_runner_can_list_explore_and_take_the_organizations_model() {
    let (bench, hub, _host) = ready("kinds", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    assert!(!runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(
        hub.state().e2e.claims[0]["kinds"],
        json!(["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "scenario-files", "explore-brief", "explore-budgets"])
    );
}

/// A monorepo shaped like accounting-app: the framework declared in the root package.json and
/// installed there, suites in folders without a package.json of their own, a Playwright project
/// beside them, and decoys. Branches: `development` keeps the suite in `apps/e2e`, `master` in
/// `apps/social-cards-e2e`, `two` has two suites, `main` none. The project's settings name the
/// folder `master` has.
async fn monorepo(label: &str) -> (Bench, FakeHub, GitHost) {
    tokens_in_the_environment();

    let hub = FakeHub::start().await;
    let host = github(label).await;
    let seed = host.seed();
    let install = "set -e\nmkdir -p node_modules/.bin\nln -sf ../../tools/e2e.js node_modules/.bin/e2e\nln -sf ../../tools/e2e-web.js node_modules/.bin/e2e-web\necho installed in $(pwd)\n";

    write(
        &seed,
        "package.json",
        "{ \"name\": \"monorepo\", \"private\": true, \"devDependencies\": { \"e2e\": \"0.25.0\", \"@e2e-dev/web\": \"0.17.0\" } }\n",
    );
    write(&seed, "bun.lock", "{}\n");
    write(&seed, "install.sh", install);
    write(&seed, "tools/e2e.js", FAKE_E2E);
    write(&seed, "tools/e2e-web.js", FAKE_E2E_WEB);
    write(&seed, "apps/web/package.json", "{ \"name\": \"web\" }\n");
    write(&seed, "apps/web-e2e/playwright.config.ts", "import { defineConfig } from '@playwright/test';\nexport default defineConfig({});\n");
    // Named like a suite's config, but it does not use the framework.
    write(&seed, "apps/web-e2e/e2e.config.ts", "export default { name: 'not the e2e framework' };\n");
    // A package's own config template is not a suite of the repository.
    write(&seed, "vendor/node_modules/e2e/templates/e2e.config.ts", SUITE_CONFIG);
    git(&seed, &["add", "--all", "--force"]);
    git(&seed, &["update-index", "--chmod=+x", "tools/e2e.js", "tools/e2e-web.js"]);
    git(&seed, &["commit", "-m", "A monorepo without a suite"]);
    git(&seed, &["push", "origin", "HEAD:main"]);

    for (branch, suites) in [("development", &["apps/e2e"][..]), ("master", &["apps/social-cards-e2e"][..]), ("two", &["apps/a", "apps/b"][..])] {
        git(&seed, &["checkout", "-q", "-B", branch, "main"]);

        for suite in suites {
            write(&seed, &format!("{suite}/e2e.config.ts"), SUITE_CONFIG);
            write(&seed, &format!("{suite}/setup/owner.setup.e2e.ts"), "export {};\n");
        }

        // Only the suites: adding everything would take the tools' mode from the disk, where
        // `update-index --chmod` did not make them executable.
        for suite in suites {
            git(&seed, &["add", "--", suite]);
        }

        git(&seed, &["commit", "-m", &format!("Suites on {branch}")]);
        git(&seed, &["push", "origin", &format!("HEAD:{branch}")]);
    }

    git(&seed, &["checkout", "-q", "main"]);

    let mut settings = settings("pass");

    settings["directory"] = json!("apps/social-cards-e2e");
    settings["installCommand"] = json!("sh install.sh");
    hub.set_e2e(settings, &[("SUITE_PASSWORD", "hunter2hunter2")]);

    let bench = open_headless(label, &hub, &host, &[], |_| {}).await;

    (bench, hub, host)
}

/// The folders a list job found, and those its pairs came from.
fn listed_suites(hub: &FakeHub, job: i64) -> (Vec<String>, Vec<String>) {
    let listed = hub.state().e2e.lists.get(&job).cloned().unwrap_or_else(|| panic!("job {job} sent no tests: {:#}", hub.job(job)));
    let mut of_pairs: Vec<String> = listed["pairs"].as_array().unwrap().iter().map(|pair| pair["suite"].as_str().unwrap().to_string()).collect();
    let found = listed["suites"].as_array().unwrap().iter().map(|suite| suite["directory"].as_str().unwrap().to_string()).collect();

    of_pairs.dedup();

    (found, of_pairs)
}

/// Where the suite's process ran, as the env.json it wrote says.
fn ran_in(hub: &FakeHub, job: i64) -> String {
    let ran = hub.job(job);
    assert_eq!(ran["state"], "succeeded", "{ran:#}");
    let files = hub.artifacts_of(ran["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&files[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    seen["cwd"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_suite_is_found_on_each_branch_wherever_that_branch_keeps_it() {
    let (bench, hub, _host) = monorepo("suites-moved").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    // development: the settings' folder is not there, so the whole repository is searched.
    let job = hub.queue_list_job("development");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "succeeded", "{:#} {:#?}", hub.job(job), hub.job_log(job));
    assert_eq!(listed_suites(&hub, job), (vec!["apps/e2e".to_string()], vec!["apps/e2e".to_string()]));

    let log = hub.job_log(job);
    let has = |text: &str| log.iter().any(|line| line.contains(text));
    assert!(
        has("[runner] The test settings name the folder \"apps/social-cards-e2e\", which is not on this commit: looking in the whole repository."),
        "{log:#?}"
    );
    assert!(has("[runner] e2e suite: apps/e2e (e2e.config.ts)"), "{log:#?}");
    assert!(has("[runner] Installing in . (its package.json declares e2e)") && has("installed in "), "{log:#?}");
    assert!(
        log.iter().any(|line| line.starts_with("listing in ") && line.ends_with("/src/apps/e2e")),
        "e2e list runs in the suite's folder: {log:#?}"
    );
    assert!(!has("web-e2e") && !has("templates"), "Playwright's project and the decoys are not suites: {log:#?}");

    // master: the settings' folder is the suite.
    let job = hub.queue_list_job("master");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(listed_suites(&hub, job).0, ["apps/social-cards-e2e"]);
    assert!(!hub.job_log(job).iter().any(|line| line.contains("looking in the whole repository")));

    // A run on development without a suite named runs the one found, in its folder.
    let job = hub.queue_job(Some("development"), None, "off", None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert!(ran_in(&hub, job).ends_with("/src/apps/e2e"));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_suites_are_listed_together_and_run_one_job_each() {
    let (bench, hub, _host) = monorepo("suites-two").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    hub.state().e2e.settings["directory"] = json!("");

    let job = hub.queue_list_job("two");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "succeeded", "{:#}", hub.job(job));
    let both = vec!["apps/a".to_string(), "apps/b".to_string()];
    assert_eq!(listed_suites(&hub, job), (both.clone(), both));
    assert_eq!(hub.state().e2e.lists[&job]["pairs"].as_array().unwrap().len(), 4);
    // One install for both: they share the root's dependencies.
    assert_eq!(hub.job_log(job).iter().filter(|line| line.starts_with("[runner] Installing in")).count(), 1);

    // A run that names no suite cannot pick one of the two.
    let job = hub.queue_job(Some("two"), None, "off", None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let error = hub.job(job)["error"].as_str().unwrap().to_string();
    assert!(error.contains("has 2 e2e suites (apps/a, apps/b), and a job runs one."), "{error}");

    // A run of one suite runs in its folder.
    let job = hub.queue_suite_job("two", "apps/b");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert!(ran_in(&hub, job).ends_with("/src/apps/b"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_without_a_suite_or_a_suite_outside_the_repository_fails_with_why() {
    let (bench, hub, _host) = monorepo("suites-none").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    let job = hub.queue_list_job("main");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let ended = hub.job(job);
    let error = ended["error"].as_str().unwrap();
    assert_eq!(ended["state"], "failed");
    assert!(error.starts_with("No e2e suite at "), "{error}");
    assert!(
        error.ends_with(": no e2e.config.ts, .mts, .js or .mjs imports e2e or @e2e-dev/* (node_modules, .git and output folders are not searched)."),
        "{error}"
    );
    assert!(hub.state().e2e.lists.is_empty());

    let job = hub.queue_suite_job("development", "../x");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["error"], "\"../x\" is not a folder inside the repository.");

    let job = hub.queue_suite_job("development", "apps/web-e2e");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert!(hub.job(job)["error"].as_str().unwrap().starts_with("\"apps/web-e2e\" is not an e2e suite on this commit"), "{:#}", hub.job(job));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settings_folder_that_is_not_on_the_branch_is_looked_past() {
    let (bench, hub, _host) = ready("suites-elsewhere", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    for directory in ["suites/web", "../.."] {
        hub.state().e2e.settings["directory"] = json!(directory);

        let job = hub.queue_job(None, None, "off", None);

        assert!(runner.run_next(&mut stopped).await.unwrap());
        assert_eq!(hub.job(job)["state"], "succeeded", "{:#}", hub.job(job));
        assert!(
            hub.job_log(job).iter().any(|line| line.contains(&format!("name the folder \"{directory}\", which is not on this commit"))),
            "{:#?}",
            hub.job_log(job)
        );
    }
}

// ---------- team-hub's own suite (TEAM-24) ----------

const ADMIN_PASSWORD: &str = "correct horse battery";

/// team-hub's own suite as the server hands it (`hub_mod_e2e::scaffold`), in `e2e/` of the
/// repository: a config that reads the app's address and the account `admin` from the environment,
/// from the variables the claim hands with the secrets (TEAM-89).
fn scaffold() -> Value {
    let config = "import type { E2EConfig } from 'e2e';\nimport { web } from '@e2e-dev/web';\n\nconst accounts: Record<string, [string | undefined, string | undefined]> = {\n  \"admin\": [process.env.E2E_USER_ADMIN_USERNAME, process.env.E2E_USER_ADMIN_PASSWORD],\n};\n\nexport default { targets: [{ name: 'chromium', engine: web(), app: { url: process.env.APP_URL ?? \"http://localhost:3000\" } }], tests: [\"tests/**/*.e2e.ts\"] } satisfies E2EConfig;\n";

    json!({ "folder": "e2e", "files": [
        { "path": "package.json", "content": "{ \"name\": \"web-e2e\", \"private\": true, \"devDependencies\": { \"e2e\": \"0.26.1\" } }\n" },
        { "path": "e2e.config.ts", "content": config },
        { "path": "tests/setup/admin.setup.e2e.ts", "content": "import { credentials, test } from 'e2e';\n\ntest.setup(\"sign in as admin\", { sessions: [\"admin\"] }, async ({ session }) => { await session.save(\"admin\"); });\n" },
        { "path": "README.md", "content": "# End-to-end tests\n" },
        { "path": ".gitignore", "content": "node_modules/\n.e2e/\n" },
    ] })
}

/// The runner's folder of packages with the fake npm told to install them, the fake e2e and its
/// web engine among them for team-hub's own suite; and the server handing that suite with the
/// project's account, `admin`.
fn own_suite_ready(bench: &Bench, hub: &FakeHub) -> PathBuf {
    let versions = npm_does(bench, "fill");
    write(&versions, "tools/e2e.js", FAKE_E2E);
    write(&versions, "tools/e2e-web.js", FAKE_E2E_WEB);

    #[cfg(unix)]
    for tool in ["e2e.js", "e2e-web.js"] {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(versions.join("tools").join(tool), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut settings = hub.state().e2e.settings.clone();
    settings["secretNames"] = json!(["SUITE_PASSWORD"]);
    settings["appUrl"] = json!("http://127.0.0.1:4173/shop");
    hub.set_e2e(settings, &[("SUITE_PASSWORD", "hunter2hunter2"), ("E2E_USER_ADMIN_USERNAME", "ada@example.test"), ("E2E_USER_ADMIN_PASSWORD", ADMIN_PASSWORD)]);
    hub.state().e2e.scaffold = scaffold();

    versions
}

/// A repository like a Laravel and Vue app: PHP and JavaScript of its own, an install script that
/// would leave a mark, and no e2e suite.
async fn laravel(label: &str) -> (Bench, FakeHub, GitHost) {
    tokens_in_the_environment();

    let hub = FakeHub::start().await;
    let host = github(label).await;
    let seed = host.seed();

    write(&seed, "composer.json", "{ \"name\": \"acme/shop\", \"require\": { \"laravel/framework\": \"^12.0\" } }\n");
    write(&seed, "package.json", "{ \"name\": \"shop\", \"private\": true, \"devDependencies\": { \"vue\": \"^3.5.0\", \"vite\": \"^7.0.0\" } }\n");
    write(&seed, "resources/js/app.js", "import { createApp } from 'vue';\n");
    write(&seed, "install.sh", "touch \"$HOME/../repository-installed\"\n");
    git(&seed, &["add", "--all"]);
    git(&seed, &["commit", "-m", "A Laravel app with Vue"]);
    git(&seed, &["push", "origin", "HEAD:main"]);

    let mut settings = settings("pass");
    settings["directory"] = json!("");
    hub.set_e2e(settings, &[("SUITE_PASSWORD", "hunter2hunter2")]);

    let bench = open_headless(label, &hub, &host, &[], |_| {}).await;

    (bench, hub, host)
}

fn seen_env(hub: &FakeHub, run_id: i64) -> Value {
    serde_json::from_slice(&hub.artifacts_of(run_id)[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_of_a_project_with_only_an_app_runs_in_team_hubs_own_suite_with_nothing_checked_out() {
    let (bench, hub, _host) = ready("own-app", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let versions = own_suite_ready(&bench, &hub);
    handed_model(&hub, "messages");
    let job = hub.queue_app_explore_job("Explore the cart", "http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!((&done["state"], &done["error"]), (&json!("succeeded"), &Value::Null), "{log:#?}");
    // Nothing is cloned and no commit is said.
    assert_eq!(steps(&hub, job), vec!["installing", "exploring", "uploading"]);
    assert!(!hub.state().writes.iter().any(|(method, to, body)| method == "PATCH" && *to == format!("/jobs/{job}") && body["commit"].is_string()));
    assert!(log.iter().any(|line| line == "[runner] The project has no repository: team-hub's own e2e suite opens the app"), "{log:#?}");
    assert!(
        log.iter().any(|line| line == "[runner] Installing e2e 0.26.1, @e2e-dev/web 0.17.2, ai 7.0.186, @ai-sdk/anthropic 4.0.112, @ai-sdk/openai-compatible 3.0.97, @ai-sdk/openai 4.0.126 for team-hub's own e2e suite, once for this runner"),
        "{log:#?}"
    );
    assert!(hub_desktop_core::jobs::packages_folder(&versions, &hub_desktop_core::jobs::SUITE_PACKAGES).join(".complete").is_file());

    // It ran in team-hub's suite beside where a checkout would be, its packages a link to the runner's.
    let seen = seen_env(&hub, done["runId"].as_i64().unwrap());
    assert!(seen["cwd"].as_str().unwrap().ends_with(&format!("/jobs/{job}/suite")), "{seen:#}");
    assert_eq!(seen["linkedModules"], true);
    assert_eq!(seen["args"], json!(["explore", "Explore the cart", "--config", "e2e.team-hub-explore.config.ts", "--output", ".e2e", "--video=on", "--trace=on"]));
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("import config from \"./e2e.config.ts\";") && config.contains("const url = \"http://127.0.0.1:4173/shop\";"), "{config}");
    assert!(config.contains("createAnthropic"), "the organization's model, with nothing to add: {config}");
    // The app's address and the account's values are in the environment; never in its files or the log.
    assert_eq!(seen["env"]["APP_URL"], "http://127.0.0.1:4173/shop");
    assert_eq!(seen["env"]["E2E_USER_ADMIN_PASSWORD"], ADMIN_PASSWORD);
    let suite_config = seen["suiteConfig"].as_str().unwrap();
    assert!(suite_config.contains("process.env.E2E_USER_ADMIN_PASSWORD") && !suite_config.contains(ADMIN_PASSWORD), "{suite_config}");
    assert!(!config.contains(ADMIN_PASSWORD) && !config.contains("sk-org"));
    assert!(!log.iter().any(|line| line.contains(ADMIN_PASSWORD) || line.contains("hunter2hunter2")), "{log:#?}");
    // The browser, in the browsers' folder.
    let installs = std::fs::read_to_string(bench.data.path().join("browsers/installs.txt")).unwrap_or_default();
    assert!(installs.contains("install chromium"), "{installs}");

    // The next one takes the suite's packages as they are.
    let again = hub.queue_app_explore_job("Explore the cart", "http://127.0.0.1:4173/shop");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(again)["state"], "succeeded", "{:#?}", hub.job_log(again));
    assert!(!hub.job_log(again).iter().any(|line| line.starts_with("[runner] Installing e2e")));
}

/// The test of a scenario composed in team-hub, as the server writes it (`hub_mod_e2e::library_test`).
const SCENARIO_TEST: &str = "import { credentials, secrets, test } from 'e2e';\n\ntest(\"Checkout\", async ({ app, agent }) => {\n  await app.open();\n\n  await test.step(\"1. Pay\", async () => {\n    await agent.act(\"Pay with the secret CARD\", { params: { \"CARD\": secrets.get(\"CARD\") } });\n  });\n});\n";

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_composed_in_team_hub_runs_in_its_own_suite_with_the_organizations_model_and_its_key_hidden() {
    let (bench, hub, _host) = ready("scenario-run", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    own_suite_ready(&bench, &hub);
    handed_model(&hub, "messages");
    // The suite the server hands with it: its config registers the secret the step names, and the test is among its files.
    let mut handed = scaffold();
    handed["files"][1]["content"] = json!(format!("{}\n// secrets: {{ \"CARD\": process.env.CARD }}\n", handed["files"][1]["content"].as_str().unwrap()));
    handed["files"].as_array_mut().unwrap().push(json!({ "path": "tests/scenario.e2e.ts", "content": SCENARIO_TEST }));
    hub.state().e2e.scaffold = handed;
    let job = hub.queue_scenario_run_job("http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!((&done["state"], &done["error"]), (&json!("succeeded"), &Value::Null), "{log:#?}");
    // Nothing is cloned: team-hub's suite is installed, the scenario runs, its report goes to the job's run.
    assert_eq!(steps(&hub, job), vec!["installing", "running", "uploading"]);
    assert!(log.iter().any(|line| line == "[runner] Running the scenario tests/scenario.e2e.ts with e2e.team-hub-scenario-run.config.ts (team-hub's own suite)"), "{log:#?}");
    // Whatever repository the project has: the job checks none out, and says nothing of it.
    assert!(log.iter().any(|line| line == "[runner] A scenario composed in team-hub runs in team-hub's own e2e suite, which opens the app"), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains("no repository") || line.contains("No e2e suite in the repository")), "{log:#?}");
    assert!(hub.state().writes.iter().any(|(method, to, _)| method == "POST" && *to == format!("/projects/WEB/runs?job={job}")));

    let run_id = done["runId"].as_i64().unwrap();
    let seen = hub.state().e2e.reports[&run_id]["seen"].clone();
    assert_eq!(seen["args"], json!(["run", "tests/scenario.e2e.ts", "--config", "e2e.team-hub-scenario-run.config.ts", "--output", ".e2e", "--retries", "0", "--video=on", "--trace=on"]));
    assert!(seen["cwd"].as_str().unwrap().ends_with(&format!("/jobs/{job}/suite")), "{seen:#}");
    // The organization's key only in the process's environment, registered as a secret by the config, masked in the log.
    assert_eq!(seen["key"], "sk-org-model-key-0001");
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("import config from \"./e2e.config.ts\";") && config.contains("createAnthropic"), "{config}");
    assert!(config.contains("{ ...config.secrets, TEAM_HUB_MODEL_KEY: key }") && !config.contains("sk-org-model-key-0001"), "{config}");
    assert!(log.iter().any(|line| line == "model key ***"), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains("sk-org-model-key-0001") || line.contains(ADMIN_PASSWORD)), "{log:#?}");
}

/// The suite of a scenario's run as the server hands it, with the scenario's test among its files.
fn scenario_scaffold() -> Value {
    let mut handed = scaffold();
    handed["files"].as_array_mut().unwrap().push(json!({ "path": "tests/scenario.e2e.ts", "content": SCENARIO_TEST }));

    handed
}

const INVOICE: &str = "%PDF-1.4 an invoice to upload\n";

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_test_files_of_a_scenario_are_downloaded_into_the_fixtures_of_its_suite_before_it_runs() {
    let (bench, hub, _host) = ready("scenario-files", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    own_suite_ready(&bench, &hub);
    handed_model(&hub, "messages");
    hub.state().e2e.scaffold = scenario_scaffold();
    hub.state().e2e.test_files = json!([
        { "id": 41, "name": "faktura 2026.pdf", "size": INVOICE.len(), "sha256": hub_desktop_core::jobs::sha256_hex(INVOICE.as_bytes()) },
        { "id": 42, "name": "orders.csv", "size": 9, "sha256": hub_desktop_core::jobs::sha256_hex(b"id,total\n").to_uppercase() },
    ]);
    hub.state().e2e.test_file_bytes = [(41, INVOICE.as_bytes().to_vec()), (42, b"id,total\n".to_vec())].into_iter().collect();
    let job = hub.queue_scenario_run_job("http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!((&done["state"], &done["error"]), (&json!("succeeded"), &Value::Null), "{log:#?}");
    assert_eq!(hub.state().e2e.test_file_downloads, vec![(job, 41), (job, 42)]);
    // Downloaded before the job is said to be running, into `fixtures` of the suite the scenario runs in.
    assert_eq!(steps(&hub, job), vec!["installing", "running", "uploading"]);
    let seen = hub.state().e2e.reports[&done["runId"].as_i64().unwrap()]["seen"].clone();
    assert!(seen["cwd"].as_str().unwrap().ends_with(&format!("/jobs/{job}/suite")), "{seen:#}");
    assert_eq!(seen["fixtures"], json!({ "faktura 2026.pdf": INVOICE, "orders.csv": "id,total\n" }));
    assert!(log.iter().any(|line| line == &format!("[runner] Test file fixtures/faktura 2026.pdf ({} bytes) is in team-hub's own suite", INVOICE.len())), "{log:#?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_test_file_that_comes_with_other_bytes_or_not_at_all_fails_the_scenario_before_it_runs() {
    let (bench, hub, _host) = ready("scenario-files-wrong", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    own_suite_ready(&bench, &hub);
    handed_model(&hub, "messages");
    hub.state().e2e.scaffold = scenario_scaffold();

    // Other bytes than the claim says: the same size, another SHA-256.
    hub.state().e2e.test_files = json!([{ "id": 41, "name": "faktura.pdf", "size": INVOICE.len(), "sha256": hub_desktop_core::jobs::sha256_hex(INVOICE.as_bytes()) }]);
    hub.state().e2e.test_file_bytes = [(41, INVOICE.to_uppercase().into_bytes())].into_iter().collect();
    let job = hub.queue_scenario_run_job("http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "failed");
    assert_eq!(done["error"], "The test file faktura.pdf that came is not the one team-hub keeps: its size or its SHA-256 differs.");
    assert!(!steps(&hub, job).contains(&"running".to_string()), "nothing ran: {:?}", steps(&hub, job));
    assert!(!hub.state().writes.iter().any(|(method, to, _)| method == "POST" && to.starts_with("/projects/WEB/runs")), "no report");

    // A file the server does not serve.
    hub.state().e2e.test_file_bytes.clear();
    let job = hub.queue_scenario_run_job("http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "failed");
    assert_eq!(done["error"], "The test file faktura.pdf could not be downloaded: Test file not found");

    // A name that would leave the fixtures folder is never written.
    hub.state().e2e.test_files = json!([{ "id": 41, "name": "../escape.pdf", "size": 1, "sha256": "00" }]);
    let job = hub.queue_scenario_run_job("http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    assert_eq!(hub.job(job)["error"], "\"../escape.pdf\" is not a name a test file can have in team-hub's own suite.");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_whose_suite_came_without_its_test_fails_and_says_why() {
    let (bench, hub, _host) = ready("scenario-no-test", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    own_suite_ready(&bench, &hub);
    handed_model(&hub, "messages");
    let job = hub.queue_scenario_run_job("http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "failed");
    assert_eq!(done["error"], "team-hub's own suite came without the scenario's test, tests/scenario.e2e.ts. Update team-hub.");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn handed_team_hubs_suite_an_exploration_runs_in_the_repositorys_own_and_tells_the_server_so() {
    let (bench, hub, _host) = ready("repo-suite", "pass").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    hub.state().e2e.scaffold = scaffold();

    // A test job is handed no scaffold: nothing to say.
    let run = hub.queue_job(None, None, "on", None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(run)["state"], "succeeded");

    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!(done["state"], "succeeded", "{log:#?}");
    assert!(!log.iter().any(|line| line.starts_with("[runner] No e2e suite in the repository")), "{log:#?}");
    // Every word from installing on says the repository's suite runs, so the server learns that the
    // repository has one (TEAM-63); before it was found, nothing said so.
    let said = |id: i64| -> Vec<(String, bool)> {
        let path = format!("/jobs/{id}");

        hub.state()
            .writes
            .iter()
            .filter(|(method, to, body)| method == "PATCH" && *to == path && body["step"].is_string())
            .map(|(_, _, body)| (body["step"].as_str().unwrap().to_string(), body["repoSuite"] == true))
            .collect()
    };
    let steps_said = said(job);
    assert!(steps_said.iter().any(|(step, repo)| step == "exploring" && *repo), "{steps_said:?}");
    assert!(steps_said.iter().all(|(step, repo)| *repo == (step != "cloning")), "{steps_said:?}");
    assert!(said(run).iter().all(|(_, repo)| !repo));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_repository_without_a_suite_is_explored_in_team_hubs_own_suite_and_nothing_of_it_is_installed() {
    let (bench, hub, _host) = laravel("own-laravel").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    // Handed no scaffold (a server from before), it fails as it always did.
    npm_does(&bench, "fill");
    let before = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173/shop", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert!(hub.job(before)["error"].as_str().unwrap().starts_with("No e2e suite at "), "{:#}", hub.job(before));

    own_suite_ready(&bench, &hub);
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173/shop", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!(done["state"], "succeeded", "{log:#?}");
    assert_eq!(steps(&hub, job), vec!["cloning", "installing", "exploring", "uploading"]);
    assert!(log.iter().any(|line| line.starts_with("[runner] No e2e suite in the repository: team-hub's own suite is made beside the checkout")), "{log:#?}");
    // Neither its install command nor anything of its dependencies.
    assert!(!log.iter().any(|line| line.starts_with("[runner] Installing in")), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains("sh install.sh")), "{log:#?}");
    let seen = seen_env(&hub, done["runId"].as_i64().unwrap());
    assert!(seen["cwd"].as_str().unwrap().ends_with(&format!("/jobs/{job}/suite")), "{seen:#}");
    // No model went with it: the log says the suite has none of its own either.
    assert!(log.iter().any(|line| line.starts_with("[runner] Model: none")), "{log:#?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn tests_for_a_repository_without_a_suite_are_verified_in_team_hubs_suite_which_goes_there_with_them() {
    let (bench, hub, host) = laravel("own-scenarios").await;
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    own_suite_ready(&bench, &hub);
    let job = hub.queue_scenarios_job(&[("tests/exploration-15.e2e.ts", REGRESSION), ("tests/exploration-15.bugbash.e2e.ts", REPRO)]);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!((&done["state"], &done["error"]), (&json!("succeeded"), &Value::Null), "{:#?}", hub.job_log(job));
    assert_eq!(steps(&hub, job), vec!["cloning", "installing", "verifying", "uploading"]);
    // Reported for the folder the suite goes into, as made from the scaffold.
    let (suite, report) = hub.state().e2e.scenario_reports[&job].clone();
    assert_eq!(suite, "e2e");
    assert_eq!(hub.state().e2e.scaffolded, vec![job]);
    assert!(report["seen"]["cwd"].as_str().unwrap().ends_with(&format!("/jobs/{job}/suite")), "{report:#}");
    assert_eq!(report["seen"]["args"][1], "tests/exploration-15.e2e.ts");
    assert!(report["seen"]["config"].as_str().unwrap().contains("import config from \"./e2e.config.ts\";"));

    // A repository that has a file where the suite would go keeps it: the job says where to put the suite.
    let seed = host.seed();
    write(&seed, "e2e/README.md", "# Our manual test plan\n");
    git(&seed, &["add", "e2e/README.md"]);
    git(&seed, &["commit", "-m", "A manual test plan"]);
    git(&seed, &["push", "origin", "HEAD:main"]);
    let taken = hub.queue_scenarios_job(&[("tests/exploration-15.e2e.ts", REGRESSION)]);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let error = hub.job(taken)["error"].as_str().unwrap().to_string();
    assert!(error.contains("it has e2e/README.md, where team-hub's own suite would go"), "{error}");
    assert!(!hub.state().e2e.scenario_reports.contains_key(&taken));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn as_root_team_hubs_own_suite_is_the_jobs_users_and_its_packages_the_runners_which_it_reads_and_cannot_change() {
    let _turn = AS_NOBODY.lock().await;
    let user = JobUser::for_runner("nobody");
    let JobUser::Other { uid, .. } = user.clone() else {
        eprintln!("skipped: not root, or there is no user called nobody ({user:?})");

        return;
    };
    let (bench, hub, _host) = ready("own-as-root", "pass").await;
    let versions = own_suite_ready(&bench, &hub);
    // The fake e2e beside the packages, which the job's user runs as it would the real one.
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(versions.join("tools"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    handed_model(&hub, "messages");
    let (runner, _stop, mut stopped) = job_runner(&bench, user);
    let job = hub.queue_app_explore_job("Explore the cart", "http://127.0.0.1:4173/shop");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{:#?}", hub.job_log(job));
    let seen = seen_env(&hub, done["runId"].as_i64().unwrap());

    // It ran as the job's user, in a folder of that user's (where e2e wrote its report), through a link
    // of that user's to the runner's packages, which it reads and cannot change.
    assert_eq!(seen["uid"], uid);
    assert_eq!(seen["owners"], json!({ "folder": uid, "modules": uid }));
    assert_eq!((&seen["packages"]["read"], &seen["packages"]["planted"]), (&json!("read"), &json!("EACCES")));
    let packages = hub_desktop_core::jobs::packages_folder(&versions, &hub_desktop_core::jobs::SUITE_PACKAGES);
    assert!(!packages.join("node_modules/ai/planted.js").exists());
}

// ---------- an exploration on the requester's own Codex (ChatGPT) sign-in (TEAM-134) ----------

/// A JWT as a ChatGPT sign-in's access token looks: it lasts until `exp`, with the account and its
/// residency in the auth claim, and a signature nobody checks.
fn access_token(exp: i64) -> String {
    fn encoded(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut text = String::new();
        for chunk in bytes.chunks(3) {
            let block = chunk.iter().enumerate().fold(0u32, |block, (index, byte)| block | (u32::from(*byte) << (16 - 8 * index)));
            for index in 0..=chunk.len() {
                text.push(ALPHABET[(block >> (18 - 6 * index)) as usize & 63] as char);
            }
        }
        text
    }
    let claims = json!({ "exp": exp, "https://api.openai.com/auth": { "chatgpt_account_id": "acct-0001", "chatgpt_compute_residency": "eu" } });

    format!("{}.{}.c2lnbmF0dXJlLTAwMDE", encoded(br#"{"alg":"RS256"}"#), encoded(claims.to_string().as_bytes()))
}

/// The desktop app's Codex sign-in, as `codex login` leaves it, its access token lasting `minutes`
/// from now; and a job runner that holds it, as the desktop app's does.
fn signed_in_runner(bench: &Bench, minutes: i64) -> (hub_desktop_core::jobs::JobRunner, tokio::sync::watch::Sender<bool>, tokio::sync::watch::Receiver<bool>, String) {
    let (runner, stop, stopped, access, _sign_in) = signed_in_runner_with_sign_in(bench, minutes);

    (runner, stop, stopped, access)
}

/// `signed_in_runner`, and the sign-in itself.
fn signed_in_runner_with_sign_in(
    bench: &Bench,
    minutes: i64,
) -> (
    hub_desktop_core::jobs::JobRunner,
    tokio::sync::watch::Sender<bool>,
    tokio::sync::watch::Receiver<bool>,
    String,
    std::sync::Arc<hub_desktop_core::codex_login::CodexSignIn>,
) {
    let sign_in = std::sync::Arc::new(hub_desktop_core::codex_login::CodexSignIn::new(&bench.data.path().join("codex-state"), None));
    let access = access_token(chrono::Utc::now().timestamp() + minutes * 60);
    write(
        sign_in.home(),
        "auth.json",
        &json!({ "auth_mode": "chatgpt", "OPENAI_API_KEY": null, "last_refresh": "2026-12-01T10:00:00Z",
                 "tokens": { "id_token": "id.token.0001", "access_token": access, "refresh_token": "rt-never-handed-0001", "account_id": "acct-0001" } })
        .to_string(),
    );
    let folders = hub_desktop_core::headless::Folders::under(bench.data.path());
    let mut options = hub_desktop_core::jobs::JobOptions::new(folders, JobUser::Same);
    options.log_every = Duration::from_millis(200);
    options.look_every = Duration::from_millis(200);
    options.idle_every = Duration::from_millis(100);
    options.codex_sign_in = Some(std::sync::Arc::clone(&sign_in));
    let (stop, stopped) = tokio::sync::watch::channel(false);

    (hub_desktop_core::jobs::JobRunner::new(std::sync::Arc::clone(bench.desktop.core()), options), stop, stopped, access, sign_in)
}

/// Queues an exploration on its requester's Codex sign-in, as the server hands it: the model it names,
/// and no model of the organization's with the claim.
fn queue_codex_exploration(hub: &FakeHub, model: Option<&str>) -> i64 {
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    let mut state = hub.state();
    let index = state.e2e.jobs.iter().position(|queued| queued["id"] == job).unwrap();

    state.e2e.jobs[index]["modelSource"] = json!("codex-login");
    state.e2e.jobs[index]["model"] = json!(model);
    state.e2e.model = Value::Null;

    job
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_codex_sign_in_hands_its_access_token_to_e2e_explore_alone_and_masks_it() {
    let (bench, hub, _host) = ready("explore-codex", "pass").await;
    let (runner, _stop, mut stopped, access) = signed_in_runner(&bench, 600);
    // The model's packages in the runner's folder, as an install leaves them; nothing of the organization's.
    organization_model(&hub, &bench, "openai");
    let job = queue_codex_exploration(&hub, Some("gpt-6.2-sol"));

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!(done["state"], "succeeded", "{done:#} {log:#?}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();

    // e2e's ChatGPT login, the access token alone: no refresh token, so that e2e never renews it.
    let handed: Value = serde_json::from_str(seen["env"]["E2E_OAUTH_CREDENTIALS"].as_str().unwrap()).unwrap();
    assert_eq!(handed, json!({ "openai": { "access": access, "refresh": "", "expires": 0, "accountId": "acct-0001", "residency": "eu" } }));
    assert!(seen["env"].get("TEAM_HUB_MODEL_KEY").is_none(), "no key of the organization's: {seen:#}");
    // chatgpt() of e2e builds the model in the config; nothing of the sign-in is in it.
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("await import(\"e2e/oauth/chatgpt\")") && config.contains("return watchedForUsageLimit(await chatgpt(\"gpt-6.2-sol\"));"), "{config}");
    assert!(!config.contains(&access) && !config.contains("TEAM_HUB_MODEL_KEY") && !config.contains("rt-never-handed"), "{config}");
    assert!(log.iter().any(|line| line.contains("Added ai, @ai-sdk/openai for the model of your Codex sign-in")), "{log:#?}");

    // Not in the install command's environment, nor the browser's install.
    let browsers = hub_desktop_core::headless::Folders::under(bench.data.path()).browsers;
    assert_eq!(std::fs::read_to_string(browsers.join("oauth-seen.txt")).unwrap(), "install: none\nbrowser install: none\n");

    // Never in the log, whole or the token alone; never in a file of the runner's but the app's own.
    assert!(log.iter().any(|line| line == "oauth ***") && log.iter().any(|line| line == "access ***"), "{log:#?}");
    assert!(!log.iter().any(|line| line.contains(&access) || line.contains("acct-0001") || line.contains("rt-never-handed")), "{log:#?}");
    let kept: Vec<_> = holds(bench.data.path(), &access).into_iter().filter(|path| !path.ends_with("codex-state/codex-login/auth.json")).collect();
    assert!(kept.is_empty(), "{kept:?}");
    assert!(said_suite_model(&hub, job).is_empty());

    // No model named: Codex's default for explorations.
    let default = queue_codex_exploration(&hub, None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let done = hub.job(default);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    assert!(seen["config"].as_str().unwrap().contains("return watchedForUsageLimit(await chatgpt(\"gpt-6.3-astra\"));"), "{seen:#}");

    // A suite that brings its own model still has the sign-in in its environment (the config decides
    // when it loads which model runs), and the config registers its access token as a secret all the same.
    hub.state().e2e.settings["env"]["SUITE_OWN_MODEL"] = json!("1");
    let own = queue_codex_exploration(&hub, None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let done = hub.job(own);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    assert!(seen["env"]["E2E_OAUTH_CREDENTIALS"].as_str().is_some_and(|value| value.contains(&access)), "{seen:#}");
    assert!(seen["config"].as_str().unwrap().contains("{ ...config.secrets, TEAM_HUB_CODEX_ACCESS_TOKEN: access }"), "{seen:#}");
    assert!(!said_suite_model(&hub, own).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_a_codex_sign_in_that_runs_out_too_soon_or_is_not_there_fails_before_e2e_explore_runs() {
    let (bench, hub, _host) = ready("explore-codex-expiring", "pass").await;
    // Ten minutes left; the project's limit for a job is 30.
    let (runner, _stop, mut stopped, access) = signed_in_runner(&bench, 10);
    let job = queue_codex_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!(ended["state"], "failed");
    assert_eq!(
        ended["error"],
        "Your Codex sign-in expires before this exploration would end: open a Codex thread in the desktop app to renew it, or sign in again under Settings → Codex."
    );
    assert!(steps(&hub, job).is_empty(), "nothing was started: {log:#?}");
    assert!(!log.iter().any(|line| line.starts_with("$ ") || line.contains(&access)), "{log:#?}");

    // A runner with no sign-in (one nobody sits at, or signed out) explores on none.
    let (plain, _stop, mut plain_stopped) = job_runner(&bench, JobUser::Same);
    let job = queue_codex_exploration(&hub, None);
    assert!(plain.run_next(&mut plain_stopped).await.unwrap());
    let ended = hub.job(job);
    assert_eq!(
        ended["error"],
        "This computer is not signed in to Codex: sign in under Settings → Codex in the desktop app, then start the exploration again, or start it on the organization's key."
    );
    assert!(steps(&hub, job).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_a_codex_sign_in_in_a_suite_whose_e2e_has_no_chatgpt_fails_saying_so() {
    let (bench, hub, _host) = ready("explore-codex-old-e2e", "pass").await;
    let (runner, _stop, mut stopped, _access) = signed_in_runner(&bench, 600);
    organization_model(&hub, &bench, "openai");
    hub.state().e2e.settings["env"]["SUITE_NO_CHATGPT"] = json!("1");
    let job = queue_codex_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    assert_eq!(ended["state"], "failed");
    // Not e2e's error line of the config it could not load.
    assert_eq!(ended["error"], "Exploring on a Codex sign-in needs an e2e in the suite that has e2e/oauth/chatgpt (0.25 or newer).", "{:#?}", hub.job_log(job));
}

/// The bodies of the job's give-backs (TEAM-156).
fn given_back(hub: &FakeHub, job: i64) -> Vec<Value> {
    let path = format!("/jobs/{job}/release");

    hub.state().writes.iter().filter(|(method, to, _)| method == "POST" && *to == path).map(|(_, _, body)| body.clone()).collect()
}

fn finished(hub: &FakeHub, job: i64) -> usize {
    let path = format!("/jobs/{job}/finish");

    hub.state().writes.iter().filter(|(method, to, _)| method == "POST" && *to == path).count()
}

/// How far ahead of now `until` is, in seconds.
fn ahead(until: i64) -> i64 {
    until - chrono::Utc::now().timestamp()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_that_hits_the_codex_usage_limit_is_given_back_and_the_sign_in_paused_until_it_resets() {
    let (bench, hub, _host) = ready("explore-codex-limit", "pass").await;
    let (runner, _stop, mut stopped, _access, sign_in) = signed_in_runner_with_sign_in(&bench, 600);
    organization_model(&hub, &bench, "openai");
    // The config read when the limit resets from ChatGPT's answer.
    let resets_at = chrono::Utc::now().timestamp() + 5400;
    hub.state().e2e.settings["env"]["SUITE_USAGE_LIMIT"] = json!(resets_at.to_string());
    let job = queue_codex_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    // Back in the queue, for this computer, until the limit resets; not finished.
    let back = hub.job(job);
    let log = hub.job_log(job);
    let until = hub_desktop_core::sign_in_pause::rfc3339(resets_at);
    assert_eq!(back["state"], "queued", "{back:#} {log:#?}");
    assert_eq!(given_back(&hub, job), vec![json!({ "reason": hub_desktop_core::jobs::USAGE_LIMIT_GIVEN_BACK, "until": until })]);
    assert_eq!(finished(&hub, job), 0);
    assert!(log.iter().any(|line| line == &format!("[runner] Codex usage limit; resets at {resets_at}")), "{log:#?}");
    assert!(log.iter().any(|line| line.contains(&format!("takes no explorations and no Codex runs on it until {until}"))), "{log:#?}");
    // The sign-in is paused until then, kept for the app started again; still signed in.
    assert_eq!(sign_in.limited_until(), Some(resets_at));
    assert!(!sign_in.usable() && sign_in.signed_in());
    let again = hub_desktop_core::codex_login::CodexSignIn::new(&bench.data.path().join("codex-state"), None);
    assert_eq!(again.limited_until(), Some(resets_at));

    // Resumed by hand, it is taken again, and its sign-in says no time: an hour's back-off.
    sign_in.resume();
    hub.state().e2e.settings["env"]["SUITE_USAGE_LIMIT"] = json!("silent");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "queued");
    assert_eq!(hub.job(job)["releasedCount"], 2);
    let paused = sign_in.limited_until().unwrap();
    assert!((3540..=3600).contains(&ahead(paused)), "{}", ahead(paused));
    assert_eq!(given_back(&hub, job)[1]["until"], hub_desktop_core::sign_in_pause::rfc3339(paused));

    // Again without a time: two hours; and the third give-back fails the job, with why.
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let ended = hub.job(job);
    assert_eq!(ended["state"], "failed", "{ended:#}");
    assert_eq!(ended["error"], hub_desktop_core::jobs::USAGE_LIMIT_GIVEN_BACK);
    assert_eq!(finished(&hub, job), 0);
    let paused = sign_in.limited_until().unwrap();
    assert!((7140..=7200).contains(&ahead(paused)), "{}", ahead(paused));

    // An exploration on the organization's key never pauses the sign-in, whatever its model says.
    sign_in.resume();
    hub.state().e2e.model = Value::Null;
    let org = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(org)["state"], "failed");
    assert!(given_back(&hub, org).is_empty() && sign_in.usable());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_that_hits_the_codex_usage_limit_on_an_older_server_fails_as_before_and_still_pauses() {
    let (bench, hub, _host) = ready("explore-codex-limit-old", "pass").await;
    let (runner, _stop, mut stopped, _access, sign_in) = signed_in_runner_with_sign_in(&bench, 600);
    organization_model(&hub, &bench, "openai");
    hub.state().e2e.no_release = true;
    // e2e's line alone, as in job 110: no reset time.
    hub.state().e2e.settings["env"]["SUITE_USAGE_LIMIT"] = json!("silent");
    let job = queue_codex_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    assert_eq!(ended["state"], "failed", "{ended:#}");
    assert!(ended["error"].as_str().unwrap().ends_with("MODEL_PROVIDER_FAILED: model provider failed: The usage limit has been reached"), "{ended:#}");
    assert_eq!(finished(&hub, job), 1);
    let paused = sign_in.limited_until().expect("paused all the same");
    assert!((3540..=3600).contains(&ahead(paused)), "{}", ahead(paused));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_whose_report_came_before_the_codex_usage_limit_sends_it_and_still_pauses() {
    let (bench, hub, _host) = ready("explore-codex-limit-report", "pass").await;
    let (runner, _stop, mut stopped, _access, sign_in) = signed_in_runner_with_sign_in(&bench, 600);
    organization_model(&hub, &bench, "openai");
    hub.state().e2e.settings["env"]["SUITE_USAGE_LIMIT"] = json!("silent");
    hub.state().e2e.settings["env"]["SUITE_USAGE_LIMIT_REPORT"] = json!("1");
    let job = queue_codex_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    // Its report is what it found: the job ends with it, and is not given back.
    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    assert!(done["runId"].is_i64());
    assert!(given_back(&hub, job).is_empty());
    assert!(sign_in.limited_until().is_some() && !sign_in.usable());
}

/// The desktop app's Claude helper (`claude-explore-main.ts`), without Claude: the probe finds a
/// subscription; the bridge takes the start line, says where it listens, answers `/whoami` with the model
/// it was started for, and, asked at `/limit`, says the usage limit as the real one does on a rejected
/// rate-limit event. A request without the token is refused.
const FAKE_CLAUDE_HELPER: &str = r#"
const { createServer } = require('node:http');
const { createInterface } = require('node:readline');
const say = (line) => process.stdout.write(JSON.stringify(line) + '\n');

if (process.argv.includes('--probe')) {
  say({ kind: 'probe', subscription: true, subscriptionType: 'Claude Max' });
  process.exit(0);
}

const lines = createInterface({ input: process.stdin });
lines.once('line', (line) => {
  const { token, model } = JSON.parse(line);
  const server = createServer((request, response) => {
    if (request.headers.authorization !== `Bearer ${token}`) {
      response.writeHead(401);
      return response.end('{"error":"Not this job."}');
    }
    let body = '';
    request.on('data', (chunk) => (body += chunk));
    request.on('end', () => {
      if (request.url === '/limit') say({ kind: 'limited', resetsAt: JSON.parse(body || '{}').resetsAt ?? null });
      response.end(JSON.stringify(request.url === '/whoami' ? { model } : {}));
    });
  });
  server.listen(0, '127.0.0.1', () => say({ kind: 'listening', url: `http://127.0.0.1:${server.address().port}` }));
});
lines.on('close', () => process.exit(0));
"#;

/// A job runner whose desktop app's Claude Code login is a Claude subscription (TEAM-157), run by
/// `FAKE_CLAUDE_HELPER`; and the login.
fn claude_runner(bench: &Bench) -> (hub_desktop_core::jobs::JobRunner, tokio::sync::watch::Receiver<bool>, std::sync::Arc<hub_desktop_core::claude_login::ClaudeLogin>) {
    let helper = bench.data.path().join("fake-claude-helper.cjs");
    std::fs::write(&helper, FAKE_CLAUDE_HELPER).unwrap();
    let helper = hub_desktop_core::helpers::Helper::new("node", vec![helper.to_string_lossy().into_owned()]);
    let login = std::sync::Arc::new(hub_desktop_core::claude_login::ClaudeLogin::new(&bench.data.path().join("claude-state"), Some(helper)));
    let (found, changed) = login.probe(None);
    assert_eq!(found, hub_desktop_core::claude_login::Probed::Subscription("Claude Max".into()));
    assert!(changed && login.usable());
    let folders = hub_desktop_core::headless::Folders::under(bench.data.path());
    let mut options = hub_desktop_core::jobs::JobOptions::new(folders, JobUser::Same);
    options.log_every = Duration::from_millis(200);
    options.look_every = Duration::from_millis(200);
    options.idle_every = Duration::from_millis(100);
    options.claude_login = Some(std::sync::Arc::clone(&login));
    let (stop, stopped) = tokio::sync::watch::channel(false);
    std::mem::forget(stop);

    (hub_desktop_core::jobs::JobRunner::new(std::sync::Arc::clone(bench.desktop.core()), options), stopped, login)
}

/// Queues an exploration on its requester's Claude subscription, as the server hands it.
fn queue_claude_exploration(hub: &FakeHub, model: Option<&str>) -> i64 {
    let job = hub.queue_explore_job("Explore the cart", "http://127.0.0.1:4173", "on");
    let mut state = hub.state();
    let index = state.e2e.jobs.iter().position(|queued| queued["id"] == job).unwrap();

    state.e2e.jobs[index]["modelSource"] = json!("claude-login");
    state.e2e.jobs[index]["model"] = json!(model);
    state.e2e.model = Value::Null;

    job
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_claude_subscription_gets_the_helper_and_its_executor_and_the_token_is_masked() {
    let (bench, hub, _host) = ready("explore-claude", "pass").await;
    let (runner, mut stopped, login) = claude_runner(&bench);
    let job = queue_claude_exploration(&hub, Some("claude-opus-5-5"));

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);
    let log = hub.job_log(job);
    assert_eq!(done["state"], "succeeded", "{done:#} {log:#?}");
    let artifacts = hub.artifacts_of(done["runId"].as_i64().unwrap());
    let seen: Value = serde_json::from_slice(&artifacts[&format!("{RESULT}/attempt-1/downloads/env.json")].1).unwrap();
    let bridge = seen["env"]["TEAM_HUB_CLAUDE_BRIDGE"].as_str().expect("the helper's address and token, for e2e explore").to_string();
    let token = bridge.rsplit('|').next().unwrap().to_string();
    assert!(bridge.starts_with("http://127.0.0.1:") && token.len() == 64, "{bridge}");
    // Nothing of the organization's; the config makes the runner's executor the agent, written beside it.
    assert!(seen["env"].get("TEAM_HUB_MODEL_KEY").is_none(), "{seen:#}");
    let config = seen["config"].as_str().unwrap();
    assert!(config.contains("await import(\"./team-hub-claude-executor.mjs\")") && config.contains("model: \"claude-opus-5-5\", system, tools"), "{config}");
    assert!(!config.contains(&token), "{config}");
    // The helper was started for the job's model, and refuses a request without the token.
    assert!(log.iter().any(|line| line == "helper 200 {\"model\":\"claude-opus-5-5\"}"), "{log:#?}");
    assert!(log.iter().any(|line| line.starts_with("helper without the token 401")), "{log:#?}");
    // The token never shows in the log.
    assert!(log.iter().all(|line| !line.contains(&token)), "{log:#?}");
    assert!(log.iter().any(|line| line == "token ***"), "{log:#?}");
    // Done without the limit: nothing paused.
    assert!(login.usable() && login.limited_until().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_that_hits_the_claude_usage_limit_is_given_back_and_the_subscription_paused_until_it_resets() {
    let (bench, hub, _host) = ready("explore-claude-limit", "pass").await;
    let (runner, mut stopped, login) = claude_runner(&bench);
    let resets_at = chrono::Utc::now().timestamp() + 5400;
    hub.state().e2e.settings["env"]["SUITE_CLAUDE_LIMIT"] = json!(resets_at.to_string());
    let job = queue_claude_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    // Back in the queue, for this computer, until the limit resets; not finished.
    let back = hub.job(job);
    let log = hub.job_log(job);
    let until = hub_desktop_core::sign_in_pause::rfc3339(resets_at);
    assert_eq!(back["state"], "queued", "{back:#} {log:#?}");
    assert_eq!(given_back(&hub, job), vec![json!({ "reason": hub_desktop_core::jobs::CLAUDE_USAGE_LIMIT_GIVEN_BACK, "until": until })]);
    assert_eq!(finished(&hub, job), 0);
    assert!(log.iter().any(|line| line.contains(&format!("takes no explorations on it until {until}"))), "{log:#?}");
    // The default model, as the server's.
    assert!(log.iter().any(|line| line == "helper 200 {\"model\":\"claude-sonnet-5-5\"}"), "{log:#?}");
    // The subscription is paused until then, kept for the app started again; the claims name it no more.
    assert_eq!(login.limited_until(), Some(resets_at));
    assert!(!login.usable() && login.subscription());
    let again = hub_desktop_core::claude_login::ClaudeLogin::new(&bench.data.path().join("claude-state"), None);
    assert_eq!(again.limited_until(), Some(resets_at));

    // Resumed by hand, it is taken again; no time said this time: an hour's back-off.
    login.resume();
    hub.state().e2e.settings["env"]["SUITE_CLAUDE_LIMIT"] = json!("silent");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    assert_eq!(hub.job(job)["state"], "queued");
    let paused = login.limited_until().unwrap();
    assert!((3540..=3600).contains(&ahead(paused)), "{}", ahead(paused));

    // A report that came before the limit is sent, and the subscription paused all the same.
    login.resume();
    hub.state().e2e.settings["env"]["SUITE_CLAUDE_LIMIT_REPORT"] = json!("1");
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let done = hub.job(job);
    assert_eq!(done["state"], "succeeded", "{done:#}");
    assert_eq!(given_back(&hub, job).len(), 2);
    assert!(login.limited_until().is_some() && !login.usable());

    // e2e's report of nothing explored, which it writes when the limit comes before the first step, is not
    // sent: the job is given back all the same.
    login.resume();
    {
        let mut state = hub.state();
        let env = state.e2e.settings["env"].as_object_mut().unwrap();
        env.remove("SUITE_CLAUDE_LIMIT_REPORT");
        env.insert("SUITE_CLAUDE_LIMIT_EMPTY_REPORT".into(), json!("1"));
    }
    let cut_short = queue_claude_exploration(&hub, None);
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let back = hub.job(cut_short);
    assert_eq!(back["state"], "queued", "{back:#} {:#?}", hub.job_log(cut_short));
    assert!(back["runId"].is_null(), "{back:#}");
    assert!(hub.job_log(cut_short).iter().any(|line| line.contains("its empty report is not sent")));
    assert_eq!(given_back(&hub, cut_short).len(), 1);
    assert!(!login.usable());

    // While paused, an exploration on it is not started (the server would not hand it: a race), and it is
    // given back until the pause ends, as the message says.
    let until = hub_desktop_core::sign_in_pause::rfc3339(login.limited_until().unwrap());
    assert!(runner.run_next(&mut stopped).await.unwrap());
    let waiting = hub.job(cut_short);
    assert_eq!(waiting["state"], "queued", "{waiting:#}");
    assert_eq!(given_back(&hub, cut_short)[1], json!({ "reason": hub_desktop_core::jobs::CLAUDE_USAGE_LIMIT_GIVEN_BACK, "until": until }));
    assert!(hub.job_log(cut_short).iter().any(|line| line.contains(hub_desktop_core::claude_login::LIMITED_TO_EXPLORE)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_a_claude_subscription_fails_with_why_on_a_computer_without_one() {
    let (bench, hub, _host) = ready("explore-claude-none", "pass").await;
    let (runner, mut stopped, login) = claude_runner(&bench);
    login.record(hub_desktop_core::claude_login::Probed::Not("Claude Code on this computer signs in with ANTHROPIC_API_KEY, not with a Claude subscription".into()));
    let job = queue_claude_exploration(&hub, None);

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let ended = hub.job(job);
    assert_eq!(ended["state"], "failed", "{ended:#}");
    assert_eq!(ended["error"], hub_desktop_core::claude_login::NOT_AVAILABLE_TO_EXPLORE);
    assert!(given_back(&hub, job).is_empty());
}
