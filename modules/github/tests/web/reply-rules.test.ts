// What a pull request's page lets a person send (`modules/github/web/reply-rules.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { whyNoVerdict } from '../../web/reply-rules.ts';

test('somebody else’s open pull request can be approved or sent back', () => {
  assert.equal(whyNoVerdict({ state: 'open', author: 'octocat' }, 'mona'), null);
  assert.equal(whyNoVerdict({ state: 'open', author: null }, 'mona'), null, 'an author whose account is gone');
});

test('a closed or merged pull request takes no verdict', () => {
  for (const state of ['closed', 'merged'] as const) {
    assert.equal(whyNoVerdict({ state, author: 'octocat' }, 'mona'), 'Only an open pull request can be approved or have changes requested');
  }
});

test('one’s own pull request takes no verdict, whatever the case of the login', () => {
  assert.equal(whyNoVerdict({ state: 'open', author: 'OctoCat' }, 'octocat'), 'You cannot approve your own pull request');
});
