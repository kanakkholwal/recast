//! Branch operations shared by the control socket, Tauri IPC and MCP.
//! All three go through [`BranchService`], so the CLI, the review panel and an agent cannot drift on payloads or guarantees.
//! A bundle journals render-state ops on a state hash (v1); a folder project journals document ops on a document hash (v2).

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use super::editor::ValidationIssue;
use super::editor_session::now_ms;
use super::error::{AppError, AppResult};
use super::run_blocking;
use super::types::AppState;
use crate::agent::check::ProjectFacts;
use crate::agent::guard;
use crate::agent::intents::{self, SilencePolicy, ZoomIntent};
use crate::agent::receipt::{receipt, Receipt};
use crate::project::journal::{self, Branch, BranchId, BranchStore, FieldChange, StateHash};
use crate::render::graph::RenderState;
use crate::render::ops::Op;

/// Emitted whenever a branch journal is created, appended to or removed.
pub const BRANCHES_CHANGED_EVENT: &str = "editor-branches:changed";

/// A branch without its ops, for list views.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummary {
    pub id: BranchId,
    pub author: String,
    pub label: Option<String>,
    /// The fork point as the journal spells it: a state hash for a bundle, a document hash for a folder.
    pub base: String,
    /// Sequence number of the newest entry; `0` on an empty branch.
    pub seq: u64,
    pub ops: usize,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Untouched long enough to be worth flagging to a reviewer. Never a reason
    /// to delete: the branch holds proposed work.
    pub stale: bool,
}

impl BranchSummary {
    fn of(branch: &Branch, now_ms: i64) -> Self {
        Self {
            stale: branch.is_stale(now_ms),
            ..Self::from(branch)
        }
    }
}

