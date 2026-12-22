// Sizes of files as people read them (`web/src/bytes.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { bytesToGb, bytesToMb, changesQuota, formatBytes, gbToBytes, mbToBytes, optionalBytes, share } from '../src/bytes.ts';

const GB = 1024 ** 3;

test('a size is written in the largest unit it fills, with one decimal at most', () => {
  assert.equal(formatBytes(0), '0 B');
  assert.equal(formatBytes(1023), '1023 B');
  assert.equal(formatBytes(1024), '1 KB');
  assert.equal(formatBytes(1536 * 1024), '1.5 MB');
  assert.equal(formatBytes(5 * GB), '5 GB');
  assert.equal(formatBytes(2.25 * GB), '2.3 GB');
  assert.equal(formatBytes(3 * 1024 * GB), '3 TB');
  assert.equal(formatBytes(1.25 * GB, 'en-GB', 2), '1.25 GB', 'a limit reads as it was typed');
  assert.equal(formatBytes(-5), '0 B', 'never below nothing');
});

test('in Polish the decimals follow a comma', () => {
  assert.equal(formatBytes(1.5 * GB, 'pl-PL'), '1,5 GB');
});

test('a field of gigabytes reads a number with a dot or a comma', () => {
  assert.equal(gbToBytes('5'), 5 * GB);
  assert.equal(gbToBytes(' 1,5 '), 1.5 * GB);
  assert.equal(gbToBytes('0.5'), 0.5 * GB);
  assert.equal(gbToBytes('0'), 0);

  for (const refused of ['', '-1', 'five', '1.', '1e3', '2 GB', '1,000', '1.000']) {
    assert.equal(gbToBytes(refused), null, refused);
  }

  assert.equal(bytesToGb(5 * GB), '5');
  assert.equal(bytesToGb(1.5 * GB), '1.5');
});

test('gigabytes are written with the decimals of the language, and read back as the same bytes', () => {
  for (const [bytes, english, polish] of [[5 * GB, '5', '5'], [1.5 * GB, '1.5', '1,5'], [0.25 * GB, '0.25', '0,25'], [2048 * GB, '2048', '2048']] as const) {
    assert.deepEqual([bytesToGb(bytes, 'en-GB'), bytesToGb(bytes, 'pl-PL')], [english, polish]);
    assert.deepEqual([gbToBytes(english), gbToBytes(polish)], [bytes, bytes]);
  }

  assert.equal(bytesToGb(5_000_000_000, 'pl-PL'), '4,66', 'at most two decimals');
});

test('a field of megabytes, and a limit left empty for none of its own', () => {
  assert.equal(mbToBytes('200'), 200 * 1024 * 1024);
  assert.equal(mbToBytes('0,5'), 512 * 1024);
  assert.equal(bytesToMb(200 * 1024 * 1024), '200');
  assert.equal(bytesToMb(2 * GB), '2048');

  assert.equal(optionalBytes('  ', mbToBytes), null);
  assert.equal(optionalBytes('50', mbToBytes), 50 * 1024 * 1024);
  assert.equal(optionalBytes('1,5', gbToBytes), 1.5 * GB);
  assert.equal(optionalBytes('fifty', mbToBytes), undefined);
  assert.equal(optionalBytes('-1', gbToBytes), undefined);
});

test('how full a quota is stays between empty and full', () => {
  assert.equal(share(0, 100), 0);
  assert.equal(share(25, 100), 0.25);
  assert.equal(share(150, 100), 1, 'past the quota is full');
  assert.equal(share(1, 0), 1, 'a quota of nothing is full once anything is kept');
  assert.equal(share(0, 0), 0);
});

test('a quota can be saved when it differs, or to keep the default value as its own', () => {
  const byDefault = { quotaBytes: 5 * GB, customQuota: false };
  const own = { quotaBytes: 5 * GB, customQuota: true };

  assert.equal(changesQuota(byDefault, 5 * GB), true, 'the default value, pinned so a new default leaves it alone');
  assert.equal(changesQuota(byDefault, 6 * GB), true);
  assert.equal(changesQuota(own, 5 * GB), false, 'its own quota already');
  assert.equal(changesQuota(own, 6 * GB), true);
  assert.equal(changesQuota(byDefault, null), false, 'not a number');
});
