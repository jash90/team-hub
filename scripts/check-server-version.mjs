#!/usr/bin/env node
// One version of the server, in every file that states it.
//
//   node scripts/check-server-version.mjs                    are the files consistent?
//   node scripts/check-server-version.mjs server-v1.0.0      … and is that the version?
//
// Prints the version on the last line and exits 0, or says what differs and exits 1. CI asks the
// first question on every pull request; the release workflow asks the second before it builds.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const read = (file) => readFileSync(fileURLToPath(new URL(`../${file}`, import.meta.url)), 'utf8');

/** `version = "…"` of the `[package]` table. The workspace's version is not the server's. */
const manifest = read('crates/hub-server/Cargo.toml').split(/^\[/m).find((part) => part.startsWith('package]'));
const locked = read('Cargo.lock').split('[[package]]').find((part) => /^name = "hub-server"$/m.test(part));

/** What starts when .env names no version: the server's image, and the runner built from the source of it. */
const started = new Set(Array.from(read('deploy/compose.yml').matchAll(/\$\{TEAM_HUB_VERSION:-([^}]*)\}/g), (found) => found[1]));

const stated = [
  ['crates/hub-server/Cargo.toml', manifest?.match(/^version = "([^"]+)"/m)?.[1]],
  ['Cargo.lock (hub-server)', locked?.match(/^version = "([^"]+)"/m)?.[1]],
  // The newest version comes first, so a release cannot go out with the changes of the one before.
  ['CHANGELOG.md (its first version)', read('CHANGELOG.md').match(/^## (.+)$/m)?.[1]],
  ['deploy/compose.yml', [...started].join(' and ') || undefined],
];

const tag = process.argv[2];
const version = tag ? tag.replace(/^server-v/, '') : stated[0][1];
const problems = [];

if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) {
  problems.push(`"${tag ?? version}" is not a version of the form 1.2.3 (a tag is server-v1.2.3)`);
}

for (const [file, found] of stated) {
  console.log(`${found === version ? 'ok ' : 'NOT'}  ${String(found).padEnd(10)} ${file}`);

  if (found !== version) {
    problems.push(`${file} says ${found}, not ${version}`);
  }
}

if (problems.length > 0) {
  for (const problem of problems) {
    console.error(`::error::${problem}`);
  }

  process.exit(1);
}

console.log(version);