impl From<&Branch> for BranchSummary {
    fn from(branch: &Branch) -> Self {
        Self {
            id: branch.id.clone(),
            author: branch.author.clone(),
            label: branch.label.clone(),
            base: branch.base.to_string(),
            seq: branch.next_seq() - 1,
            ops: branch.op_count(),
            created_at_ms: branch.created_at_ms,
            updated_at_ms: branch.updated_at_ms,
            stale: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReport {
    pub changes: usize,
}

/// Branch operations against one running app.
pub struct BranchService<'a> {
    app: &'a AppHandle,
    state: &'a AppState,
}

impl<'a> BranchService<'a> {
    pub fn new(app: &'a AppHandle, state: &'a AppState) -> Self {
        Self { app, state }
    }

    /// A folder project journals document ops in its own `branches/`.
    fn folder(&self, project: &str) -> Option<super::branches_doc::DocBranches> {
        crate::project::v3::is_project_dir(std::path::Path::new(project))
            .then_some(super::branches_doc::DocBranches)
    }

    /// Forks a branch from the project's current state.
    /// Errors when the app data directory is unavailable, the project cannot be read, the id already holds proposed edits, or the project is at [`journal::MAX_BRANCHES_PER_PROJECT`].
    pub fn create(
        &self,
        project: &str,
        id: BranchId,
        author: String,
        label: Option<String>,
    ) -> AppResult<BranchSummary> {
        if let Some(folder) = self.folder(project) {
            let summary = folder.create(project, id, author, label)?;
            self.announce(project);
            return Ok(summary);
        }
        let base = StateHash::of(&load_project(project)?.render).map_err(AppError::msg)?;
        let branch = Branch::new(id, base, author, label, now_ms());
        self.store(project)?
            .create(&branch)
            .map_err(AppError::msg)?;
        self.announce(project);
        Ok(BranchSummary::from(&branch))
    }

    /// Journals that will not parse are skipped, so one corrupt file cannot hide the rest.
    /// Sweeps abandoned empty branches first: listing is the one call every surface makes, and housekeeping on a background timer would be a thread for a job that costs a directory read.
    pub fn list(&self, project: &str) -> AppResult<Vec<BranchSummary>> {
        if let Some(folder) = self.folder(project) {
            return Ok(folder.list(project));
        }
        let store = self.store(project)?;
        let now = now_ms();
        if !store.sweep(now).is_empty() {
            self.announce(project);
        }
        Ok(store
            .list()
            .iter()
            .filter_map(|id| store.load(id).ok())
            .map(|branch| BranchSummary::of(&branch, now))
            .collect())
    }

    pub fn load(&self, project: &str, id: &BranchId) -> AppResult<Branch> {
        self.store(project)?.load(id).map_err(AppError::msg)
    }

    /// Records `ops` as one atomic entry, replaying and validating first so a bad proposal is rejected where the author can still fix it, not at apply time.
    /// A rejected append leaves the journal untouched. Errors on an oversized batch, a moved `expect_base`, a stale `expect_seq`, an op that no longer fits, a violated invariant, or a failed write.
    pub fn append(
        &self,
        project: &str,
        id: &BranchId,
        idem_key: String,
        ops: serde_json::Value,
        expect_seq: Option<u64>,
        expect_base: Option<String>,
    ) -> AppResult<Receipt> {
        if let Some(folder) = self.folder(project) {
            let ops: Vec<recast_project::Op> = serde_json::from_value(ops).map_err(|e| {
                AppError::msg(format!(
                    "a folder project takes document ops (set, setText, insert, remove, move): {e}"
                ))
            })?;
            let receipt = folder.append(
                project,
                id,
                idem_key,
                ops,
                expect_seq,
                expect_base.as_deref(),
            )?;
            self.announce(project);
            return Ok(receipt);
        }
        let ops: Vec<Op> =
            serde_json::from_value(ops).map_err(|e| AppError::msg(format!("invalid ops: {e}")))?;
        let expect_base = expect_base.as_deref().map(parse_hash).transpose()?;
        let base = load_project(project)?;
        self.append_loaded(&base, project, id, idem_key, ops, expect_seq, expect_base)
    }

    /// Cuts the detected silences onto a branch: one call instead of read, compute and append.
    /// Refuses rather than journaling an empty entry when nothing meets the policy.
    pub fn remove_silences(
        &self,
        project: &str,
        id: &BranchId,
        idem_key: String,
        policy: SilencePolicy,
        expect_base: Option<String>,
    ) -> AppResult<Receipt> {
        if let Some(folder) = self.folder(project) {
            let receipt =
                folder.remove_silences(project, id, idem_key, policy, expect_base.as_deref())?;
            self.announce(project);
            return Ok(receipt);
        }
        let expect_base = expect_base.as_deref().map(parse_hash).transpose()?;
        let base = load_project(project)?;
        let silences = crate::silence::detect_blocking(
            base.audio_path.as_deref(),
            base.microphone_path.as_deref(),
            base.cursor_path.as_deref(),
            Default::default(),
        )
        .map_err(AppError::msg)?;
        let ops = intents::cuts_for_silences(&base.render, &silences, policy);
        if ops.is_empty() {
            return Err(AppError::msg(format!(
                "no silence meets the policy (min {:.2}s after {:.2}s padding, confidence >= {:.2}) out of {} detected; nothing appended",
                policy.min_duration,
                policy.pad,
                policy.min_confidence,
                silences.len()
            )));
        }
        self.append_loaded(&base, project, id, idem_key, ops, None, expect_base)
    }

    /// Places a zoom described on the output clock, converting to the recording's clock and filling every default.
    pub fn add_zoom(
        &self,
        project: &str,
        id: &BranchId,
        idem_key: String,
        intent: &ZoomIntent,
        expect_base: Option<String>,
    ) -> AppResult<Receipt> {
        if let Some(folder) = self.folder(project) {
            let receipt = folder.add_zoom(project, id, idem_key, intent, expect_base.as_deref())?;
            self.announce(project);
            return Ok(receipt);
        }
        let expect_base = expect_base.as_deref().map(parse_hash).transpose()?;
        let base = load_project(project)?;
        let map = crate::agent::axis::time_map(&base.render);
        let op = intents::zoom_op(&map, intent).map_err(AppError::msg)?;
        self.append_loaded(&base, project, id, idem_key, vec![op], None, expect_base)
    }

    #[allow(clippy::too_many_arguments)]
    fn append_loaded(
        &self,
        base: &Project,
        project: &str,
        id: &BranchId,
        idem_key: String,
        ops: Vec<Op>,
        expect_seq: Option<u64>,
        expect_base: Option<StateHash>,
    ) -> AppResult<Receipt> {
        guard::check_batch_size(ops.len()).map_err(AppError::msg)?;
        let current = StateHash::of(&base.render).map_err(AppError::msg)?;
        if let Some(expected) = expect_base.filter(|expected| *expected != current) {
            return Err(stale(expected, current));
        }

        let store = self.store(project)?;
        let mut branch = store.load(id).map_err(AppError::msg)?;
        let before = branch.materialize(&base.render).map_err(AppError::msg)?;
        let outcome = branch
            .append(idem_key, ops, expect_seq, now_ms())
            .map_err(AppError::msg)?;

        let proposed = branch.materialize(&base.render).map_err(AppError::msg)?;
        // A retried idem key proposes nothing new, so re-judging it would turn a settled no-op into a failure.
        if outcome.is_recorded() {
            if let Err(issues) = super::validate_render_state(&proposed, base.duration) {
                return Err(rejected(id, &issues));
            }
        }
        let compacted = branch.needs_compaction();
        if compacted {
            branch
                .compact(&base.render, now_ms())
                .map_err(AppError::msg)?;
        }

        store.save(&branch).map_err(AppError::msg)?;
        self.announce(project);
        receipt(
            &before,
            &proposed,
            branch.base,
            &base.facts(),
            outcome.seq(),
            outcome.is_recorded(),
            compacted,
        )
        .map_err(AppError::msg)
    }

    pub fn truncate(&self, project: &str, id: &BranchId, seq: u64) -> AppResult<BranchSummary> {
        if let Some(folder) = self.folder(project) {
            let summary = folder.truncate(project, id, seq)?;
            self.announce(project);
            return Ok(summary);
        }
        let store = self.store(project)?;
        let mut branch = store.load(id).map_err(AppError::msg)?;
        let now = now_ms();
        branch.truncate_after(seq, now);
        store.save(&branch).map_err(AppError::msg)?;
        self.announce(project);
        Ok(BranchSummary::of(&branch, now))
    }

    /// The render state the branch would produce.
    pub fn materialize(&self, project: &str, id: &BranchId) -> AppResult<RenderState> {
        if let Some(folder) = self.folder(project) {
            return folder.materialize(project, id);
        }
        self.load(project, id)?
            .materialize(&load_project(project)?.render)
            .map_err(AppError::msg)
    }

    /// Leaf-level changes the branch would make, in path order.
    pub fn diff(&self, project: &str, id: &BranchId) -> AppResult<Vec<FieldChange>> {
        if let Some(folder) = self.folder(project) {
            return folder.diff(project, id);
        }
        let base = load_project(project)?.render;
        let proposed = self
            .load(project, id)?
            .materialize(&base)
            .map_err(AppError::msg)?;
        journal::diff(&base, &proposed).map_err(AppError::msg)
    }

    pub fn discard(&self, project: &str, id: &BranchId) -> AppResult<()> {
        if let Some(folder) = self.folder(project) {
            folder.discard(project, id)?;
            self.announce(project);
            return Ok(());
        }
        self.store(project)?.remove(id).map_err(AppError::msg)?;
        self.announce(project);
        Ok(())
    }

    /// Writes the branch into the project, then deletes it. Fast-forward only: materializing against the state the write-lock just loaded rejects a project edited since the fork.
    /// Errors on `editor_locked`, a moved fork point, or a validation failure on the resulting state.
    pub fn apply(&self, project: &str, id: &BranchId, writer_id: &str) -> AppResult<ApplyReport> {
        if let Some(folder) = self.folder(project) {
            super::try_acquire_write(
                self.state,
                std::path::PathBuf::from(project),
                super::types::EditorWriterKind::Agent,
                writer_id.to_string(),
            )
            .map_err(|e| AppError::msg(e.to_string()))?;
            let report = folder.apply(project, id)?;
            super::record_activity(self.state);
            super::editor_session::commit(self.state, self.app);
            let _ = self.app.emit(
                "editor-state:changed",
                serde_json::json!({ "path": project, "summary": format!("Branch {id} applied") }),
            );
            self.announce(project);
            return Ok(report);
        }
        let store = self.store(project)?;
        let branch = store.load(id).map_err(AppError::msg)?;

        let changes =
            super::patch_render_state(self.state, self.app, project, writer_id, |current| {
                let proposed = branch.materialize(current).map_err(|e| e.to_string())?;
                let changes = journal::diff(current, &proposed)
                    .map_err(|e| e.to_string())?
                    .len();
                *current = proposed;
                Ok(changes)
            })?;

        store.remove(id).map_err(AppError::msg)?;
        self.announce(project);
        Ok(ApplyReport { changes })
    }

    fn store(&self, project: &str) -> AppResult<BranchStore> {
        branch_store(self.app, project)
    }

    fn announce(&self, project: &str) {
        let _ = self.app.emit(
            BRANCHES_CHANGED_EVENT,
            serde_json::json!({ "path": project }),
        );
    }
}

/// Journals live under the app data dir rather than beside the `.recast`: they
/// are pending work, so the temp-dir sweeper must not reclaim them.
pub fn branch_store(app: &AppHandle, project_path: &str) -> AppResult<BranchStore> {
    let root = app
        .path()
        .app_data_dir()
        .map_err(|e| AppError::msg(format!("app_data_dir unavailable: {e}")))?;
    Ok(BranchStore::new(root.join("branches").join(
        journal::project_key(std::path::Path::new(project_path)),
    )))
}

/// The project's saved edits plus what validation, checks and silence detection need to know about its media.
struct Project {
    render: RenderState,
    duration: f64,
    audio_path: Option<String>,
    microphone_path: Option<String>,
    cursor_path: Option<String>,
    has_camera: bool,
}

impl Project {
    fn facts(&self) -> ProjectFacts {
        ProjectFacts {
            source_duration: self.duration,
            has_camera: self.has_camera,
            has_cursor_track: self.cursor_path.is_some(),
        }
    }
}

fn load_project(project_path: &str) -> AppResult<Project> {
    tauri::async_runtime::block_on(super::load_document(project_path.to_string())).map(|doc| {
        Project {
            render: doc.render_state,
            duration: doc.metadata.duration,
            audio_path: doc.audio_path,
            microphone_path: doc.microphone_path,
            cursor_path: doc.cursor_path,
            has_camera: doc.camera_path.is_some(),
        }
    })
}

/// A hash as the wire carries it, so a caller can pass back exactly what a read printed.
pub fn parse_hash(hex: &str) -> AppResult<StateHash> {
    serde_json::from_value(serde_json::Value::String(hex.to_string())).map_err(|_| {
        AppError::msg(format!(
            "'{hex}' is not a state hash; pass the `hash` a read returned"
        ))
    })
}

/// Phrased as instructions, like `rejected`: the fix is a fresh read, not a retry.
fn stale(expected: StateHash, actual: StateHash) -> AppError {
    AppError::msg(format!(
        "not appended: you read the project at {expected} but it is now at {actual}. Re-read it (recast_project_head), patch your plan, and append again with the new hash."
    ))
}

/// Phrased as instructions: this reaches a model as tool output, and the useful
/// next move is a corrected op rather than an apology.
fn rejected(id: &BranchId, issues: &[ValidationIssue]) -> AppError {
    let detail = issues
        .iter()
        .map(|issue| format!("{} ({})", issue.field, issue.reason))
        .collect::<Vec<_>>()
        .join(", ");
    AppError::msg(format!(
        "not appended: the state branch '{id}' would produce is invalid at {detail}.          The branch is unchanged. Correct the op and append again."
    ))
}

/// Run `job` off the UI thread, handing it the service.
/// Tauri commands that block the main thread freeze the macOS WKWebView, and every branch call reads or writes the project.
async fn off_thread<T, F>(app: AppHandle, job: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&BranchService<'_>) -> AppResult<T> + Send + 'static,
{
    run_blocking("branch", move || {
        let state = app.state::<AppState>();
        job(&BranchService::new(&app, &state))
    })
    .await
}

fn parse_id(branch: String) -> AppResult<BranchId> {
    BranchId::new(branch).map_err(AppError::msg)
}

#[tauri::command]
pub async fn list_branches(
    app: AppHandle,
    project_path: String,
) -> Result<Vec<BranchSummary>, AppError> {
    off_thread(app, move |service| service.list(&project_path)).await
}

#[tauri::command]
pub async fn create_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
    author: String,
    label: Option<String>,
) -> Result<BranchSummary, AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| {
        service.create(&project_path, id, author, label)
    })
    .await
}

#[tauri::command]
pub async fn append_to_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
    idem_key: String,
    ops: serde_json::Value,
    expect_seq: Option<u64>,
    expect_base: Option<String>,
) -> Result<Receipt, AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| {
        service.append(&project_path, &id, idem_key, ops, expect_seq, expect_base)
    })
    .await
}

#[tauri::command]
pub async fn diff_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
) -> Result<Vec<FieldChange>, AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| service.diff(&project_path, &id)).await
}

#[tauri::command]
pub async fn materialize_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
) -> Result<RenderState, AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| service.materialize(&project_path, &id)).await
}

#[tauri::command]
pub async fn truncate_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
    seq: u64,
) -> Result<BranchSummary, AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| {
        service.truncate(&project_path, &id, seq)
    })
    .await
}

#[tauri::command]
pub async fn discard_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
) -> Result<(), AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| service.discard(&project_path, &id)).await
}

#[tauri::command]
pub async fn apply_branch(
    app: AppHandle,
    project_path: String,
    branch: String,
    writer_id: String,
) -> Result<ApplyReport, AppError> {
    let id = parse_id(branch)?;
    off_thread(app, move |service| {
        service.apply(&project_path, &id, &writer_id)
    })
    .await
}
