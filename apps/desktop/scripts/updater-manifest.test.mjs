// `node --test apps/desktop/scripts/updater-manifest.test.mjs`: latest.json from the release's files, against the
// fixture update files and signatures in fixtures/updater (version 1.2.3).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { buildManifest } from './updater-manifest.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const fixtures = join(here, 'fixtures/updater');
const script = join(here, 'updater-manifest.mjs');
const signature = (ending) => readFileSync(join(fixtures, `team-hub-desktop-1.2.3-${ending}.sig`), 'utf8').trim();

/** A copy of the fixtures, without the files named. */
function folder(...without) {
  const copy = mkdtempSync(join(tmpdir(), 'updater-manifest-'));

  cpSync(fixtures, copy, { recursive: true });
  without.forEach((name) => rmSync(join(copy, name)));

  return copy;
}

function run(dir, ...args) {
  return spawnSync(process.execPath, [script, dir, '1.2.3', 'jash90/team-hub', ...args], { encoding: 'utf8' });
}

test('every system with an update file and its signature is listed, with the release URL and the signature text', () => {
  const dir = folder();
  const result = run(dir);

  assert.equal(result.status, 0, result.stderr);

  const manifest = JSON.parse(readFileSync(join(dir, 'latest.json'), 'utf8'));
  const download = 'https://github.com/jash90/team-hub/releases/download/desktop-v1.2.3';

  assert.equal(manifest.version, '1.2.3');
  assert.equal(manifest.notes, 'TeamHub desktop 1.2.3. What changed: https://github.com/jash90/team-hub/releases/tag/desktop-v1.2.3');
  assert.match(manifest.pub_date, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
  assert.deepEqual(manifest.platforms, {
    'darwin-aarch64': { signature: signature('macos-arm64.app.tar.gz'), url: `${download}/team-hub-desktop-1.2.3-macos-arm64.app.tar.gz` },
    'darwin-x86_64': { signature: signature('macos-x64.app.tar.gz'), url: `${download}/team-hub-desktop-1.2.3-macos-x64.app.tar.gz` },
    'windows-x86_64': { signature: signature('windows-x64-setup.exe'), url: `${download}/team-hub-desktop-1.2.3-windows-x64-setup.exe` },
    'linux-x86_64': { signature: signature('linux-x64.AppImage'), url: `${download}/team-hub-desktop-1.2.3-linux-x64.AppImage` },
  });
  rmSync(dir, { recursive: true });
});

test('a system missing its signature or its update file is left out, so the rest of the file stays valid', () => {
  const dir = folder('team-hub-desktop-1.2.3-windows-x64-setup.exe.sig', 'team-hub-desktop-1.2.3-macos-x64.app.tar.gz');
  const result = run(dir);

  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(Object.keys(JSON.parse(readFileSync(join(dir, 'latest.json'), 'utf8')).platforms), ['darwin-aarch64', 'linux-x86_64']);
  assert.match(result.stdout, /Not listed.*darwin-x86_64, windows-x86_64/);
  rmSync(dir, { recursive: true });
});

test('an empty signature counts as none', () => {
  const dir = folder();

  writeFileSync(join(dir, 'team-hub-desktop-1.2.3-linux-x64.AppImage.sig'), '\n');
  assert.equal(run(dir).status, 0);
  assert.equal('linux-x86_64' in JSON.parse(readFileSync(join(dir, 'latest.json'), 'utf8')).platforms, false);
  rmSync(dir, { recursive: true });
});

test('without any signature (a build without the signing key) no latest.json is written, and the exit code says so', () => {
  const dir = folder(
    'team-hub-desktop-1.2.3-macos-arm64.app.tar.gz.sig',
    'team-hub-desktop-1.2.3-macos-x64.app.tar.gz.sig',
    'team-hub-desktop-1.2.3-windows-x64-setup.exe.sig',
    'team-hub-desktop-1.2.3-linux-x64.AppImage.sig',
  );
  const result = run(dir);

  assert.equal(result.status, 3);
  assert.match(result.stdout, /no latest\.json/);
  assert.throws(() => readFileSync(join(dir, 'latest.json')));
  rmSync(dir, { recursive: true });
});

test('files of another version are not taken, and the arguments are checked', () => {
  assert.equal(buildManifest({ version: '1.2.4', repository: 'jash90/team-hub', date: 'now', read: (name) => (name.includes('1.2.3') ? 'x' : undefined) }), null);
  assert.equal(spawnSync(process.execPath, [script, fixtures, 'v1.2.3', 'jash90/team-hub'], { encoding: 'utf8' }).status, 2);
  assert.equal(spawnSync(process.execPath, [script, fixtures, '1.2.3', 'not a repository'], { encoding: 'utf8' }).status, 2);
});

test('a signature is taken as its text, without the line break at its end', () => {
  const manifest = buildManifest({
    version: '1.2.3',
    repository: 'someone/fork',
    date: '2026-12-11T10:00:00Z',
    read: (name) => (name === 'team-hub-desktop-1.2.3-linux-x64.AppImage' ? '' : name === 'team-hub-desktop-1.2.3-linux-x64.AppImage.sig' ? 'c2lnbmF0dXJl\n' : undefined),
  });

  assert.deepEqual(manifest, {
    version: '1.2.3',
    notes: 'TeamHub desktop 1.2.3. What changed: https://github.com/someone/fork/releases/tag/desktop-v1.2.3',
    pub_date: '2026-12-11T10:00:00Z',
    platforms: { 'linux-x86_64': { signature: 'c2lnbmF0dXJl', url: 'https://github.com/someone/fork/releases/download/desktop-v1.2.3/team-hub-desktop-1.2.3-linux-x64.AppImage' } },
  });
});
