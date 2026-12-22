import { t } from '../i18n/index.ts';

/**
 * What works differently while the instance sends no mail, for whoever runs it, and what setting
 * mail up then asks of people. Owners and members have short notes of their own where it concerns them.
 */
export function WithoutMail() {
  return (
    <>
      <ul className="without-mail">
        <li>{t('Nobody can be invited by mail, not even people an import brought. An owner who adds somebody gets a link to hand over, or types a password for them instead.')}</li>
        <li>
          {t('Somebody who has an account already accepts through that link with the account they have. If their address was confirmed before, the invitation is in their profile as well. Whoever cannot sign in needs a link that whoever runs the server prints with the command below.')}
        </li>
        <li>
          {t('Nobody can be sent a link to set a new password. Whoever runs the server prints one with this command, which the page for a forgotten password names too:')} <code>team-hub reset-password &lt;e-mail&gt;</code>
        </li>
        <li>{t('Addresses are not confirmed. While anybody may register, somebody can take an address that is not theirs, and can find out whether an address has an account.')}</li>
        <li>{t('News about issues and requests to join show only in the app, there is no daily summary, and owners are not told when somebody accepts an invitation.')}</li>
        <li>{t('News from before mail is set up is not mailed later. Only the first daily summary of somebody who chose one may list what they have not read yet.')}</li>
      </ul>
      <p className="muted">
        {t('Once mail is set up, an account whose address was never confirmed confirms it before it founds an organization or asks to join one. Owners of an organization founded by somebody who registered then add people by invitation only, without typing a password.')}
      </p>
    </>
  );
}
