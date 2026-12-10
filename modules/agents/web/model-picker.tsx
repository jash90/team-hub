import { useEffect, useId, useRef, useState, type KeyboardEvent, type MouseEvent, type RefObject } from 'react';

import type { AgentModel } from '@/bindings/AgentModel.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import { Icon } from '@/components/icon.tsx';
import { Popover } from '@/components/ui.tsx';
import { formatDate, formatDateTime, t } from '@/i18n/index.ts';

import { contextText, enterRow, listScroll, movedCursor, optionId, perMillion, pickerView, pricesAsOf, vendorLabel, vendorOf, type ModelSort, type PickerView } from './models.ts';

type ModelPickerProps = {
  /** Whose models these are: the vendor of a model whose id names none is the provider's. */
  provider: AgentProvider;
  models: AgentModel[];
  /** The model chosen; null for the organization's default, when `orgDefault` is given. */
  value: string | null;
  onChange: (value: string | null) => void;
  /** The organization's default model: the picker then offers it as its first entry, as null. */
  orgDefault?: string;
  /** What that first entry is called, where its default is not the organization's (TEAM-12). */
  defaultLabel?: string;
  /** Fetches the list again (a provider with a catalog); without it there is no refresh button. */
  onRefresh?: () => void;
  refreshing?: boolean;
  /** What the last refresh found, in a few words (TEAM-12): fetched, or why the prices did not change. */
  refreshNote?: string | null;
  disabled?: boolean;
  label?: string;
};

function sortLabel(sort: ModelSort): string {
  const labels: Record<ModelSort, string> = { name: t('Name'), cheapest: t('Cheapest'), newest: t('Newest'), context: t('Context size') };

  return labels[sort];
}

/** "Dec 8, 2026" for a day, "Dec 10, 14:05" for the moment a catalog was fetched. */
function asOfText(asOf: string): string {
  return asOf.length === 10 ? formatDate(asOf) : formatDateTime(asOf);
}

/**
 * "$2.00 / $10.00": US dollars per million tokens, input / output. What the figures mean is in the
 * tooltip for a mouse, and in hidden text for a screen reader, which reads no tooltip.
 */
function Prices({ model }: { model: AgentModel }) {
  const meaning = t('USD per 1M tokens: input / output');

  return (
    <span className="model-picker-price" title={meaning}>
      {`${perMillion(model.inputPrice)} / ${perMillion(model.outputPrice)}`}
      <span className="visually-hidden">{` (${meaning})`}</span>
    </span>
  );
}

function Context({ model }: { model: AgentModel }) {
  const meaning = t('How many tokens the model reads at once');

  return model.contextLength === null ? null : (
    <span className="model-picker-context" title={meaning}>
      {contextText(model.contextLength)}
      <span className="visually-hidden">{` (${meaning})`}</span>
    </span>
  );
}

type ModelPickerPanelProps = {
  id: string;
  provider: AgentProvider;
  models: AgentModel[];
  value: string | null;
  orgDefault?: string;
  defaultName: string;
  defaultLabel: string;
  query: string;
  view: PickerView;
  onRefresh?: () => void;
  refreshing: boolean;
  refreshNote?: string | null;
  search: RefObject<HTMLInputElement | null>;
  list: RefObject<HTMLDivElement | null>;
  onQuery: (query: string) => void;
  onVendor: (vendor: string) => void;
  onSort: (sort: ModelSort) => void;
  onKey: (event: KeyboardEvent<HTMLInputElement>) => void;
  hover: (index: number, event: MouseEvent) => void;
  choose: (chosen: string | null) => void;
};

/**
 * The open picker: the search field, the vendor filter where the models have more than one
 * vendor, the orders they can be put in, the count, the date of the prices with a refresh where
 * the list is fetched, and the rows. Its state is the picker's, given in its props. The controls
 * stay above the rows; only the rows scroll (TEAM-95).
 */
