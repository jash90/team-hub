// `node --test scripts/server-release.test.mjs`: which versions the release of the server lets through
// (check-server-version.mjs), and which tags its image gets (server-image-tags.mjs).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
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
