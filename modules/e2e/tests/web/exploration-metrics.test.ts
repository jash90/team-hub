// How explorations change from run to run, and known paths that may no longer work (TEAM-29): the
// trend on the Tests page (`modules/e2e/web/exploration.ts` `trendOf`, `exploration-report.tsx`
// `ExplorationTrendTable`) and the mark of a stale step in the library (`library.ts` `staleNote`,
// `library.tsx` `StaleMark`), the Polish of both, and the counters of a past exploration in the list.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

// `setLanguage` stores the choice and reloads the page: here it only switches the language.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined, location: { reload: () => undefined } });

const { createElement: h } = await import('react');
const { foundText, shareOf, trendOf } = await import('../../web/exploration.ts');
const { ExplorationRow, ExplorationTrend, ExplorationTrendTable } = await import('../../web/exploration-report.tsx');
const { staleNote } = await import('../../web/library.ts');
const { StaleMark } = await import('../../web/library.tsx');
const { polish } = await import('../../web/pl.ts');
const { setLanguage, t, addTranslations } = await import('../../../../web/src/i18n/index.ts');

type Exploration = Parameters<typeof ExplorationTrendTable>[0]['explorations'][number];

function exploration(id: number, change: Partial<Exploration> = {}): Exploration {
  return {
    id,
    startedAt: `2026-12-0${id}T10:00:00.000Z`,
    goal: 'Explore the cart',
    ended: 'finished',
    issues: 2,
    warnings: 1,
    findingsNotKept: 0,
    steps: 4,
    status: 'failed',
    durationMs: 120_000,
    costUsd: 0.2,
    newFindings: 3,
    repeatedFindings: 0,
    ...change,
  };
}

test('each number of the trend is a share of the largest in it, and its findings a share of new ones', () => {
  const points = trendOf([
    exploration(1, { steps: 8, durationMs: 240_000, costUsd: 0.4, newFindings: 6, repeatedFindings: 0 }),
    exploration(2, { steps: 4, durationMs: null, costUsd: null, newFindings: 1, repeatedFindings: 3 }),
    exploration(3, { steps: 2, durationMs: 60_000, costUsd: 0.1, newFindings: 0, repeatedFindings: 0 }),
  ]);

  assert.deepEqual(
    points.map((point) => [point.id, point.stepsShare, point.durationShare, point.costShare, point.newShare]),
    [
      [1, 1, 1, 1, 1],
      // A number not known has no bar.
      [2, 0.5, 0, 0, 0.25],
      // No findings: no share of new ones.
      [3, 0.25, 0.25, 0.25, null],
    ],
  );
  assert.deepEqual(trendOf([]), []);
  assert.equal(shareOf(5, 0), 0);
  assert.equal(shareOf(null, 10), 0);
  assert.equal(shareOf(20, 10), 1);
});

test('the trend shows each exploration oldest first, with its steps, time, cost and new against repeated findings', () => {
  const html = render(
    h(ExplorationTrendTable, {
      projectKey: 'WEB',
      explorations: [exploration(1, { steps: 8, durationMs: 240_000, costUsd: 0.4, newFindings: 6, repeatedFindings: 0 }), exploration(2, { steps: 4, costUsd: null, newFindings: 1, repeatedFindings: 3 })],
    }),
  );

  assert.match(html, /How explorations change/);
  assert.match(html, /The last 2 explorations, oldest first/);
  assert.ok(html.indexOf('href="/p/WEB/tests?run=1"') < html.indexOf('href="/p/WEB/tests?run=2"'), html);
  assert.match(html, /<th>Steps<\/th><th>Time<\/th><th>Cost<\/th>/);
  assert.match(html, />8<\/span><span class="e2e-trend-bar" aria-hidden="true"><span style="width:100%">/);
  assert.match(html, />4<\/span><span class="e2e-trend-bar" aria-hidden="true"><span style="width:50%">/);
  assert.match(html, /4 min 0 s/);
  assert.match(html, /\$0\.40</);
  // No cost known: a dash, and an empty bar.
  assert.match(html, />–<\/span><span class="e2e-trend-bar" aria-hidden="true"><span style="width:0%"><\/span>/);
  assert.match(html, /title="1 new, 3 repeated"/);
  assert.match(html, />1 \/ 3<\/span><span class="e2e-trend-bar e2e-trend-found" aria-hidden="true"><span style="width:25%">/);

  // No findings: the neutral track, not the amber one of repeated findings; none new: all amber.
  const found = render(
    h(ExplorationTrendTable, {
      projectKey: 'WEB',
      explorations: [exploration(1, { newFindings: 0, repeatedFindings: 0 }), exploration(2, { newFindings: 0, repeatedFindings: 2 })],
    }),
  );
  assert.match(found, />0 \/ 0<\/span><span class="e2e-trend-bar" aria-hidden="true"><\/span>/);
  assert.match(found, />0 \/ 2<\/span><span class="e2e-trend-bar e2e-trend-found" aria-hidden="true"><span style="width:0%">/);

  // One exploration is no trend.
  assert.equal(render(h(ExplorationTrendTable, { projectKey: 'WEB', explorations: [exploration(1)] })), '');
  assert.equal(render(h(ExplorationTrendTable, { projectKey: 'WEB', explorations: [] })), '');
});

