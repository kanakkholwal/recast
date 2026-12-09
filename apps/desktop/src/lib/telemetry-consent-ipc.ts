import { invoke } from "@tauri-apps/api/core";

/** Persist the user's telemetry consent. `installId` seeds a fresh anonymous id when product analytics is first enabled. */
export function setTelemetryConsent(
	product: boolean,
	errors: boolean,
	installId?: string,
): Promise<void> {
	return invoke<void>("set_telemetry_consent", { product, errors, installId });
}
