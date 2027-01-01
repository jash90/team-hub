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

describe('Work logs', { session: 'admin' }, () => {
  test('logging and removing work changes the weekly total for the filtered issue', async ({ app, screen }) => {
    const issue = '/issue/WEB-15';
    const week = '/search?q=key%20%3D%20WEB-15&view=time';
    const note = 'Timesheet verification';
    await app.open(issue);
    await screen.getByRole('button', 'Log work').tap();
    const form = screen.getByRole('dialog', 'Log work on WEB-15');
    await form.getByRole('textbox', /^Time spent/).fill('1h 17m');
    await form.getByLabel('What was done').fill(note);
    await form.getByRole('button', 'Save').tap();
    await expect(form).toBeHidden();
    await app.open(week);
    await expect(screen.getByRole('cell', '77')).toHaveCount(2);
    await app.open(issue);
    await screen.getByRole('tab', /Work log/).tap();
    await expect(screen.getByText(/Timesheet verification/)).toBeVisible();
    await screen.getByRole('button', 'Delete').tap();
    await screen.getByRole('dialog', 'Delete the logged time?').getByRole('button', 'Delete').tap();
    await expect(screen.getByText(/Timesheet verification/)).toBeHidden();
    await app.open(week);
    await expect(screen.getByText('No time logged this week')).toBeVisible();
  });
});

describe('Settings and time', { session: 'admin' }, () => {
  test('the settings search narrows destinations and opens a deep link', async ({ app, screen }) => {
    await app.open('/settings/profile');
    const nav = screen.getByRole('navigation', 'Settings sections');
    await nav.getByRole('searchbox', 'Search settings').fill('API');
    await expect(nav.getByRole('link', 'Profile')).toBeHidden();
    await nav.getByRole('link', 'API tokens').tap();
    await expect(screen.getByRole('button', 'Create token')).toBeVisible();
    await expect(nav.getByRole('link', 'Profile')).toBeVisible();
  });

  test('a paused timer survives navigation and its entry can be corrected from My time', async ({ app, screen }) => {
    const marker = 'Tracked time verification';
    await app.open('/issue/WEB-14');
    await screen.getByRole('button', /^(Log work|.+ logged)$/).tap();
    const dialog = screen.getByRole('dialog', 'Log work on WEB-14');
    await dialog.getByRole('button', 'Start timer').tap();
    await dialog.getByRole('button', 'Pause timer').tap();
    await dialog.getByRole('button', 'Cancel').tap();
    await app.open('/search?view=my-time');
    await screen.getByRole('button', 'Resume timer').tap();
    await screen.getByRole('button', 'Use tracked time').tap();
    const create = screen.getByRole('dialog', 'Log work');
    await create.getByRole('textbox', 'Time spent').fill('23m');
    await create.getByLabel('What was done').fill(marker);
    await create.getByRole('button', 'Save').tap();
    const row = screen.getByRole('article').filter({ hasText: marker });
    await row.getByRole('button', 'Edit').tap();
    const edit = screen.getByRole('dialog', 'Edit logged time');
    await edit.getByRole('textbox', 'Time spent').fill('37m');
    await edit.getByRole('button', 'Save').tap();
    await expect(row.getByText('37m')).toBeVisible();
    await row.getByRole('button', 'Delete').tap();
    await screen.getByRole('dialog', 'Delete the logged time?').getByRole('button', 'Delete').tap();
    await expect(row).toBeHidden();
  });
});
