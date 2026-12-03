import { useEffect, useRef, useState } from "react";

import type { E2eStatus } from "@/bindings/E2eStatus.ts";
import { Icon } from "@/components/icon.tsx";
import { t } from "@/i18n/index.ts";

import {
  groupByModule,
  pathInModule,
  splitTitle,
  type FileGroup,
  type ModuleGroup,
  type ModuleRef,
} from "./grouping.ts";
import { pickable } from "./selection.ts";
import { StatusMark, moduleLabel } from "./shared.tsx";

/**
 * A test the picker shows: `id` tells it apart (a report's test number, or the file and title
 * of a test listed on a branch), `status` is how it did the last time a report named it.
 */
export type PickerTest = {
  id: string;
  file: string;
  title: string;
  line: number | null;
  status: E2eStatus | null;
  skipped?: string | null;
};

type Pick = {
  picked: ReadonlySet<string>;
  onPick: (ids: string[], on: boolean) => void;
  disabled: boolean;
};

/** A checkbox for a group: ticked when all of it is picked, half when some is. */
function GroupBox({
  ids,
  label,
  picked,
  onPick,
  disabled,
}: Pick & { ids: string[]; label: string }) {
  const box = useRef<HTMLInputElement>(null);
  const count = ids.filter((id) => picked.has(id)).length;
  const all = ids.length > 0 && count === ids.length;

  useEffect(() => {
    if (box.current) {
      box.current.indeterminate = count > 0 && !all;
    }
  }, [count, all]);

  return (
    <input
      ref={box}
      type="checkbox"
      aria-label={label}
      checked={all}
      disabled={disabled || ids.length === 0}
      onChange={() => onPick(ids, !all)}
    />
  );
}

function Fold({
  open,
  onToggle,
  label,
}: {
  open: boolean;
  onToggle: () => void;
  label: string;
}) {
  return (
    <button
      type="button"
      className="e2e-pick-fold"
      aria-expanded={open}
      aria-label={label}
      onClick={onToggle}
    >
      <Icon name={open ? "chevronDown" : "chevronRight"} size={13} />
    </button>
  );
}

function TestLine({
  test,
  picked,
  onPick,
  disabled,
}: Pick & { test: PickerTest }) {
  const { describe, own } = splitTitle(test.title);
  const alone = pickable(test);
  const why = test.skipped
    ? t("Skipped: {reason}", { reason: test.skipped })
    : alone
      ? test.title
      : t("Its line is not known, so it runs only with its whole file.");

  return (
    <label
      className={
        test.skipped ? "e2e-pick-test e2e-pick-skipped" : "e2e-pick-test"
      }
      title={why}
    >
      <input
        type="checkbox"
        checked={picked.has(test.id)}
        disabled={disabled || !alone}
        onChange={(event) => onPick([test.id], event.currentTarget.checked)}
      />
      <StatusMark status={test.status} label={false} />
      <span className="e2e-pick-name">
        {describe.length > 0 && (
          <span className="muted">{describe.join(" › ")} › </span>
        )}
        {own}
      </span>
    </label>
  );
}

