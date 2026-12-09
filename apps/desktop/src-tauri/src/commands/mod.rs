pub(crate) mod assets;
pub(crate) mod auth;
pub(crate) mod branches;
pub(crate) mod cloud;
pub(crate) mod document;
mod editor;
pub(crate) mod editor_session;
pub(crate) mod error;
pub(crate) mod export;
pub(crate) mod export_queue;
pub(crate) mod extensions;
pub(crate) mod ffmpeg;
pub(crate) mod files;
pub(crate) mod gdrive;
pub(crate) mod intent;
pub(crate) mod profiles;
mod recording;
pub(crate) mod screenshot;
pub(crate) mod system;
pub(crate) mod types;

pub use assets::*;
pub use auth::*;
pub use branches::*;
pub mod branches_doc;
pub use cloud::*;
pub use document::*;
pub(crate) use editor::extract_single_thumbnail;
pub use editor::*;
pub(crate) use editor_session::*;
pub use export_queue::*;
pub use extensions::*;
pub use files::*;
pub use gdrive::*;
pub use intent::*;
pub use profiles::*;
pub use recording::*;
pub use system::*;

use std::path::{Path, PathBuf};

use error::{AppError, AppResult};

/// Runs `job` on the blocking pool so a heavy command never runs on the main thread (freezes macOS WKWebView).
/// A panic in `job` surfaces as `"<label> task panicked: …"`.
pub(crate) async fn run_blocking<T, E>(
    label: &'static str,
    job: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> AppResult<T>
where
    T: Send + 'static,
    E: Into<AppError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|e| AppError::msg(format!("{label} task panicked: {e}")))?
        .map_err(Into::into)
}

/// Build a collision-free path inside `dir` for `<stem>.<ext>`.
/// If the plain name is free it's used as-is; otherwise a counter is appended the way Explorer/Finder disambiguate duplicates — `<stem> (1).<ext>`, `<stem> (2).<ext>`, and so on.
pub(crate) fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let plain = dir.join(format!("{stem}.{ext}"));
    if !plain.exists() {
        return plain;
    }
    let mut counter = 1u32;
    loop {
        let candidate = dir.join(format!("{stem} ({counter}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        counter += 1;
    }
}
