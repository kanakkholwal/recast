/** The clip's fps, or 60 when the metadata has none. */
export function effectiveFps(metadataFps: number | undefined): number {
	const f = metadataFps ?? 0;
	return f > 0 ? f : 60;
}
