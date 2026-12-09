import { formatSize } from "@recast/editor/lib/format/files";
import { etaLabel } from "@recast/editor/lib/format/time";

export interface UploadBytes {
	bytesSent: number;
	totalBytes: number;
	bytesPerSec?: number;
}

/** Percent sent, or null while the total is unknown so the bar stays indeterminate. */
export function uploadPercent(upload: UploadBytes | undefined): number | null {
	if (!upload || upload.totalBytes <= 0) return null;
	return Math.min(100, Math.round((upload.bytesSent / upload.totalBytes) * 100));
}

/** "12 MB of 40 MB · 1 min left": a multi-minute upload should read as moving, not stalled. */
export function uploadTransferLabel(upload: UploadBytes | undefined): string | null {
	if (!upload || upload.totalBytes <= 0) return null;
	const size = `${formatSize(upload.bytesSent)} of ${formatSize(upload.totalBytes)}`;
	const rate = upload.bytesPerSec ?? 0;
	return rate > 0 ? `${size} · ${etaLabel((upload.totalBytes - upload.bytesSent) / rate)}` : size;
}
