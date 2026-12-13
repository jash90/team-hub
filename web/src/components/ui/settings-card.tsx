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
      {Children.map(children, scrollTables)}
    </section>
  );
}

/**
 * A table wider than the card scrolls inside it instead of reaching past its edge. A fragment
 * puts its children straight into the card, so its tables are wrapped too.
 */
function scrollTables(child: ReactNode): ReactNode {
  if (!isValidElement<{ children?: ReactNode }>(child)) {
    return child;
  }
  if (child.type === 'table') {
    return <div className="table-scroll">{child}</div>;
  }
  if (child.type === Fragment) {
    return <Fragment key={child.key}>{Children.map(child.props.children, scrollTables)}</Fragment>;
  }

  return child;
}
