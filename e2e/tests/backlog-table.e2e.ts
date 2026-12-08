import { describe, test } from '@e2e-dev/web';
import { expect } from 'e2e';

describe('Backlog table', { session: 'admin' }, () => {
  test('WEB-22 the backlog as a table shows what issues lack and fills it in without opening them', async ({ app, screen }) => {
    // The backlog opens as a table, with the Epics panel beside it.
    await app.open('/p/WEB/backlog');
    await expect(screen.getByRole('button', 'Table')).toHaveAttribute('aria-pressed', 'true');
    await expect(screen.getByRole('complementary', 'Epics')).toBeVisible();

    const readiness = screen.getByRole('group', 'Readiness');
    await expect(readiness.getByText(/^\d+ of \d+$/)).toBeVisible();

    await readiness.getByRole('button', /^\d+ without estimate$/).tap();
    const backlog = screen.getByRole('table', 'Issues in Backlog');
    await expect(backlog.getByText('Menu mobilne nie zamyka się po wyborze kategorii')).toBeVisible();

    await backlog.getByRole('button', 'Estimate of WEB-22').tap();
    await screen.getByRole('option', '3').tap();

    // Estimated, it no longer lacks anything the filter looks for.
    await expect(backlog.getByText('Menu mobilne nie zamyka się po wyborze kategorii')).toBeHidden();

    // Put back as it was, for the tests that follow and the next run.
    await readiness.getByRole('button', /without estimate$/).tap();
    await backlog.getByRole('button', 'Estimate of WEB-22').tap();
    await screen.getByRole('option', 'None').tap();
    await expect(backlog.getByRole('button', 'Estimate of WEB-22')).toHaveText(/Estimate/);
  });
});
