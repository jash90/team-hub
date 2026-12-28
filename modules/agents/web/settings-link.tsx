import { t } from '@/i18n/index.ts';
import { Link } from '@/router.tsx';
import { useSession } from '@/session.tsx';

/**
 * A message that names the agents' settings: a link for the owner of the organization, who alone can
 * change them there, plain text for everybody else. `beside` opens it in a new tab, for a form whose
 * text would be lost.
 */
export function SettingsMessage({ text, beside = false }: { text: string; beside?: boolean }) {
  const { user } = useSession();
  const name = t('Settings → AI agents');
  const at = user.orgRole === 'owner' ? text.indexOf(name) : -1;

  if (at < 0) {
    return <span>{text}</span>;
  }

  return (
    <span>
      {text.slice(0, at)}
      <Link href="/settings/agents" target={beside ? '_blank' : undefined}>
        {name}
      </Link>
      {text.slice(at + name.length)}
    </span>
  );
}
