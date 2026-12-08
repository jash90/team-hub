// The notice a project started from a template shows while any of the template's examples is
// left (TEAM-65): how many, and for a project administrator the button that removes them all,
// which also stays in the project's settings once the notice is hidden. Only what they show;
// `project-examples.tsx` knows the project and talks to the server.
import type { ExamplesRemoved } from '../bindings/ExamplesRemoved.ts';
import { t } from '../i18n/index.ts';
import { Button } from './ui/button.tsx';
import { SettingsCard } from './ui/settings-card.tsx';

/** What the person is told once the examples are gone. */
export function removedText(removed: ExamplesRemoved): string {
  return removed.kept > 0 ? t('Examples removed; kept because people built on them: {count}', { count: removed.kept }) : t('Examples removed');
}

export function ExamplesBannerView({ count, canRemove, onRemove, onHide }: { count: number; canRemove: boolean; onRemove: () => void; onHide: () => void }) {
  if (count <= 0) {
    return null;
  }

  return (
    <div className="examples-banner" role="status">
      <span className="examples-banner-text">
        {t('Examples from the template are still in this project: {count}.', { count })}{' '}
        {!canRemove && <span className="muted">{t('A project administrator can remove them.')}</span>}
      </span>
      {canRemove && (
        <Button size="sm" variant="primary" onClick={onRemove}>
          {t('Remove examples')}
        </Button>
      )}
      <Button size="sm" variant="ghost" icon="x" onClick={onHide} aria-label={t('Hide this notice')} title={t('Hide this notice')} />
    </div>
  );
}

/** "Remove examples" in the project's settings, where it stays when the notice is hidden. */
export function ExamplesCardView({ count, onRemove }: { count: number; onRemove: () => void }) {
  if (count <= 0) {
    return null;
  }

  return (
    <SettingsCard title={t('Template examples')} lead={t('Examples from the template are still in this project: {count}.', { count })}>
      <div>
        <Button variant="danger" onClick={onRemove}>
          {t('Remove examples')}
        </Button>
      </div>
    </SettingsCard>
  );
}
