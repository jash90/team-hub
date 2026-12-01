import { Fragment, useState, type ReactNode } from 'react';

import type { FileGroup, Grouped, ModuleGroup } from './grouping.ts';
import { GroupHead, moduleLabel } from './shared.tsx';

type Row<T> = (item: T) => ReactNode;

/** A file's tests, under their describe titles. Inside a module its path is said from the module's folder. */
function FileSection<T extends Grouped>({ group, inside, row }: { group: FileGroup<T>; inside: string | null; row: Row<T> }) {
  const [open, setOpen] = useState(true);
  const label = inside && group.file.startsWith(`${inside}/`) ? group.file.slice(inside.length + 1) : group.file;

  return (
    <section className="e2e-file" aria-label={group.file}>
      <GroupHead level="file" label={label} mono total={group.items.length} counts={group.counts} open={open} onToggle={() => setOpen(!open)} />
      {open &&
        group.describes.map((block) => (
          <Fragment key={block.describe.join(' > ')}>
            {block.describe.length > 0 && <div className="e2e-describe-head">{block.describe.join(' › ')}</div>}
            {block.items.map(row)}
          </Fragment>
        ))}
    </section>
  );
}

/** A module (the first folder under `tests/`) with its files; each folds, and says how many tests it has and how they did. */
export function ModuleSection<T extends Grouped>({ group, row }: { group: ModuleGroup<T>; row: Row<T> }) {
  const [open, setOpen] = useState(true);
  const label = moduleLabel(group.module?.name);

  return (
    <section className="e2e-module" aria-label={label}>
      <GroupHead level="module" label={label} total={group.items.length} counts={group.counts} open={open} onToggle={() => setOpen(!open)} />
      {open && (
        <div className="e2e-module-files">
          {group.files.map((file) => (
            <FileSection key={file.file} group={file} inside={group.module?.dir ?? null} row={row} />
          ))}
        </div>
      )}
    </section>
  );
}