export function ModelPickerPanel({ id, provider, models, value, orgDefault, defaultName, defaultLabel, query, view, onRefresh, refreshing, refreshNote, search, list, onQuery, onVendor, onSort, onKey, hover, choose }: ModelPickerPanelProps) {
  const { sorts, order, vendors, vendor: chosenVendor, shown, rows, at } = view;
  const asOf = pricesAsOf(models);

  return (
    <div className="model-picker">
      <div className="model-picker-toolbar">
        <input
          ref={search}
          autoFocus
          className="input"
          role="combobox"
          aria-label={t('Search by name, id or vendor')}
          aria-expanded="true"
          aria-autocomplete="list"
          aria-controls={`${id}-list`}
          aria-activedescendant={at >= 0 ? optionId(id, rows[at]) : undefined}
          placeholder={t('Search by name, id or vendor')}
          value={query}
          onChange={(event) => onQuery(event.target.value)}
          onKeyDown={onKey}
        />
        <div className="model-picker-filters">
          {vendors.length > 1 && (
            <select className="input model-picker-vendor" aria-label={t('Vendor')} value={chosenVendor} onChange={(event) => onVendor(event.target.value)}>
              <option value="all">{t('All vendors ({count})', { count: models.length })}</option>
              {vendors.map((entry) => (
                <option key={entry.vendor} value={entry.vendor}>{`${entry.label} (${entry.count})`}</option>
              ))}
            </select>
          )}
          {sorts.length > 1 && (
            <div className="model-picker-sorts" role="group" aria-label={t('Sort by')}>
              {sorts.map((each) => (
                <button
                  key={each}
                  type="button"
                  className={each === order ? 'model-picker-sort model-picker-sort-on' : 'model-picker-sort'}
                  aria-pressed={each === order}
                  onClick={() => onSort(each)}
                >
                  {sortLabel(each)}
                </button>
              ))}
            </div>
          )}
        </div>
        <div className="model-picker-meta muted">
          <span aria-live="polite">{t('{shown} of {total}', { shown: shown.length, total: models.length })}</span>
          {asOf && <span>{t('prices as of {date}', { date: asOfText(asOf) })}</span>}
          {onRefresh && (
            <button type="button" className="model-picker-refresh" disabled={refreshing} onClick={onRefresh}>
              <Icon name="refresh" size={12} />
              {refreshing ? t('Refreshing…') : t('Refresh prices')}
            </button>
          )}
          {/* Kept in place, its text changing: a status that appears with its text may not be read out. */}
          {onRefresh && (
            <span className="model-picker-note" role="status">
              {refreshing ? '' : (refreshNote ?? '')}
            </span>
          )}
        </div>
      </div>
      <div ref={list} id={`${id}-list`} className="model-picker-list" role="listbox" aria-label={t('Models')}>
        {rows.map((row, index) => {
          const model = row === null ? undefined : shown[index - (rows.length - shown.length)];

          return (
            <div
              key={row ?? ''}
              id={optionId(id, row)}
              data-index={index}
              role="option"
              aria-selected={index === at}
              className={['model-picker-row', index === at ? 'picker-cursor' : '', row === value ? 'picker-selected' : ''].join(' ')}
              onMouseMove={(event) => hover(index, event)}
              onClick={() => choose(row)}
            >
              <span className="model-picker-main">
                <span className="model-picker-name">
                  <span className="model-picker-name-text" title={model?.name}>
                    {model ? model.name : defaultLabel}
                  </span>
                  {model && model.id === orgDefault && <span className="model-picker-default">{t('default')}</span>}
                </span>
                <span className="model-picker-id">{model ? `${vendorLabel(vendorOf(model, provider))} · ${model.id}` : defaultName}</span>
              </span>
              {model && (
                <span className="model-picker-side">
                  <Context model={model} />
                  <Prices model={model} />
                </span>
              )}
              {row === value && <Icon name="check" size={14} />}
            </div>
          );
        })}
        {rows.length === 0 && <div className="picker-none muted">{t('Nothing matches')}</div>}
      </div>
    </div>
  );
}

/**
 * The one model picker of every provider (TEAM-11), after openrouter-model-picker: search by
 * id, name or vendor, a vendor filter, orders by name, price, date and context where the models
 * have them, each model's prices per million tokens and context, the date of the prices with a
 * refresh where the list is fetched, and the organization's default as an entry of its own.
 * The keyboard moves through the rows from the search field (arrows, Page Up / Down, Ctrl or Cmd
 * with Home / End), Enter takes one and Escape closes it.
 */
