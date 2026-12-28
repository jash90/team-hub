// `node --test scripts/server-release.test.mjs`: which versions the release of the server lets through
// (check-server-version.mjs), which tags its image and the runner's get (server-image-tags.mjs), and
// what the workflow publishes and when (.github/workflows/server-release.yml).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(new URL('.', import.meta.url));

/** The files that state the version, in which the server is 1.2.3 and the workspace 0.1.0. */
const consistent = {
  'crates/hub-server/Cargo.toml': '[package]\nname = "hub-server"\n# Its own.\nversion = "1.2.3"\n\n[dependencies]\ntower = { version = "0.5" }\n',
  'Cargo.lock': 'version = 4\n\n[[package]]\nname = "hub-core"\nversion = "0.1.0"\n\n[[package]]\nname = "hub-server"\nversion = "1.2.3"\ndependencies = [\n "axum",\n]\n',
  'CHANGELOG.md': '# TeamHub server\n\nAn introduction.\n\n## 1.2.3\n\n### New\n\n- A thing.\n\n## 1.2.2\n',
  'deploy/compose.yml': 'services:\n  team-hub:\n    image: hub:${TEAM_HUB_VERSION:-1.2.3}\n  runner:\n    image: runner:${TEAM_HUB_VERSION:-1.2.3}\n',
};

/** What the check says of these files, some of them replaced, when it is asked for `tag`. */
function check(tag, replaced = {}) {
  const root = mkdtempSync(join(tmpdir(), 'server-version-'));

  mkdirSync(join(root, 'scripts'));
  cpSync(join(here, 'check-server-version.mjs'), join(root, 'scripts/check-server-version.mjs'));

  for (const [file, text] of Object.entries({ ...consistent, ...replaced })) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), text);
  }

  const result = spawnSync(process.execPath, [join(root, 'scripts/check-server-version.mjs'), ...(tag === undefined ? [] : [tag])], { encoding: 'utf8' });
  rmSync(root, { recursive: true });

  return result;
}

test('files that agree pass, and the version is the last line', () => {
  for (const tag of [undefined, '', 'server-v1.2.3']) {
    const result = check(tag);

    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trimEnd().split('\n').at(-1), '1.2.3');
  }
});

test('a tag of another version, or of none, is refused', () => {
  assert.match(check('server-v1.2.4').stderr, /Cargo\.toml says 1\.2\.3, not 1\.2\.4/);

  for (const tag of ['server-v1.2', 'server-v1.2.3-rc.1', 'desktop-v1.2.3', 'v1.2.3', 'server-v']) {
    const result = check(tag);

    assert.equal(result.status, 1, tag);
    assert.match(result.stderr, new RegExp(`"${tag}" is not a version of the form 1\\.2\\.3`));
  }
});

test('a file that says another version, or none, is named', () => {
  const others = {
    'crates/hub-server/Cargo.toml': '[package]\nname = "hub-server"\nversion.workspace = true\n\n[dependencies]\ntower = { version = "0.5" }\n',
    'Cargo.lock': consistent['Cargo.lock'].replace('version = "1.2.3"', 'version = "1.2.2"'),
    'CHANGELOG.md': consistent['CHANGELOG.md'].replace('## 1.2.3\n\n### New\n\n- A thing.\n\n', ''),
    'deploy/compose.yml': consistent['deploy/compose.yml'].replace('runner:${TEAM_HUB_VERSION:-1.2.3}', 'runner:${TEAM_HUB_VERSION:-1.2.2}'),
  };

  for (const [file, text] of Object.entries(others)) {
    const result = check('server-v1.2.3', { [file]: text });

    assert.equal(result.status, 1, file);
    assert.equal(result.stderr.trimEnd().split('\n').length, 1, result.stderr);
    assert.ok(result.stderr.includes(`${file}`), result.stderr);
  }

  assert.match(check(undefined, { 'deploy/compose.yml': 'services: {}\n' }).stderr, /deploy\/compose\.yml says undefined, not 1\.2\.3/);
});

