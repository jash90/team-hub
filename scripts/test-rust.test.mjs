import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./test-rust.sh', import.meta.url));

test('Rust tests get a private path and clean it even when cargo fails', { skip: process.platform === 'win32' }, (t) => {
  const base = mkdtempSync(join(tmpdir(), 'rust tests '));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  writeFileSync(join(base, 'cargo'), `#!/bin/sh
set -eu
test "$TMPDIR" = "$TMP" && test "$TMPDIR" = "$TEMP" || exit 1
touch "$TMPDIR/file"
printf '%s\\n' "$TMPDIR" "$@"
exit "$RESULT"
`, { mode: 0o755 });
  for (const status of [0, 42]) {
    const env = { ...process.env, PATH: base + ':' + process.env.PATH, TMPDIR: base + '/', RESULT: String(status) };
    const run = spawnSync(script, ['--locked', 'two words'], { env, encoding: 'utf8' });
    assert.equal(run.status, status, run.stderr);
    const [scratch, ...args] = run.stdout.trimEnd().split('\n');
    assert.ok(scratch.startsWith(base + '/th.'));
    assert.deepEqual(args, ['test', '--locked', 'two words']);
    assert.ok(!existsSync(scratch));
    assert.ok(existsSync(base));
  }
});
