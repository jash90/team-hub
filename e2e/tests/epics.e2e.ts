import { describe, test } from '@e2e-dev/web';
import { expect } from 'e2e';

describe('Epics', { session: 'admin' }, () => {
  test('WEB-1 the epics page shows an epic with its progress and the issues in it', async ({ app, screen, browser }) => {
    await app.open('/p/WEB/backlog');
    await screen.getByRole('link', 'Epics').tap();
    await expect(browser).toHaveURL('/p/WEB/epics');
    await expect(screen.getByRole('heading', 'Epics', { level: 1 })).toBeVisible();

    const epic = screen.getByRole('region', 'WEB-1 Proces zakupowy');
    await expect(epic.getByRole('button', 'Proces zakupowy')).toBeVisible();
    await expect(epic.getByText(/^\d+\/\d+$/)).toBeVisible();

    await epic.getByRole('button', 'Issues in WEB-1').tap();
    await expect(epic.getByText('Płatność kartą przez bramkę')).toBeVisible();

    await epic.getByRole('link', 'WEB-1').tap();
    await expect(screen.getByRole('dialog', 'WEB-1')).toBeVisible();
    await expect(browser).toHaveURL(/\/p\/WEB\/epics\?issue=WEB-1$/);
  });
});