/** The tags of the image of `version`, when the repository has these tags of the server. */
function tags(version, ...released) {
  const result = spawnSync(process.execPath, [join(here, 'server-image-tags.mjs'), version], { encoding: 'utf8', input: released.map((other) => `refs/tags/server-v${other}\n`).join('') });

  assert.equal(result.status, 0, result.stderr);

  return result.stdout.trimEnd().split('\n');
}

// The version is the last in each of these: pushed last, it says that the release is whole.
test('the newest version of all is the latest', () => {
  assert.deepEqual(tags('1.0.0', '1.0.0'), ['latest', '1.0', '1.0.0']);
  assert.deepEqual(tags('1.0.10', '1.0.0', '1.0.9', '1.0.10'), ['latest', '1.0', '1.0.10']);
  assert.deepEqual(tags('1.10.0', '1.9.3', '1.10.0'), ['latest', '1.10', '1.10.0']);
});

test('a version older than another moves nothing that is newer', () => {
  assert.deepEqual(tags('1.0.2', '1.0.1', '1.0.2', '1.1.0'), ['1.0', '1.0.2']);
  assert.deepEqual(tags('1.9.9', '1.9.9', '2.0.0'), ['1.9', '1.9.9']);
  // The first one failed, and is run again after the second.
  assert.deepEqual(tags('1.0.0', '1.0.0', '1.0.1'), ['1.0.0']);
});

test('a tag that is not a version counts for nothing', () => {
  assert.deepEqual(tags('1.0.0', '1.0.0', '2.0.0-rc.1', '3', ''), ['latest', '1.0', '1.0.0']);
});

