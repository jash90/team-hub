// The New space dialog (`modules/wiki/web/dialogs.tsx`): while the chosen way of a module is at
// work (an import from Confluence under way, TEAM-65), nothing switches away from it or closes the
// dialog, so the space it makes still opens and what it left out is still said.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

// The shared controls listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ChosenSourceDialog, SpaceSourceChoices, closeUnlessBusy } = await import('../../web/dialogs.tsx');
const { Dialog } = await import('../../../../web/src/components/ui.tsx');

const sources = [{ id: 'confluence', label: () => 'From Confluence', description: () => 'A space of Confluence’s.' }];
const choices = (disabled: boolean) => render(h(SpaceSourceChoices, { sources, chosen: 'confluence', onChoose: () => undefined, disabled }));

test('the ways to start a space are locked while the chosen one is at work, and open otherwise', () => {
  const busy = choices(true);

  // One fieldset holds every radio, so disabling it disables them all.
  assert.match(busy, /^<fieldset[^>]*disabled=""[^>]*>/);
  assert.equal(busy.match(/<input type="radio"/g)?.length, 2);
  assert.equal(busy.match(/<fieldset/g)?.length, 1);
  assert.match(busy, /From Confluence/);
  assert.match(busy, /Empty space/);

  assert.doesNotMatch(choices(false), /disabled/);
});

test('the dialog does not close on its own while the chosen way is at work', () => {
  let closed = 0;
  const close = () => (closed += 1);

  closeUnlessBusy(true, close)();
  assert.equal(closed, 0);

  closeUnlessBusy(false, close)();
  assert.equal(closed, 1);
});

type Element = { type: unknown; props: Record<string, unknown> & { children?: unknown } };

// The elements under `element`, itself first, found by what they are rather than where they sit.
function* elements(element: unknown): Generator<Element> {
  if (Array.isArray(element)) {
    for (const child of element) {
      yield* elements(child);
    }
  } else if (element && typeof element === 'object' && 'props' in element) {
    yield element as Element;
    yield* elements((element as Element).props.children);
  }
}

test('the dialog of a chosen way keeps its choices, Cancel and its closing locked while the way is at work', () => {
  for (const busy of [true, false]) {
    let closed = 0;
    let given: Record<string, unknown> | null = null;
    const onClose = () => (closed += 1);
    const onBusy = () => undefined;
    const source = { ...sources[0], render: (props: Record<string, unknown>) => ((given = props), null) };

    // It uses no hooks, so it is called as it stands and what it returns is read.
    const dialog = ChosenSourceDialog({ sources, source, busy, onChoose: () => undefined, onBusy, onClose }) as unknown as Element;
    const cancel = dialog.props.footer as Element;
    const choices = [...elements(dialog.props.children)].find((element) => element.type === SpaceSourceChoices);

    assert.equal(dialog.type, Dialog);
    assert.equal(cancel.props.disabled, busy);
    assert.equal(choices?.props.disabled, busy);

    (dialog.props.onClose as () => void)();
    (cancel.props.onClick as () => void)();
    assert.equal(closed, busy ? 0 : 2);

    // The way itself still closes the dialog when it is done, and says when it is at work.
    assert.equal(given?.onClose, onClose);
    assert.equal(given?.onBusy, onBusy);
  }
});

test('the New space dialog hands the busy signal of the chosen way to the lock of its dialog', () => {
  // The dialog keeps the signal in its own state, which a render to markup cannot change, so the
  // wiring is read from the source: the way says it is at work, and the dialog it sits in locks.
  const source = readFileSync(new URL('../../web/dialogs.tsx', import.meta.url), 'utf8').replace(/\s+/g, ' ');
  const dialog = source.match(/export function NewSpaceDialog\(.*?(?= export function |$)/)?.[0] ?? '';
  const chosen = dialog.match(/<ChosenSourceDialog .*?\/>/)?.[0] ?? '';

  assert.match(dialog, /const \[sourceBusy, setSourceBusy\] = useState\(false\);/);
  assert.match(chosen, / busy=\{sourceBusy\} /);
  assert.match(chosen, / onBusy=\{setSourceBusy\} /);
});
