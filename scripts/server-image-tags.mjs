#!/usr/bin/env node
// The tags the image of a server version gets, one a line, from the server's tags in the repository:
//
//   printf 'server-v1.0.0\nserver-v1.0.1\n' | node scripts/server-image-tags.mjs 1.0.1
//
// Those that move, `latest` to the newest version of all and `1.0` to the newest 1.0.x, and then its own
// number, which no other version gets. Publishing an older version moves neither back. The number is
// the last to be pushed: once it is there, the release is whole, and the workflow refuses it a second time.
import { readFileSync } from 'node:fs';

const version = process.argv[2];
const parts = (text) => text.split('.').map(Number);
const [major, minor, patch] = parts(version);

const newer = readFileSync(0, 'utf8')
  .split('\n')
  .map((line) => /^(?:refs\/tags\/)?server-v(\d+\.\d+\.\d+)$/.exec(line.trim())?.[1])
  .filter((released) => released !== undefined)
  .map(parts)
  .filter(([a, b, c]) => (a - major || b - minor || c - patch) > 0);

const tags = [];

if (newer.length === 0) {
  tags.push('latest');
}

if (!newer.some(([a, b]) => a === major && b === minor)) {
  tags.push(`${major}.${minor}`);
}

console.log([...tags, version].join('\n'));
