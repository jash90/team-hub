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

    await epic.getByRole('button', 'Proces zakupowy').tap();
    await expect(epic.getByText('Płatność kartą przez bramkę')).toBeVisible();

    await epic.getByRole('link', 'WEB-1').tap();
    await expect(screen.getByRole('dialog', 'WEB-1')).toBeVisible();
    await expect(browser).toHaveURL(/\/p\/WEB\/epics\?issue=WEB-1$/);
  });

  test('WEB-2 choosing an epic in the backlog shows only its issues, and one click shows all again', async ({ app, screen }) => {
    await app.open('/p/WEB/backlog');

    const panel = screen.getByRole('complementary', 'Epics');
    await panel.getByRole('button', /^Konto klienta WEB-2/).tap();

    await expect(screen.getByRole('status').filter({ hasText: 'Showing issues in Konto klienta' })).toBeVisible();
    await expect(screen.getByText('Historia zamówień w profilu')).toBeVisible();
    await expect(screen.getByText('Płatność kartą przez bramkę')).toBeHidden();

    await screen.getByRole('button', 'Show all issues').tap();
    await expect(screen.getByText('Płatność kartą przez bramkę')).toBeVisible();
  });
});
