/**
 * Opening a recording/export in the editor (current window or a dedicated
 * webview). Shared by the home and recasts pages so the window label/sizing
 * and path encoding stay in one place.
 */

import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { goto } from "$app/navigation";
import type { RecordingEntry } from "$lib/recorder-types";

/** Encode a filesystem path for use as an `/editor/[file]` route segment. */
export function encodeEditorPath(path: string): string {
	return encodeURIComponent(btoa(encodeURIComponent(path)));
}

/**
 * Open `path` in its own editor webview, or focus the one already showing it (the label derives from the path).
 * Resolves `true` when a new window was created.
 */
export async function openPathInNewWindow(
	path: string,
	fileName: string,
	{ transparent = false } = {},
): Promise<boolean> {
	const encoded = encodeEditorPath(path);
	const label = `editor-${encoded.replace(/[^a-zA-Z0-9]/g, "").slice(0, 48)}`;
	const existing = await WebviewWindow.getByLabel(label);
	if (existing) {
		await existing.setFocus();
		return false;
	}
	new WebviewWindow(label, {
		url: `/editor/${encoded}`,
		title: `Editor - ${fileName}`,
		width: 1440,
		height: 960,
		center: true,
		decorations: false,
		transparent,
	});
	return true;
}

export async function openInNewWindow(entry: RecordingEntry): Promise<void> {
	await openPathInNewWindow(entry.path, entry.filename);
}

/**
 * Open the editor for `entry`, honouring the user's window preference: navigate
 * the current window, or spawn/focus a dedicated editor window.
 */
export async function openInEditor(
	entry: RecordingEntry,
	mode: "navigate" | "new-window",
): Promise<void> {
	if (mode === "new-window") {
		await openInNewWindow(entry);
	} else {
		goto(`/editor/${encodeEditorPath(entry.path)}`);
	}
}
