// The repositories folder of the settings (TEAM-119): the folder the person keeps their clones in.
import { Button } from '@web/components/ui.tsx';
import { t } from '@web/i18n/index.ts';
import { pickFolder } from '../bridge.ts';

export function RepositoriesFolderSetting({ folder, onChange }: { folder: string | null; onChange: (folder: string | null) => void }) {
  async function choose(): Promise<void> {
    const picked = await pickFolder(t('The folder your clones are in'));

    if (picked) {
      onChange(picked);
    }
  }

  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <h2>{t('Repositories folder')}</h2>
      </header>
      <p className="muted">
        {t(
          'The folder you keep your clones in, e.g. ~/Projects. A clone directly inside it whose origin is a repository connected to a project is mapped to that project, and Clone… clones into it. A folder you chose yourself always wins.',
        )}
      </p>
      <div className="list-row">
        <code className="desk-clone-path" title={folder ?? undefined}>
          {folder ?? t('not set')}
        </code>
        <span className="desk-grow" />
        <Button size="sm" icon="folder" onClick={choose}>
          {t('Choose the folder…')}
        </Button>
        {folder && (
          <Button size="sm" variant="ghost" icon="x" onClick={() => onChange(null)}>
            {t('Clear')}
          </Button>
        )}
      </div>
    </section>
  );
}
