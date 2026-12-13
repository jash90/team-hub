import { useLayoutEffect, useRef } from 'react';

export type TabItem = { id: string; label: string; count?: number };

export function Tabs({ tabs, active, onChange }: { tabs: TabItem[]; active: string; onChange: (id: string) => void }) {
  const list = useRef<HTMLDivElement>(null);

  // On a phone a row of tabs wider than the screen scrolls sideways, and the chosen one is brought
  // into it, again when the tabs or their labels change. Wider screens keep the row as it is (the
  // same width as the `phones` rules in styles.css).
  useLayoutEffect(() => {
    const row = list.current;
    const tab = row?.querySelector<HTMLElement>('.tab-active');

    if (!row || !tab || !window.matchMedia('(max-width: 760px)').matches || row.scrollWidth <= row.clientWidth) {
      return;
    }

    const box = row.getBoundingClientRect();
    const own = tab.getBoundingClientRect();

    if (own.left < box.left || own.right > box.right) {
      row.scrollLeft += own.left - box.left - 24;
    }
  }, [active, tabs.map((tab) => `${tab.id}:${tab.label}:${tab.count ?? ''}`).join('|')]);

  return (
    <div className="tabs" role="tablist" ref={list}>
      {tabs.map((tab) => (
        <button key={tab.id} type="button" role="tab" aria-selected={tab.id === active} className={tab.id === active ? 'tab tab-active' : 'tab'} onClick={() => onChange(tab.id)}>
          {tab.label}
          {tab.count !== undefined && <span className="tab-count">{tab.count}</span>}
        </button>
      ))}
    </div>
  );
}
