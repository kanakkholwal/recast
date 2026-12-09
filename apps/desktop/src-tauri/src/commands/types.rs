use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri_plugin_global_shortcut::Shortcut;

use crate::commands::export::cuts_speed::TimeSpanWire;
use crate::project::Format;
use crate::recording::TrackOffsets;
use crate::render::graph::RenderState;

pub const THUMBNAIL_WIDTH: u32 = 320;
pub const THUMBNAIL_HEIGHT: u32 = 180;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    /// capturekit's own id, opaque to the frontend and passed straight back.
    pub id: u64,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    pub thumbnail: Option<String>,
    /// Monitor refresh rate in Hz (rounded), e.g. 60 / 120 / 144. The capture
    /// pipeline can't deliver more unique frames per second than this, so the
    /// recording UI uses it to gate the offered frame-rate options. 0 when the
    /// platform couldn't report it (UI then falls back to 60).
    pub refresh_hz: u32,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    /// capturekit's own id, opaque to the frontend and passed straight back.
    pub id: u64,
    pub pid: u32,
    pub app_name: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_minimized: bool,
    pub thumbnail: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RecordingEntry {
    pub filename: String,
    pub path: String,
    pub size_bytes: u64,
    /// Birth time (fs creation time) in epoch seconds. Falls back to `modified`
    /// on filesystems/platforms where birth time isn't reported (e.g. ext4).
    /// Used to label the recording date in the library.
    pub created: u64,
    /// Last-modified time in epoch seconds. Drives "what was I last editing"
    /// surfaces like the library's Continue card — birth time can be stale if
    /// the file was only touched (e.g. a thumbnail regen) after recording.
    pub modified: u64,
    /// `.recast` only: a legacy v1 bundle the editor must migrate first.
    /// Detected from the ZIP central directory, no extraction.
    pub needs_migration: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct VideoMetadata {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: String,
    pub size_bytes: u64,
}

/// How the face camera was captured: it is always recorded to its own file and composited at export, so the overlay stays editable.
/// The reason a file is missing matters, since "switched off" and "project predates camera capture" look identical and blaming a toggle that did not exist is wrong.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum CameraCapture {
    /// Captured to its own track; the overlay is editable.
    Separate,
    /// The recording ran with the camera off (or this isn't a Recast project).
    Off,
    /// The camera WAS requested but no track arrived — device busy, permission
    /// denied, or the flush never landed. A warning fired at record time; this
    /// keeps the editor from blaming the user for a toggle they did set.
    Failed,
    /// Bundle written before `media` metadata existed, so capture is unknowable.
    Legacy,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorDocument {
    pub project_path: String,
    pub media_path: String,
    pub cursor_path: Option<String>,
    pub edits_path: Option<String>,
    pub audio_path: Option<String>,
    pub microphone_path: Option<String>,
    pub camera_path: Option<String>,
    /// Why `camera_path` is (or isn't) there. Not inferable from the path alone.
    pub camera_capture: CameraCapture,
    /// Measured lag of each companion track behind video frame 0, so the
    /// preview lines them up the same way the export does.
    pub track_offsets: TrackOffsets,
    pub metadata: VideoMetadata,
    pub render_state: RenderState,
    /// `None` for a plain video opened without a project.
    pub format: Option<Format>,
    /// True when the editor must convert a `.recast` archive into a project directory before loading it.
    pub needs_migration: bool,
}

impl EditorDocument {
    /// An archive, answered without reading it: the editor stops on `needs_migration`
    /// and prompts, so every other field would be thrown away.
    #[must_use]
    pub fn needing_conversion(path: String) -> Self {
        Self {
            project_path: path.clone(),
            media_path: path,
            cursor_path: None,
            edits_path: None,
            audio_path: None,
            microphone_path: None,
            camera_path: None,
            camera_capture: CameraCapture::Off,
            track_offsets: crate::recording::TrackOffsets::default(),
            metadata: VideoMetadata::default(),
            render_state: RenderState::default(),
            format: None,
            needs_migration: true,
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RecordingStartResult {
    pub warnings: Vec<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CameraDeviceInfo {
    pub id: String,
    pub name: String,
    pub status: String,
    pub status_message: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CameraValidationResult {
    pub id: String,
    pub name: String,
    pub status: String,
    pub status_message: Option<String>,
    pub probed_at_unix_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct LastSource {
    /// "monitor", "window", or "region"
    pub kind: String,
    pub id: u32,
    pub label: String,
    /// Present for region selections; virtual desktop coords.
    pub region_x: Option<i32>,
    pub region_y: Option<i32>,
    pub region_width: Option<u32>,
    pub region_height: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub output_dir: Option<String>,
    #[serde(default)]
    pub last_source: Option<LastSource>,
    /// When true, closing the main window hides it to the system tray instead
    /// of exiting. The tray's "Quit Recast" item is the canonical exit. Users
    /// who don't want background tray presence can flip this off in Settings.
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    /// When true, the floating recording panel is excluded from screen capture
    /// (Windows `WDA_EXCLUDEFROMCAPTURE`, macOS `NSWindow.sharingType = .none`)
    /// so Recast's own controls don't appear in the recorded video. Default on.
    /// No effect on Linux, which has no per-window exclusion API.
    #[serde(default = "default_hide_panel_from_capture")]
    pub hide_panel_from_capture: bool,
    /// Telemetry consent mirrored from the frontend store, so the native crash reporter reads it without IPC.
    /// Product analytics is strictly opt-in and crash reporting is default-on; `install_id` is the anonymous `distinct_id` shared with JS events.
    #[serde(default)]
    pub telemetry_product: bool,
    #[serde(default = "default_telemetry_errors")]
    pub telemetry_errors: bool,
    #[serde(default)]
    pub install_id: Option<String>,
    /// Self-hosting override for the cloud API base URL; `None` means the bundled default endpoint.
    /// Validated to an absolute http(s) URL before storing, and the resolver falls back to the default if it is ever absent or malformed.
    #[serde(default)]
    pub cloud_api_url: Option<String>,
    /// Opt-in verbose diagnostic logging, off by default so release builds log only warnings and errors.
    /// Turning it on drops the runtime level to Debug, capturing backend and forwarded webview logs in the rotating file for a support bundle.
    #[serde(default)]
    pub diagnostic_logging: bool,
    /// Translucent window backdrop (Win11 Mica/Acrylic, macOS vibrancy). Off by
    /// default; solid on Win10 and unsupported GPUs regardless.
    #[serde(default)]
    pub window_transparency: bool,
    /// Whether `setup()` tries to install the `recast` CLI on first launch; default true, since most users want it ready for a terminal or an agent.
    /// The settings panel exposes a toggle so a user who removed it can also disable the auto-attempt.
    #[serde(default = "default_cli_auto_install")]
    pub cli_auto_install: bool,
    /// Whether we've already attempted the first-launch auto-install. We
    /// only attempt once per app install (per user), so a successful install
    /// is sticky, and an install that errored once doesn't loop forever.
    #[serde(default)]
    pub cli_install_attempted: bool,
    /// Record through the FFmpeg-free GPU writer instead of piping frames to FFmpeg; Windows-only, and refused for a cropped recording whose metadata would then disagree.
    /// Default off because the native path, though complete and tested, has only run on the author's hardware; `RECAST_NATIVE_ENCODER=1` overrides.
    #[serde(default)]
    pub native_encoder: bool,
    /// Lets an agent land ops on the open project directly (one undo step each) instead of proposing on a branch.
    #[serde(default)]
    pub agent_live_apply: bool,
}

fn default_cli_auto_install() -> bool {
    true
}

fn default_close_to_tray() -> bool {
    true
}

fn default_hide_panel_from_capture() -> bool {
    true
}

fn default_telemetry_errors() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            output_dir: None,
            last_source: None,
            close_to_tray: true,
            hide_panel_from_capture: true,
            telemetry_product: false,
            telemetry_errors: true,
            install_id: None,
            cloud_api_url: None,
            diagnostic_logging: false,
            window_transparency: false,
            cli_auto_install: true,
            cli_install_attempted: false,
            native_encoder: false,
            agent_live_apply: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GifSettings {
    /// Override frame rate. `None` means use the quality profile's `gif_fps`.
    #[serde(default)]
    pub fps: Option<u32>,
    /// "low" | "medium" | "high" — drives palette size + dither bias.
    #[serde(default = "default_gif_quality")]
    pub quality: String,
    /// "infinite" | "once" | a non-negative integer count.
    #[serde(default = "default_gif_loop")]
    pub r#loop: serde_json::Value,
    /// "bayer" | "sierra2" | "none".
    #[serde(default = "default_gif_dither")]
    pub dither: String,
}

fn default_gif_quality() -> String {
    "medium".into()
}
fn default_gif_loop() -> serde_json::Value {
    serde_json::Value::String("infinite".into())
}
fn default_gif_dither() -> String {
    "bayer".into()
}

impl Default for GifSettings {
    fn default() -> Self {
        Self {
            fps: None,
            quality: default_gif_quality(),
            r#loop: default_gif_loop(),
            dither: default_gif_dither(),
        }
    }
}

impl GifSettings {
    /// Resolve the FFmpeg `-loop` argument. `0` = infinite, `-1` = play once, `n` = play n times.
    pub fn ffmpeg_loop_arg(&self) -> i64 {
        match &self.r#loop {
            serde_json::Value::String(s) if s == "infinite" => 0,
            serde_json::Value::String(s) if s == "once" => -1,
            serde_json::Value::Number(n) => n.as_i64().unwrap_or(0).max(-1),
            _ => 0,
        }
    }

    /// Maximum colours in the generated palette. Caps at 256 (GIF limit).
    pub fn max_colors(&self) -> u32 {
        match self.quality.as_str() {
            "low" => 64,
            "high" => 256,
            _ => 128, // "medium"
        }
    }
}

/// A subtitle sidecar to write next to a successful export, on the OUTPUT
/// timeline (trim + cuts + speed already applied by the frontend). Written by the
/// export worker after the encode so it survives closing the source editor; the
/// frontend used to write it after the invoke resolved.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionSidecar {
    /// "vtt" | "srt".
    pub format: String,
    pub transcript: crate::transcription::Transcript,
}

// Serialize too: the queue persists the whole request to a payload file, so a job survives its editor closing and an app restart.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub export_id: String,
    pub input_path: String,
    pub format: String,
    pub quality: String,
    /// Encoder *effort* axis ("fast" | "balanced" | "quality"), orthogonal to
    /// `quality` (which is resolution/CRF). Absent/unknown → "balanced", which
    /// reproduces the historical encoder settings exactly.
    #[serde(default)]
    pub speed: Option<String>,
    pub render_state: RenderState,
    #[serde(default)]
    pub gif_settings: Option<GifSettings>,
    /// Output frame rate for MP4/WebM. `None` keeps the source recording's rate
    /// (the quality-preserving default). Only values ≤ source are offered in the
    /// UI, so the export never duplicates frames. GIF ignores this and uses
    /// `gif_settings.fps`.
    #[serde(default)]
    pub fps: Option<f64>,
    /// Burn the generated captions into the video (overlay). The transcript +
    /// style come from the render state's `transcript`/`captionStyle`
    /// passthrough; this is a no-op when there's no transcript. Ignored for GIF.
    #[serde(default)]
    pub burn_captions: bool,
    /// Optional subtitle sidecar to write next to the export on success. `None`
    /// when the user chose no sidecar or there is no transcript.
    #[serde(default)]
    pub caption_sidecar: Option<CaptionSidecar>,
    /// The editor's resolved kept-timeline (trim, cuts, splits and per-segment
    /// speed already applied), in original-recording seconds. When present the
    /// export replays it instead of re-deriving the same thing from the render
    /// state; absent payloads (agent/MCP, older queued jobs) still derive.
    #[serde(default)]
    pub time_map: Option<Vec<TimeSpanWire>>,
    /// Browser-rendered, already-composited video (Phase 4): when present the job
    /// takes the mux-only path (`-c:v copy` + audio) instead of the Rust
    /// filter_complex compositor. Absent = the classic full Rust export.
    #[serde(default)]
    pub browser_video_path: Option<String>,
    /// Render through the engine rather than the FFmpeg filtergraph. Set from
    /// the experimental flag; `RECAST_ENGINE_EXPORT` overrides it either way.
    #[serde(default)]
    pub engine_export: bool,
}

#[derive(Clone, Copy)]
pub struct ExportProfile {
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub mp4_crf: u32,
    pub mp4_preset: &'static str,
    pub mp4_nvenc_cq: u32,
    pub webm_crf: u32,
    pub gif_fps: u32,
}

/// Backend-owned staging config for the next recording. The CLI mutates it
/// (`select`/`set`), `rec start` without explicit flags uses it, and the panel
/// renders it (Phase 3b). Maps directly onto `start_recording`'s arguments.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct CaptureIntent {
    /// "display" | "window" | "region". None until a source is chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_type: Option<String>,
    pub target_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<crate::capture::RegionRect>,
    pub options: crate::recording::RecordingOptions,
    /// Pre-roll seconds. The countdown is a frontend concern, stored here so the
    /// panel and CLI agree. None inherits the global default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub countdown: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_profile_id: Option<String>,
}

pub struct AppState {
    // `Arc` so `stop_recording` can hand an owned handle to a blocking worker; its join plus a 30s FFmpeg re-encode froze the macOS WebView.
    pub recording_manager: Arc<crate::recording::RecordingManager>,
    pub last_file_path: parking_lot::Mutex<Option<String>>,
    /// Read-mostly (output dir, tray pref, telemetry consent and cloud URL are read on hot paths, written only on a settings change), so a `RwLock` lets readers proceed concurrently.
    /// Writers must mutate, snapshot, then DROP the guard before calling `save_config`: never hold the lock across the disk write.
    pub config: parking_lot::RwLock<AppConfig>,
    /// Per-run cancellation tokens for active exports, keyed by export session id.
    /// `export_video` inserts a fresh `Arc<AtomicBool>` on entry and removes it on
    /// exit; `cancel_export` looks up a specific session and flips only that flag.
    pub export_cancel: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// The in-flight device-authorization poller, replaced by `auth_start` and aborted by `auth_cancel`; only one may be live, so `auth_start` rejects when this is `Some`.
    /// A `JoinHandle` rather than an `AbortHandle` so it can also be awaited for graceful shutdown later.
    pub auth_poller: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    /// `.recast` file path the OS handed us via argv on cold start. The
    /// frontend drains this on main-window mount with `take_pending_open_file`
    /// and routes to a new editor window. `None` after drain — warm-start
    /// opens go through the `app://open-recast` event instead.
    pub pending_open_file: Mutex<Option<PathBuf>>,
    /// Display/system-sleep inhibitor. Recording holds it across start→stop;
    /// `export_video` takes a scoped lease. See `crate::power`.
    pub power: crate::power::PowerManager,
    /// Set when the app was launched via the jump list's "New Recording" task
    /// (`--new-recording` in argv). The main window drains it on mount and opens
    /// the recording panel. Warm-start launches use the single-instance event.
    pub pending_new_recording: AtomicBool,
    /// Backend-owned selection for the next recording. Mutated by the CLI
    /// (`select`/`set`) and, in Phase 3b, the panel; `capture-intent:changed`
    /// broadcasts edits. RwLock: read at start, written on each tweak.
    pub capture_intent: parking_lot::RwLock<CaptureIntent>,
    /// Backend-owned recording profiles, shared by the panel, profile picker,
    /// and CLI (`recast profile list/use`). Persisted to `recast_profiles.json`;
    /// `recording-profiles:changed` broadcasts edits. See `commands::profiles`.
    pub profiles: parking_lot::RwLock<crate::commands::profiles::ProfilesState>,
    /// False while `profiles` is the ephemeral in-memory seed (no profiles file
    /// yet). The frontend reads this to migrate its `localStorage` profiles into
    /// the backend exactly once; `set_profiles` flips it true.
    pub profiles_initialized: AtomicBool,
    /// Embedded local store (SQLite). Backs the export queue and, later, the
    /// recordings/exports index. See `crate::db`.
    pub db: crate::db::Db,
    /// Wakes the serial export worker whenever the queue changes (enqueue, cancel
    /// of a queued item, retry). The worker `await`s this, then drains all queued
    /// jobs one at a time. See `commands::export_queue`.
    pub export_wake: Arc<tokio::sync::Notify>,
    /// OS-wide hotkeys, stored so `run` can unregister each on exit.
    /// An unclean close otherwise leaves the hotkey bound to a dead process, and every later launch logs `HotKey already registered` for the life of the OS.
    pub registered_shortcuts: Mutex<Vec<Shortcut>>,
    /// Per-project editor write-lock: the CLI agent and GUI user both go through it, so the loser sees `editor_locked` or a banner with disabled mutators.
    /// Initialised empty in `setup()`; `load_on_startup` may revive a session from `recast_session.json` when the previous holder's PID is still alive.
    pub editor_session: parking_lot::RwLock<EditorSession>,
}

/// Who currently holds the editor write-lock, if anyone; both the UI and an agent go through the same `try_acquire_write`.
/// The discriminator exists so the GUI can say "Agent is editing" rather than "you are editing", since it is implicitly its own holder once a project is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
// camelCase == lowercase for these one-word variants; tauri-typegen only understands camelCase.
#[serde(rename_all = "camelCase")]
pub enum EditorWriterKind {
    Ui,
    Agent,
}

/// Editor write-lock state. Lives in `AppState.editor_session`. The mutating
/// helpers in `commands::editor_session` are the only legitimate writers;
/// readers (the GUI's derived `isWriteLockedByAgent`) just take a shared read.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorSession {
    /// `None` when idle. Set to the locked project's absolute path while held.
    pub project_path: Option<PathBuf>,
    /// `None` when idle.
    pub writer: Option<EditorWriterKind>,
    /// Free-form identifier: `"ui:<user>"` for the GUI, `"agent:<id>"` (the
    /// agent's session ID) for the CLI. Surfaced verbatim in the
    /// `editor_locked` error so the other side can name the holder.
    pub writer_id: String,
    /// Unix-epoch ms when the lock was acquired.
    pub acquired_at_ms: i64,
    /// Unix-epoch ms of the last mutation under this lock. Bumped by every
    /// `try_acquire_write` / `record_activity`. If `now - last_activity_at_ms
    /// &gt; TTL_MS`, the next acquire reclaims the lock (covers a crashed
    /// holder without leaving the project stranded forever).
    pub last_activity_at_ms: i64,
}

impl EditorSession {
    /// Inactivity window after which the lock is reclaimable; a long `recast project patch` keeps the stamp fresh via `record_activity`.
    /// The TTL is the safety net for a crashed CLI or GUI that never released.
    pub const TTL_MS: i64 = 60_000;
}
