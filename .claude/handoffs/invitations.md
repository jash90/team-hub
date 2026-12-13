# Invitations through Resend, tabs (2026-11-30)
- Merged: PR #4 (1e91d12, tabs do not scroll vertically), PR #5 (2cbc022, invitations). A merge deploys production.
- Core: services/mail.rs (Resend; secret `mail:resend`, setting `mail.from`), services/invitations.rs, table `invitation`, api/invitations.rs. UI: settings-people.tsx, settings-mail.tsx, InviteView in auth.tsx (`/invite#token`).
- Send first, then store: a failed resend leaves the old link valid. Activation and the new e-mail only on acceptance; old sessions and API tokens go.
- Local trial: TEAM_HUB_RESEND_URL points at a stand-in. Tests never reach Resend.
- User does: verify the domain in Resend, enter sender + key in Settings → E-mail, check the TEAM_HUB_BASE_URL warning there.
- Red on main: `code_moves_the_issue_through_the_workflow`.
- Open questions: see project-deletion.md.
