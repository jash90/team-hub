import { describe, test } from '@e2e-dev/web';
import { expect } from 'e2e';

describe('Backlog table', { session: 'admin' }, () => {
  test('WEB-22 the backlog as a table shows what issues lack and fills it in without opening them', async ({ app, screen }) => {
    await app.open('/p/WEB/backlog');
    await screen.getByRole('button', 'Table').tap();

    const readiness = screen.getByRole('group', 'Readiness');
    await expect(readiness.getByText(/^\d+ of \d+$/)).toBeVisible();

    await readiness.getByRole('button', /^\d+ without estimate$/).tap();
    const backlog = screen.getByRole('table', 'Issues in Backlog');
    await expect(backlog.getByText('Menu mobilne nie zamyka się po wyborze kategorii')).toBeVisible();

    await backlog.getByRole('button', 'Estimate of WEB-22').tap();
    await screen.getByRole('option', '3').tap();

    // Estimated, it no longer lacks anything the filter looks for.
    await expect(backlog.getByText('Menu mobilne nie zamyka się po wyborze kategorii')).toBeHidden();

    // Put back as it was, and the list again, for the tests that follow and the next run.
    await readiness.getByRole('button', /without estimate$/).tap();
    await backlog.getByRole('button', 'Estimate of WEB-22').tap();
    await screen.getByRole('option', 'None').tap();
    await expect(backlog.getByRole('button', 'Estimate of WEB-22')).toHaveText(/Estimate/);
    await screen.getByRole('button', 'List').tap();
  });
});
