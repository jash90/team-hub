import { Fragment, useState, type ReactNode } from 'react';

import { pathInModule, type DescribeGroup, type FileGroup, type Grouped, type ModuleGroup, type ModuleRef } from './grouping.ts';
import { GroupHead, moduleLabel } from './shared.tsx';

type Row<T> = (item: T) => ReactNode;

/** Tests under their describe titles. */
function Describes<T extends Grouped>({ blocks, row }: { blocks: DescribeGroup<T>[]; row: Row<T> }) {
  return blocks.map((block) => (
    <Fragment key={block.describe.join(' > ')}>
      {block.describe.length > 0 && <div className="e2e-describe-head">{block.describe.join(' › ')}</div>}
      {block.items.map(row)}
    </Fragment>
  ));
}

/** A file's tests, under their describe titles. Inside a module its path is said from the module's folder. */
function FileSection<T extends Grouped>({ group, module, row }: { group: FileGroup<T>; module: ModuleRef | null; row: Row<T> }) {
  const [open, setOpen] = useState(true);

  return (
    <section className="e2e-file" aria-label={group.file}>
      <GroupHead level="file" label={pathInModule(group.file, module)} mono total={group.items.length} counts={group.counts} open={open} onToggle={() => setOpen(!open)} />
      {open && <Describes blocks={group.describes} row={row} />}
    </section>
  );
}

/**
 * A module (a folder under `tests/`, or a file right in it) with its files; each folds, and
 * says how many tests it has and how they did. A module of one file shows that file's path
 * in its own head instead of a head for the file.
 */
export function ModuleSection<T extends Grouped>({ group, row }: { group: ModuleGroup<T>; row: Row<T> }) {
  const [open, setOpen] = useState(true);
  const label = moduleLabel(group.module?.name);
  const only = group.files.length === 1 ? group.files[0] : null;

  return (
    <section className="e2e-module" aria-label={label}>
      <GroupHead level="module" label={label} path={only?.file} total={group.items.length} counts={group.counts} open={open} onToggle={() => setOpen(!open)} />
      {open && (
        <div className="e2e-module-files">
          {only ? (
            <div className="e2e-file">
              <Describes blocks={only.describes} row={row} />
            </div>
          ) : (
            group.files.map((file) => <FileSection key={file.file} group={file} module={group.module} row={row} />)
          )}
        </div>
      )}
    </section>
  );
}
