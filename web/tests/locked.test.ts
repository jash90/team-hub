// Locked Confluence elements in Markdown (`web/src/locked.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { lockedElement } from '../src/locked.ts';

test('a link target or a code class names a locked element', () => {
  assert.deepEqual(lockedElement('confluence-locked:jira:0123456789abcdef'), { name: 'jira', hash: '0123456789abcdef' });
  assert.deepEqual(lockedElement('language-confluence-locked:toc:fedcba9876543210'), { name: 'toc', hash: 'fedcba9876543210' });
  assert.deepEqual(lockedElement(['hljs', 'language-confluence-locked:adf-extension:00000000ffffffff']), { name: 'adf-extension', hash: '00000000ffffffff' });
});

test('anything else names none', () => {
  for (const other of [null, undefined, '', 'https://example.com', 'language-python', 'confluence-locked', 'confluence-locked:toc', 'confluence-locked:toc:XYZ', 'confluence-locked:toc:0123456789abcdef0', 'javascript:confluence-locked:toc:0123456789abcdef', 'confluence-locked:a b:0123456789abcdef']) {
    assert.equal(lockedElement(other), null, String(other));
  }
});