/** The release workflow without its comments, and its parts: what is under each of its keys, and under each job. */
const read = (file) => readFileSync(join(here, '..', file), 'utf8');
const workflow = read('.github/workflows/server-release.yml').replace(/^\s*#.*\n/gm, '');
const under = (text, indent) => Object.fromEntries(text.split(new RegExp(`^ {${indent}}(?=[\\w-]+:)`, 'm')).slice(1).map((part) => [part.slice(0, part.indexOf(':')), part.slice(part.indexOf(':') + 1)]));
const top = under(workflow, 0);
const jobs = under(top.jobs, 2);

test('only a tag of the server reaches the job that publishes', () => {
  // A push is one of a tag: with `branches` beside `tags` a branch would start it too.
  assert.deepEqual(Object.keys(under(top.on, 2)), ['push', 'pull_request', 'workflow_dispatch']);
  assert.equal(under(top.on, 2).push.trim(), "tags: ['server-v*']");
  assert.match(jobs.publish, /^ {4}if: github\.event_name == 'push' && startsWith\(github\.ref, 'refs\/tags\/server-v'\)$/m);

  // No other job may write, sign in to a registry or push, whatever started it.
  assert.equal(top.permissions.trim(), 'contents: read');
  assert.deepEqual(Object.keys(jobs), ['version', 'image', 'publish']);
  assert.equal(workflow.match(/: write\b/g).length, 1);
  assert.match(jobs.publish, /^ {6}packages: write$/m);

  for (const job of ['version', 'image']) {
    assert.doesNotMatch(jobs[job], /login|docker push|push: true|imagetools|secrets\./, job);
  }
});

test('nothing is published unless the images of the server and of the runner are all right', () => {
  // A needed job that failed skips this one: no `always()` or `!cancelled()` stands in its condition.
  assert.match(jobs.publish, /^ {4}needs: \[version, image\]$/m);
  assert.match(jobs.image, /^ {8}image: \[team-hub, team-hub-runner\]$/m);
  assert.match(jobs.image, /^ {8}arch: \[amd64, arm64\]$/m);
  assert.doesNotMatch(workflow, /continue-on-error/);
});

test("the runner's images are published first, and the server's version last of all", () => {
  assert.equal(jobs.publish.match(/for image in "\$RUNNER_IMAGE" "\$IMAGE"; do/g).length, 2);
  assert.equal(jobs.publish.match(/for image in/g).length, 2);
  assert.ok(jobs.publish.indexOf('docker push') < jobs.publish.indexOf('imagetools create'));
  assert.equal(tags('1.0.0', '1.0.0').at(-1), '1.0.0');
});

test('the published runner is built without Claude Code and looked at as the file it is published from', () => {
  assert.match(jobs.image, /image: team-hub-runner\n\s+dockerfile: apps\/runner\/Dockerfile\n\s+arguments: CLAUDE_CODE=fetched\n/);
  assert.match(jobs.image, /build-args: \$\{\{ matrix\.arguments \}\}/);
  assert.ok(jobs.image.indexOf('docker save --output "$FILE" "$LOCAL"') < jobs.image.indexOf('scripts/check-runner-image.sh "$LOCAL" "$FILE"'));
  assert.ok(jobs.image.indexOf('scripts/check-runner-image.sh') < jobs.image.indexOf('upload-artifact'));

  // Who builds the image without saying anything gets Claude Code in it, as before.
  assert.match(read('apps/runner/Dockerfile'), /^ARG CLAUDE_CODE=bundled$/m);
});

/** What the check of the runner's image says of a file with these layers, each a list of the paths in it. */
function checkLayers(...layers) {
  const root = mkdtempSync(join(tmpdir(), 'runner-layers-'));
  const names = layers.map((paths, index) => {
    for (const path of paths) {
      mkdirSync(dirname(join(root, `${index}`, path)), { recursive: true });
      writeFileSync(join(root, `${index}`, path), '');
    }

    assert.equal(spawnSync('tar', ['-cf', join(root, `layer-${index}`), '-C', join(root, `${index}`), '.']).status, 0);

    return `layer-${index}`;
  });

  writeFileSync(join(root, 'manifest.json'), JSON.stringify([{ RepoTags: null, Layers: names }]));
  assert.equal(spawnSync('tar', ['-cf', join(root, 'image.tar'), '-C', root, 'manifest.json', ...names]).status, 0);

  // There is no Docker at this address, so the check ends after the layers.
  const env = { ...process.env, DOCKER_HOST: `unix://${root}/none` };
  const result = spawnSync(join(here, 'check-runner-image.sh'), ['none', join(root, 'image.tar')], { encoding: 'utf8', env });
  rmSync(root, { recursive: true });

  return result;
}

test('Claude Code in any layer is found, one that a later layer removes again among them', () => {
  const modules = 'app/sidecar/node_modules';
  const found = /::error::the image has Claude Code in a layer/;

  for (const path of [`${modules}/@anthropic-ai/claude-agent-sdk/sdk.mjs`, `${modules}/@anthropic-ai/claude-agent-sdk-linux-x64/claude`, 'usr/local/bin/claude', 'root/.npm/_cacache/content-v2/sha512/00/11/22']) {
    const result = checkLayers([path], [`${dirname(path)}/.wh.${path.split('/').at(-1)}`], ['app/hub-runner']);

    assert.equal(result.status, 1, path);
    assert.match(result.stdout, found, path);
  }

  const without = checkLayers([`${modules}/zod/index.js`], ['app/hub-runner']).stdout;
  assert.match(without, /^ok {2}no Claude Code in 2 layers/m);
  assert.doesNotMatch(without, found);
});

test('the compose file starts the runner that was released with the server', () => {
  const compose = read('deploy/compose.yml');

  assert.match(compose, /^ {4}image: ghcr\.io\/jash90\/team-hub-runner:\$\{TEAM_HUB_VERSION:-\d+\.\d+\.\d+\}$/m);
  assert.doesNotMatch(compose, /^\s*(build|pull_policy):/m);
});