test('explorations of the same day are told apart in the trend by their time', () => {
  const html = render(
    h(ExplorationTrendTable, {
      projectKey: 'WEB',
      explorations: [exploration(1, { startedAt: '2026-12-08T08:00:00.000Z' }), exploration(2, { startedAt: '2026-12-08T15:00:00.000Z' })],
    }),
  );
  const label = (id: number) => html.match(new RegExp(`href="/p/WEB/tests\\?run=${id}"[^>]*>([^<]+)<`))?.[1];

  assert.ok(label(1) && label(2), html);
  assert.notEqual(label(1), label(2));
});

test('the trend holds its place while it loads, and says when it could not be loaded', () => {
  const trend = (change: object) => ({ data: undefined, error: null, ...change });
  const explorations = [exploration(1), exploration(2)];

  // Loading, for a list that has a trend: a placeholder in the trend's panel.
  const loading = render(h(ExplorationTrend, { trend: trend({}), listed: 2, projectKey: 'WEB' }));
  assert.match(loading, /class="panel e2e-trend"/);
  assert.match(loading, /skeleton/);
  // A list of one has no trend: nothing to hold a place for, nor to fail.
  assert.equal(render(h(ExplorationTrend, { trend: trend({}), listed: 1, projectKey: 'WEB' })), '');
  assert.equal(render(h(ExplorationTrend, { trend: trend({ error: 'Server down' }), listed: 1, projectKey: 'WEB' })), '');

  assert.match(render(h(ExplorationTrend, { trend: trend({ error: 'Server down' }), listed: 2, projectKey: 'WEB' })), /Server down/);
  // A reload that failed keeps the trend loaded before.
  const kept = render(h(ExplorationTrend, { trend: trend({ data: { explorations }, error: 'Server down' }), listed: 2, projectKey: 'WEB' }));
  assert.match(kept, /How explorations change/);
  assert.doesNotMatch(kept, /Server down/);
});

test('an exploration says how many of its findings are new and how many repeated, when it has any', () => {
  assert.deepEqual(foundText({ newFindings: 2, repeatedFindings: 1 }), ['{new} new, {repeated} repeated', { new: 2, repeated: 1 }]);
  assert.equal(foundText({ newFindings: 0, repeatedFindings: 0 }), null);
});

test('the counters of an exploration agree with their number, in English and in Polish (TEAM-193)', () => {
  const says = (count: number, issues: string, warnings: string, steps: string) => {
    const html = render(h(ExplorationRow, { projectKey: 'WEB', item: exploration(1, { issues: count, warnings: count, steps: count }) }));

    for (const text of [`>${issues}<`, `>${warnings}<`, ` · ${steps} · `]) {
      assert.ok(html.includes(text), `${text} in ${html}`);
    }
  };

  says(1, '1 issue', '1 warning', '1 step');
  says(2, '2 issues', '2 warnings', '2 steps');

  addTranslations(polish);
  setLanguage('pl');
  try {
    // A defect the exploration found (`błąd`), not an issue of the project (`zadanie`).
    says(1, '1 błąd', '1 uwaga', '1 krok');
    says(2, '2 błędy', '2 uwagi', '2 kroki');
    says(5, '5 błędów', '5 uwag', '5 kroków');
  } finally {
    setLanguage('en');
  }
});

test('a step whose last use failed is marked stale with when, and links the run of that use while it is kept', () => {
  assert.equal(staleNote({ staleAt: null }), null);
  assert.deepEqual(staleNote({ staleAt: '2026-12-09T10:00:22.700Z' })?.[1], { date: '2026-12-09T10:00:22.700Z' });

  const marked = render(h(StaleMark, { projectKey: 'WEB', step: { staleAt: '2026-12-09T10:00:22.700Z', staleRunId: 41 } }));
  assert.match(marked, /class="e2e-library-stale"/);
  assert.match(marked, />stale</);
  assert.match(marked, /title="It failed the last time it was used, on [^"]+: the path may no longer work\. The mark goes once a later use passes\."/);
  assert.match(marked, /href="\/p\/WEB\/tests\?run=41"[^>]*>failed run</);
  // Its run deleted, the mark stays without a link.
  const runless = render(h(StaleMark, { projectKey: 'WEB', step: { staleAt: '2026-12-09T10:00:22.700Z', staleRunId: null } }));
  assert.match(runless, />stale</);
  assert.doesNotMatch(runless, /href=/);
  assert.equal(render(h(StaleMark, { projectKey: 'WEB', step: { staleAt: null, staleRunId: null } })), '');
});

test('the trend and the stale mark read in Polish', () => {
  addTranslations(polish);
  setLanguage('pl');
  try {
    const [found, values] = foundText({ newFindings: 2, repeatedFindings: 1 }) ?? ['', {}];
    assert.equal(t(found, values), 'nowe: 2, powtórzone: 1');
    assert.equal(t('stale'), 'nieaktualny');
    assert.equal(t('How explorations change'), 'Jak zmieniają się eksploracje');
    const [note] = staleNote({ staleAt: '2026-12-09T10:00:22.700Z' }) ?? [''];
    assert.ok(polish[note], note);

    const html = render(h(ExplorationTrendTable, { projectKey: 'WEB', explorations: [exploration(1), exploration(2)] }));
    for (const phrase of ['Ostatnie eksploracje (2), od najstarszej', 'Kroki', 'Czas', 'Koszt', 'Znaleziska nowe / powtórzone']) {
      assert.ok(html.includes(phrase), `${phrase} in ${html}`);
    }
  } finally {
    setLanguage('en');
  }
});
