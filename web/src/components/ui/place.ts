type Box = { top: number; bottom: number; left: number; right: number };
type Size = { width: number; height: number };

/** Where a panel goes: under its anchor, over it when only there it fits, else as low as the screen lets it be seen whole. */
export function besideAnchor(anchor: Box, panel: Size, screen: Size, align: 'start' | 'end'): { top: number; left: number } {
  const margin = 8;
  const left = align === 'end' ? anchor.right - panel.width : anchor.left;
  const over = anchor.top - panel.height - 4;
  const under = anchor.bottom + 4;
  const lowest = Math.max(margin, screen.height - panel.height - margin);

  return {
    top: under > lowest && over > margin ? over : Math.min(under, lowest),
    left: Math.max(margin, Math.min(left, screen.width - panel.width - margin)),
  };
}

/**
 * Calls `place` whenever what is on the screen may have moved: a scroll of the page or of any box in
 * it, and a new size of the window, as when a phone is turned. A scroll inside `panel` moves nothing else.
 */
export function whileMoving(panel: Node, place: () => void, view: Window = window): () => void {
  const onScroll = (event: Event) => {
    if (!panel.contains(event.target as Node)) {
      place();
    }
  };

  // A scroll event does not bubble: only capture hears the boxes inside the page.
  view.addEventListener('scroll', onScroll, { capture: true });
  view.addEventListener('resize', place);

  return () => {
    view.removeEventListener('scroll', onScroll, { capture: true });
    view.removeEventListener('resize', place);
  };
}

/** How far a notice `height` high rises from the bottom of the screen, so as not to lie on `buttons`. */
export function noticeLift(buttons: Pick<Box, 'top' | 'bottom'> | undefined, height: number, screen: number): number {
  const margin = 12;

  if (!buttons || buttons.top >= screen || screen - buttons.bottom >= height + 2 * margin) {
    return 0;
  }

  return screen - buttons.top;
}
