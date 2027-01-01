import { useId, useRef, useState } from 'react';

import { Icon } from '../components/icon.tsx';
import { t } from '../i18n/index.ts';
import type { WebModule } from '../modules.ts';
import { Link } from '../router.tsx';
import './settings-navigation.css';

type Destination = { id: string; label: string };
type Group = { title: string; links: Destination[] };

// Build one authorized set for the routes, the menu and the search results.
export function settingsGroups(owner: boolean, operator: boolean, sso: boolean, entries: NonNullable<WebModule['settings']>) {
  const moduleTabs = entries.filter((entry) => owner || !entry.adminOnly || (operator && entry.operator));
  const groups: Group[] = [
    {
      title: t('My account'),
      links: [
        { id: 'profile', label: t('Profile') },
        { id: 'notifications', label: t('Notifications') },
        { id: 'tokens', label: t('API tokens') },
        { id: 'keys', label: t('My keys') },
      ],
    },
    {
      title: t('Organization'),
      links: [
        { id: 'organization', label: t('Current organization') },
        ...(owner || operator ? [{ id: 'audit', label: t('Audit log') }] : []),
        ...(owner && sso ? [{ id: 'sso', label: t('Single sign-on') }] : []),
      ],
    },
    {
      title: t('Integrations and tools'),
      links: [
        ...(owner || operator ? [{ id: 'atlassian', label: 'Atlassian' }] : []),
        ...moduleTabs.map((entry) => ({ id: entry.id, label: entry.label() })),
      ],
    },
  ];
  if (operator) {
    groups.push({
      title: t('Instance administration'),
      links: [
        { id: 'organizations', label: t('All organizations') },
        { id: 'mail', label: t('E-mail') },
        { id: 'modules', label: t('Modules') },
        { id: 'storage', label: t('Storage') },
        { id: 'limits', label: t('Limits') },
      ],
    });
  }
  return { groups: groups.filter((group) => group.links.length), moduleTabs };
}

function searchable(value: string) {
  return value.toLowerCase().normalize('NFD').replace(/\p{M}/gu, '').replaceAll('ł', 'l');
}

export function filterSettings(groups: Group[], query: string) {
  const words = searchable(query).trim().split(/\s+/);
  return groups.flatMap(({ title, links }) => {
    const matches = links.filter(({ label }) => {
      const text = searchable(title + ' ' + label);
      return words.every((word) => text.includes(word));
    });
    return matches.length ? [{ title, links: matches }] : [];
  });
}

export function SettingsNavigation({ groups, current }: { groups: Group[]; current: Destination }) {
  const [query, setQuery] = useState('');
  const [open, setOpen] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);
  const id = useId();
  const shown = filterSettings(groups, query);

  function close() {
    setQuery('');
    if (open) {
      setOpen(false);
      toggle.current?.focus();
    }
  }

  return (
    <nav className="settings-nav" aria-label={t('Settings sections')} onKeyDown={(event) => {
      if (event.key === 'Escape' && (open || query)) {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    }}>
      <button type="button" className="settings-toggle" ref={toggle} aria-expanded={open} aria-controls={id} onClick={() => open ? close() : setOpen(true)}>
        {current.label}
        <Icon name={open ? 'chevronUp' : 'chevronDown'} />
      </button>
      <div id={id} className="settings-links">
        <input type="search" className="input" placeholder={t('Search settings')} aria-label={t('Search settings')}
          value={query} onChange={(event) => setQuery(event.target.value)} />
        {!shown.length && <p role="status">{t('No matching settings')}</p>}
        {shown.map(({ title, links }) => (
          <section key={title}>
            <h2>{title}</h2>
            {links.map(({ id, label }) => (
              <Link key={id} href={'/settings/' + id} aria-current={current.id === id ? 'page' : undefined}
                onClick={(event) => {
                  if (!event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) close();
                }}>
                {label}
              </Link>
            ))}
          </section>
        ))}
      </div>
    </nav>
  );
}
