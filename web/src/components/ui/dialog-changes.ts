/** Buttons in a dialog that open or show something and set no value. */
const OPENERS = '[aria-haspopup], [aria-expanded], [role="tab"], .editor-tabs, .suggest-input';

/**
 * Whether this event in a dialog, or in a list open over it, puts something of the person's in it: a
 * typed text or a chosen value. The words that only filter a list are not kept, so they do not count.
 */
export function changesDialog({ type, key, target }: { type: string; key?: string; target: EventTarget }): boolean {
  const inside = (selector: string) => (target as Element).closest(selector) !== null;

  if (type === 'input') {
    return !inside('.popover');
  }

  // Enter in the field that filters a list takes the option under the cursor.
  if (type === 'keydown') {
    return key === 'Enter' && inside('.popover, [role="combobox"]');
  }

  return inside('[role="option"]') || (inside('.dialog-body button') && !inside(OPENERS));
}
