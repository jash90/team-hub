import { Children, Fragment, isValidElement, type ReactNode } from 'react';

/** A titled card on a settings page: the instance's, a project's, or a module's tab on either. */
export function SettingsCard({ title, lead, children, action }: { title: string; lead?: string; children: ReactNode; action?: ReactNode }) {
  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <h2>{title}</h2>
        <span className="filter-spacer" />
        {action}
      </header>
      {lead && <p className="muted settings-lead">{lead}</p>}
      {Children.map(children, (child) => scrollTables(child, title))}
    </section>
  );
}

/**
 * A box a wide table scrolls in, for a table deeper in a card than its direct children. It can be
 * reached and scrolled with the keyboard and is named by `label`.
 */
export function TableScroll({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="table-scroll" role="region" tabIndex={0} aria-label={label}>
      {children}
    </div>
  );
}

/**
 * A table wider than the card scrolls inside it instead of reaching past its edge. The box can be
 * reached and scrolled with the keyboard and is named after the card. A fragment puts its children
 * straight into the card, so its tables are wrapped too.
 */
function scrollTables(child: ReactNode, title: string): ReactNode {
  if (!isValidElement<{ children?: ReactNode }>(child)) {
    return child;
  }
  if (child.type === 'table') {
    return <TableScroll label={title}>{child}</TableScroll>;
  }
  if (child.type === Fragment) {
    return <Fragment key={child.key}>{Children.map(child.props.children, (inner) => scrollTables(inner, title))}</Fragment>;
  }

  return child;
}
