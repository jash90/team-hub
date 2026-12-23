//! Which build of the web interface this server serves (TEAM-195): `vite build` writes its name into the
//! page (`web/scripts/build-id.mjs`), and a tab compares the one it was loaded from with this one.

use std::path::Path;

const MARK: &str = r#"<meta name="team-hub-build" content=""#;

/// The build in `web_dir`, read there each time: the interface can be built again under a running server.
/// `None` without a page, or with one that names no build.
pub fn served(web_dir: &Path) -> Option<String> {
    let page = std::fs::read_to_string(web_dir.join("index.html")).ok()?;
    let (id, _) = page.split_once(MARK)?.1.split_once('"')?;

    (!id.is_empty()).then(|| id.to_string())
}
