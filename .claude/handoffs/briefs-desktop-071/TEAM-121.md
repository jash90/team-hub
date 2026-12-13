# TEAM-121: debug builds of the desktop app can be driven by agents over a local bridge

Read TEAM-121 (teamhub MCP get_issue). User request, 2026-12-11: "for the debug build of the app, add a way to manage it
easily with Claude Code, Codex and so on, so debugging is easier: no mouse clicks, connect over a CLI, an API or anything
and click and switch options in the app that way. Only for the debug app."

Why: driving the notarized app through macOS Accessibility (cua-driver) on the Mac was slow and brittle: the WebKit view
does not scroll from the background, the native folder dialog (Settings → Repositories folder, Repositories → Choose
folder…) cannot be scripted, argent refuses hardened builds.

Settled:
- Debug builds only. Nothing of it may be compiled into a release build (the release workflow builds with `tauri build`,
  i.e. `--release`). Prefer the established tool: `tauri-plugin-mcp-bridge` (crate docs/README: check the current version,
  e.g. 0.13, with `npx -y ctx7@latest` or crates.io/docs.rs/GitHub hypothesi/mcp-server-tauri) which the Tauri MCP server
  (`@hypothesi/tauri-mcp-server`: driver_session, ipc_execute_command, ipc_get_backend_state, webview_interact,
  webview_execute_js, webview_screenshot, webview_dom_snapshot, read_logs, manage_window) connects to over a WebSocket.
  Claude Code and Codex both take that MCP server.
- Make the dependency impossible in release: e.g. an optional dependency behind a cargo feature (`agent-bridge`) that only
  the dev command enables (`tauri dev --features agent-bridge` via an npm script, or `build.features` only for dev), AND
  the registration under `#[cfg(all(debug_assertions, feature = "agent-bridge"))]`. Add a check that fails if a release
  build would include it (a unit test on the feature/cfg, plus a step in desktop-check or desktop-release that the release
  build's feature list does not contain it, or `cargo tree -e features --release` / the binary has no bridge symbol;
  pick something cheap and reliable). Keep `apps/desktop/src-tauri/Cargo.lock` current (--locked CI).
- Bind 127.0.0.1 only (`Builder::new().bind_address("127.0.0.1")` or the crate's equivalent), not 0.0.0.0.
- SECURITY (essential): the app has TWO webviews (src-tauri/src/stage.rs): the app's own local UI and the TRACKER, which
  loads the team-hub server's remote pages. "The tracker cannot call the app" (README, release notes) must stay true.
  The bridge's capability/permission (`mcp-bridge:default` or whatever it needs) is granted ONLY to the local UI
  webview/window label, never to the tracker webview or any remote URL. Read src-tauri/capabilities/* and stage.rs
  (`local_only` guards on commands) and keep every existing guard. If the plugin's JS side needs `withGlobalTauri`, only
  enable it in the debug config and only if needed (ipc_monitor is optional; leave it out if it would expose `window.__TAURI__`
  to the tracker).
- No native dialog needed for automation: every action that today needs the native folder picker has a command that takes
  a path (the repositories folder setting already saves through settings; map a repo / clone into a folder: check
  core/src/commands.rs and src-tauri commands) and is callable over the bridge (`ipc_execute_command`). If such a command
  exists only behind the dialog, split it so the dialog is a UI wrapper around a path-taking command.
- Docs: apps/desktop/README.md section "Driving a debug build from an agent": how to start it (`npm run tauri:agent` or
  similar), the MCP config for Claude Code (`claude mcp add tauri -- npx -y @hypothesi/tauri-mcp-server`) and Codex
  (`~/.codex/config.toml` `[mcp_servers.tauri]`), the port, and examples (open Settings, set the repositories folder by
  path, check for updates, read the runner status, start a thread for an issue).
- Building on this Mac is allowed for the final manual check only by the coordinator; lanes build on linux-desktop.

Out of scope: release notes/version (coordinator), any change to release builds' behaviour.
