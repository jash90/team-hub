# TEAM-122: the updater's messages are shown in the interface's language

Read TEAM-122 (teamhub MCP get_issue). In the 0.7.1 check, Settings → Updates → Check for updates showed, in a Polish
interface, the English text from apps/desktop/src-tauri/src/update.rs `explain()`: "The newest published release offers no
update file (latest.json), so there is nothing to update to from here. Its page may still have a newer installer."

Build:
- Every updater text the person sees is in the UI's language: `explain()`'s cases (no latest.json, the system is not in
  latest.json, network, signature, other), the "you have the newest version" result, install failures, and the tray
  dialogs (tray "Check for updates" → dialog). Preferred design: the commands return a reason code (+ detail) and the UI
  (ui/src/views/updates.tsx) renders its own `t('…')` text with Polish in ui/src/pl.ts (npm run i18n passes). For the tray
  dialog, which is native and shown from Rust, use the app's current UI language (how does the app know it? check how
  other native dialogs/notifications pick Polish, e.g. main.rs NO_THREADS dialogs; if all native dialogs are English today,
  make the tray path open the window's Settings → Updates card instead of a native dialog, or pass the language).
- Keep English for logs.
- Tests: the reason mapping in Rust (unit) and that every reason has a Polish UI text (an i18n test or the existing check).

Out of scope: release notes/version.
