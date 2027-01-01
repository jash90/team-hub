import { describe, test } from '@e2e-dev/web';
import { expect } from 'e2e';

describe('Planning', { session: 'admin' }, () => {
  test('the same filter opens in board, dashboard and planning views', async ({ app, screen }) => {
    const search = '/search?q=project%20%3D%20WEB&view=';
    await app.open(search + 'board');
    await expect(screen.getByRole('button', 'Płatność kartą przez bramkę')).toBeVisible();
    await app.open(search + 'widgets');
    await expect(screen.getByRole('button', 'Copy link')).toBeVisible();
    await app.open(search + 'portfolio');
    await expect(screen.getByRole('heading', 'Deadlines and dependencies')).toBeVisible();
    await app.open(search + 'triage');
    await expect(screen.getByLabel('Include reviewed and snoozed issues')).toBeVisible();
    await app.open(search + 'initiatives');
    await expect(screen.getByRole('button', 'Publish update')).toBeVisible();
    await app.open(search + 'customers');
    await expect(screen.getByLabel('Customer').first()).toBeVisible();
    await app.open(search + 'sla');
    await expect(screen.getByText('Set a response target in Portfolio').first()).toBeVisible();
    await app.open(search + 'time');
    await expect(screen.getByLabel('Week of')).toBeVisible();
    await app.open(search + 'restricted');
    await expect(screen.getByRole('button', 'Create restricted task')).toBeVisible();
  });

  test('a restricted task survives reload and can be removed by its author', async ({ app, screen }) => {
    const title = 'Restricted sample ' + Date.now();
    const url = '/search?view=restricted';
    await app.open(url);
    await screen.getByRole('textbox', 'Summary').fill(title);
    await screen.getByRole('button', 'Create restricted task').tap();
    const task = screen.getByRole('article').filter({ hasText: title });
    await expect(task).toBeVisible();
    await app.open(url);
    await task.getByRole('button', 'Delete').tap();
    await screen.getByRole('dialog').getByRole('button', 'Delete').tap();
    await expect(task).toBeHidden();
  });
});
