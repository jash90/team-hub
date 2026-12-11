import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

// Long text with no spaces (an error's JSON, a URL, a branch name) and long names stay inside their box (TEAM-110).
const app = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
const agents = readFileSync(new URL('../../modules/agents/web/styles.css', import.meta.url), 'utf8');

/** The declarations of the rule whose selector is exactly `selector`. */
function rule(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return css.match(new RegExp(`\\n${escaped} \\{([^}]*)\\}`))?.[1] ?? assert.fail(`no rule ${selector}`);
}

test('a note wraps a long message inside its box, and an error’s icon stays at the first line', () => {
  assert.match(rule(app, '.note-error'), /align-items: flex-start;/);
  assert.match(rule(app, '.note > .icon'), /flex: none;/);
  const text = rule(app, '.note > span');
  assert.match(text, /min-width: 0;/);
  assert.match(text, /overflow-wrap: anywhere;/);
});

test('a long epic name ends in an ellipsis inside the issue side panel', () => {
  assert.match(rule(app, '.epic-field'), /max-width: 100%;/);
  assert.match(rule(app, '.epic-field > .issue-key'), /flex: none;/);
  assert.match(rule(app, '.epic-field > .picker'), /min-width: 0;/);
  assert.match(rule(app, '.epic-field .picker-value .epic-chip'), /max-width: 100%;/);
});

test('a run’s status lines and facts wrap a long branch name instead of running past the card', () => {
  assert.match(rule(agents, '.agents-status,\n.agents-tools'), /overflow-wrap: anywhere;/);
  const facts = rule(agents, '.agents-facts span,\n.agents-facts a');
  assert.match(facts, /min-width: 0;/);
  assert.match(facts, /overflow-wrap: anywhere;/);
});