export function ModelPicker({ provider, models, value, onChange, orgDefault, defaultLabel = t('Organization default'), onRefresh, refreshing = false, refreshNote, disabled, label }: ModelPickerProps) {
  const id = useId();
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const [query, setQuery] = useState('');
  const [vendor, setVendor] = useState('all');
  const [sort, setSort] = useState<ModelSort>('name');
  const [cursor, setCursor] = useState(0);
  // A refresh asked while the panel is open: what it found is shown until the panel closes, not
  // the next time it opens.
  const [refreshedHere, setRefreshedHere] = useState(false);
  const list = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const pointer = useRef('');
  // The panel has just opened: the list puts the model chosen in its middle, not at its edge.
  const opened = useRef(false);
  const offersDefault = orgDefault !== undefined;
  const view = pickerView(models, provider, offersDefault, { query, vendor, sort, cursor });
  const { rows, at } = view;
  const selected = value === null ? undefined : models.find((model) => model.id === value);
  const defaultModel = orgDefault === undefined ? undefined : models.find((model) => model.id === orgDefault);
  const defaultName = defaultModel?.name ?? orgDefault ?? '';
  const valueText = value === null ? `${defaultLabel} (${defaultName})` : (selected?.name ?? value);

  // Only the list scrolls to the row under the cursor (TEAM-95): the browser scrolling a row into view
  // scrolls every box around it too, the panel with it, and the search field and the filters
  // went out of view with the panel's top.
  useEffect(() => {
    const box = list.current;
    const row = box?.querySelector<HTMLElement>(`[data-index="${at}"]`);
    const centre = opened.current;

    opened.current = false;

    if (!box || !row) {
      return;
    }

    const [outer, inner] = [box.getBoundingClientRect(), row.getBoundingClientRect()];
    const top = listScroll({ scrollTop: box.scrollTop, height: box.clientHeight }, { top: inner.top - outer.top - box.clientTop + box.scrollTop, height: inner.height }, centre);

    if (top !== null) {
      box.scrollTop = top;
    }
  }, [at, anchor]);

  function open(element: HTMLElement): void {
    opened.current = true;
    setAnchor(element);
    setCursor(Math.max(rows.indexOf(value), 0));
  }

  function close(): void {
    const control = anchor;

    setAnchor(null);
    setQuery('');
    setVendor('all');
    setRefreshedHere(false);
    // The search field goes with the panel: after a pick or Escape the keyboard goes on from
    // the control, not from the top of the page. A click elsewhere keeps the focus it gave.
    // The control can take it while a pick is saved: it is never `disabled` (see below).
    window.setTimeout(() => {
      if (document.activeElement === null || document.activeElement === document.body) {
        control?.focus();
      }
    }, 0);
  }

  function choose(chosen: string | null): void {
    close();

    if (chosen !== value) {
      onChange(chosen);
    }
  }

  // The cursor goes to the first row, and the list to its top: the effect above does not run when
  // the cursor was on the first row already, and the list may have been scrolled by its scrollbar.
  function narrow(change: () => void): void {
    change();
    setCursor(0);

    if (list.current) {
      list.current.scrollTop = 0;
    }
  }

  // A row under the pointer takes the cursor when the pointer moves, not when the list scrolls
  // under a pointer at rest (the keyboard's move would be undone): a browser may then send a
  // mouse event without the pointer having moved.
  function hover(index: number, event: MouseEvent): void {
    const point = `${event.clientX} ${event.clientY}`;

    if (point !== pointer.current) {
      pointer.current = point;
      setCursor(index);
    }
  }

  function onKey(event: KeyboardEvent<HTMLInputElement>): void {
    const moved = movedCursor(Math.max(at, 0), rows.length, event.key, event.ctrlKey || event.metaKey);

    if (moved !== null) {
      event.preventDefault();
      setCursor(moved);
    } else if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
      // Enter is the picker's alone, row or none: it takes the row under the cursor, else the
      // first row shown, and with no row it does nothing (TEAM-95).
      event.preventDefault();
      const taken = enterRow(rows, at);

      if (taken) {
        choose(taken.row);
      }
    }
  }

  return (
    <>
      {/* Unavailable is `aria-disabled`, not `disabled`: a disabled button cannot take the focus a
          pick hands back, and the AI settings disable the picker while they save that pick. */}
      <button
        type="button"
        className="picker picker-field model-picker-control"
        aria-disabled={disabled || undefined}
        aria-label={label === undefined ? undefined : `${label}: ${valueText}`}
        aria-haspopup="listbox"
        aria-expanded={anchor !== null}
        onClick={(event) => disabled || (anchor ? close() : open(event.currentTarget))}
      >
        <span className="picker-value model-picker-value">
          {value === null ? (
            <>
              <span>{defaultLabel}</span>
              {orgDefault !== undefined && <span className="muted">{defaultName}</span>}
            </>
          ) : (
            <>
              <span>{selected?.name ?? value}</span>
              {selected && <Prices model={selected} />}
              {selected && <Context model={selected} />}
            </>
          )}
        </span>
        <Icon name="chevronDown" size={14} className="picker-caret" />
      </button>
      {anchor && (
        <Popover anchor={anchor} onClose={close} className="model-picker-popover" width={Math.min(Math.max(520, anchor.offsetWidth), window.innerWidth - 16)}>
          <ModelPickerPanel
            id={id}
            provider={provider}
            models={models}
            value={value}
            orgDefault={orgDefault}
            defaultName={defaultName}
            defaultLabel={defaultLabel}
            query={query}
            view={view}
            onRefresh={
              onRefresh &&
              (() => {
                setRefreshedHere(true);
                onRefresh();
              })
            }
            refreshing={refreshing}
            refreshNote={refreshedHere ? refreshNote : null}
            search={search}
            list={list}
            onQuery={(text) => narrow(() => setQuery(text))}
            onVendor={(chosen) => narrow(() => setVendor(chosen))}
            onSort={(each) => {
              narrow(() => setSort(each));
              // Back to the search field, where the keyboard moves through the rows.
              search.current?.focus();
            }}
            onKey={onKey}
            hover={hover}
            choose={choose}
          />
        </Popover>
      )}
    </>
  );
}
