import type { User } from '../../bindings/User.ts';
import { t } from '../../i18n/index.ts';
import { Icon } from '../icon.tsx';

function initials(name: string): string {
  const parts = name.trim().split(/\s+/);

  return ((parts[0]?.[0] ?? '') + (parts.length > 1 ? (parts[parts.length - 1][0] ?? '') : '')).toUpperCase();
}

/**
 * How a person is named where the work shows them: somebody who has left the organization is
 * marked as a former member (TEAM-62), but for a deleted account, which is nobody any more.
 */
export function personName(user: User): string {
  return user.former && !user.deleted ? t('{name} (former member)', { name: user.name }) : user.name;
}

/** A name the server put into its answer: of a deleted account (TEAM-184) in the reader's language. */
export function nameShown(name: string): string {
  return name === 'Deleted account' ? t('Deleted account') : name;
}

export function Avatar({ user, size = 24, label }: { user: User | undefined; size?: number; label?: string }) {
  const style = { width: size, height: size, fontSize: Math.round(size * 0.42), background: user?.color ?? 'var(--line-strong)' };

  return (
    <span className={user ? 'avatar' : 'avatar avatar-none'} style={style} title={label ?? (user ? personName(user) : t('Unassigned'))}>
      {user ? initials(user.name) : <Icon name="user" size={Math.round(size * 0.6)} />}
    </span>
  );
}