function FileLine({
  group,
  module,
  open,
  onToggle,
  ...pick
}: Pick & {
  group: FileGroup<PickerTest>;
  module: ModuleRef | null;
  open: boolean;
  onToggle: () => void;
}) {
  const label = pathInModule(group.file, module);

  return (
    <li>
      <div className="e2e-pick-row e2e-pick-file">
        <Fold open={open} onToggle={onToggle} label={label} />
        <label>
          <GroupBox
            ids={group.items.map((test) => test.id)}
            label={group.file}
            {...pick}
          />
          <span className="mono">{label}</span>
          <span className="tab-count">{group.items.length}</span>
        </label>
      </div>
      {open && (
        <ul className="e2e-pick-tests">
          {group.items.map((test) => (
            <li key={test.id}>
              <TestLine test={test} {...pick} />
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

function ModuleLine({
  group,
  opened,
  onToggle,
  ...pick
}: Pick & {
  group: ModuleGroup<PickerTest>;
  opened: (key: string) => boolean;
  onToggle: (key: string) => void;
}) {
  const label = moduleLabel(group.module?.name);
  const open = opened(group.key);

  return (
    <li>
      <div className="e2e-pick-row e2e-pick-module">
        <Fold open={open} onToggle={() => onToggle(group.key)} label={label} />
        <label>
          <GroupBox
            ids={group.items.map((test) => test.id)}
            label={label}
            {...pick}
          />
          <strong>{label}</strong>
          {group.files.length === 1 ? (
            <span className="mono muted">{group.files[0].file}</span>
          ) : (
            group.module && (
              <span className="mono muted">{group.module.dir}</span>
            )
          )}
          <span className="tab-count">{group.items.length}</span>
        </label>
      </div>
      {open && (
        <ul className="e2e-pick-files">
          {group.files.length === 1 ? (
            <li>
              <ul className="e2e-pick-tests">
                {group.files[0].items.map((test) => (
                  <li key={test.id}>
                    <TestLine test={test} {...pick} />
                  </li>
                ))}
              </ul>
            </li>
          ) : (
            group.files.map((file) => (
              <FileLine
                key={file.file}
                group={file}
                module={group.module}
                open={opened(`file:${file.file}`)}
                onToggle={() => onToggle(`file:${file.file}`)}
                {...pick}
              />
            ))
          )}
        </ul>
      )}
    </li>
  );
}

/**
 * Tests as a tree to tick: modules, their files, their tests. A search keeps the matching
 * tests and opens their groups; ticking a group ticks what of it is shown. Groups start folded.
 */
export function TestPicker({
  tests,
  picked,
  onChange,
  disabled,
  empty,
}: {
  tests: PickerTest[];
  picked: ReadonlySet<string>;
  onChange: (picked: Set<string>) => void;
  disabled: boolean;
  /** What is said when there is no test to tick. */
  empty: string;
}) {
  const [search, setSearch] = useState("");
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const words = search.toLowerCase().split(/\s+/).filter(Boolean);
  const shown = tests.filter((test) =>
    words.every((word) =>
      `${test.title} ${test.file}`.toLowerCase().includes(word),
    ),
  );
  const groups = groupByModule(shown);

  if (tests.length === 0) {
    return <p className="muted e2e-pick-none">{empty}</p>;
  }

  function onPick(ids: string[], on: boolean): void {
    const next = new Set(picked);

    for (const id of ids) {
      if (on) {
        next.add(id);
      } else {
        next.delete(id);
      }
    }

    onChange(next);
  }

  function toggle(key: string): void {
    const next = new Set(open);

    if (next.has(key)) {
      next.delete(key);
    } else {
      next.add(key);
    }

    setOpen(next);
  }

  const pick = { picked, onPick, disabled };

  return (
    <div className={disabled ? "e2e-pick e2e-pick-off" : "e2e-pick"}>
      <div className="e2e-pick-tools">
        <div className="filter-search e2e-search">
          <Icon name="search" />
          <input
            className="input"
            type="search"
            placeholder={t("Find a test or a file")}
            aria-label={t("Find a test or a file")}
            value={search}
            disabled={disabled}
            onChange={(event) => setSearch(event.target.value)}
          />
        </div>
        <label className="e2e-pick-all">
          <GroupBox
            ids={shown.map((test) => test.id)}
            label={t("All shown")}
            {...pick}
          />
          {t("All shown")}
        </label>
      </div>
      {groups.length === 0 ? (
        <p className="muted e2e-pick-none">{t("No test matches.")}</p>
      ) : (
        <ul className="e2e-pick-tree" aria-label={t("Tests to run")}>
          {groups.map((group) => (
            <ModuleLine
              key={group.key}
              group={group}
              opened={(key) => words.length > 0 !== open.has(key)}
              onToggle={toggle}
              {...pick}
            />
          ))}
        </ul>
      )}
    </div>
  );
}
