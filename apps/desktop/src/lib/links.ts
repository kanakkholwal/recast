import { toast } from "@recast/ui/sonner";

// `window.open` in WebView2 pops an in-app window instead of the browser; the dynamic import keeps this usable from the web build.
export async function openExternal(url: string): Promise<void> {
	try {
		const { openUrl } = await import("@tauri-apps/plugin-opener");
		await openUrl(url);
	} catch {
		window.open(url, "_blank", "noopener");
	}
}

/** Copies `url` and toasts `copiedMessage`, or the failure. */
export async function copyLink(url: string, copiedMessage: string): Promise<void> {
	try {
		await navigator.clipboard.writeText(url);
		toast.success(copiedMessage);
	} catch (e) {
		toast.error(`Could not copy link: ${e}`);
	}
}
