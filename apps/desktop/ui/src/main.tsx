import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';

// The look of the web interface, then what the desktop adds to it.
import '@web/styles.css';
import './desktop.css';
import './i18n.ts';
import { currentLanguage } from '@web/i18n/index.ts';
import { App } from './app.tsx';
import { web } from './bridge.ts';

// The theme chosen before; the same key as the web interface.
try {
  const theme = window.localStorage.getItem('team-hub:theme');

  if (theme === 'dark' || theme === 'light') {
    document.documentElement.dataset.theme = theme;
  }
} catch {
  // Without storage the system's theme applies.
}

// Only this page knows its language; the tray menu and the native dialogs are to be in it too
// (TEAM-123).
void web.set('language', currentLanguage()).catch(() => undefined);

createRoot(document.getElementById('root') as HTMLElement).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
