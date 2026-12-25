import { t } from '@/i18n/index.ts';
import type { WebModule } from '@/modules.ts';

import { polish } from './pl.ts';
import { AutomationSettings } from './settings.tsx';
import './styles.css';

const automationModule: WebModule = {
  id: 'automation',
  projectSettings: [{ id: 'automation', label: () => t('Automation'), render: (project) => <AutomationSettings key={project.key} project={project} /> }],
  polish,
};

export default automationModule;
