/**
 * External-open pipeline for `.recast` files (today: OS file association).
 *
 * External opens always land in a fresh editor window, never navigating the
 * main window, so the library view stays put and unsaved edits elsewhere aren't
 * disturbed. Same path opened twice → focus the existing window (label dedupe).
 */

import { toast } from "@recast/ui/sonner";
import { analytics } from "$lib/analytics/client";
import { isRecordingActive, peekRecastProject } from "$lib/ipc";
import { openPathInNewWindow } from "$lib/library/editor-window";

function basename(path: string): string {
	return path.split(/[\\/]/).pop() ?? path;
}

function describeError(e: unknown): string {
	if (e instanceof Error) return e.message;
	if (typeof e === "string") return e;
	return String(e);
}

/**
 * Validate, then open. Toasts and bails on failure modes the editor can't
 * recover from:
 *   - Active recording → editor thumbnail probes would compete with capture
 *     for CPU; refuse rather than degrade the recording.
 *   - File missing/unreadable → toast the OS error verbatim.
 *   - Not a valid project → "Not a valid Recast project".
 */
export async function openProjectFromExternalPath(path: string): Promise<void> {
	// Best-effort guard: a failed IPC reads as not-recording rather than blocking the open.
	let recording = false;
	try {
		recording = await isRecordingActive();
	} catch (e) {
		console.warn("[open-recast] is_recording_active probe failed", e);
	}
	if (recording) {
		toast.warning("Finish recording before opening another project");
		return;
	}

	try {
		await peekRecastProject(path);
	} catch (e) {
		toast.error(`Couldn't open "${basename(path)}": ${describeError(e)}`);
		return;
	}

	// No PII: the path never leaves.
	if (await openPathInNewWindow(path, basename(path), { transparent: true })) {
		analytics.capture("editor_opened");
	}
}
