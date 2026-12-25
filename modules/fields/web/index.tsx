import { t } from '@/i18n/index.ts';
import type { WebModule } from '@/modules.ts';

import { IssueInputs } from './form.tsx';
import { IssuePanel } from './panel.tsx';
import { polish } from './pl.ts';
import { FieldSettings } from './settings.tsx';
import './styles.css';

const fieldsModule: WebModule = {
  id: 'fields',
  issuePanel: IssuePanel,
  issueInputs: IssueInputs,
  projectSettings: [{ id: 'fields', label: () => t('Custom fields'), render: (project) => <FieldSettings project={project} /> }],
  polish,
};

export default fieldsModule;
