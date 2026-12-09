// Pure UV and canvas geometry shared by the 2D overlay and the HTML text layer, or they drift as zoom and padding change.

import { canvasToUV, normaliseBox, type Rect, uvToCanvas } from "@recast/render";
import {
	framePaddingPixels,
	type OutputAspect,
	type VideoMetadata,
} from "../../stores/editor-store.svelte";
import { computeCanvasGeometry } from "../canvas-geometry";
import { evalZoom, type ZoomRegionLike } from "./eval";

// The pure projection lives in @recast/render; re-exported so existing importers of `./uv` keep one site.
export { canvasToUV, normaliseBox, type Rect, uvToCanvas };

/** Composition (frame + padding) width in source pixels. */
export function compositionWidth(
	metadata: Pick<VideoMetadata, "width" | "height"> | null | undefined,
	paddingPercent: number,
): number {
	if (!metadata) return 0;
	const padPx = framePaddingPixels(paddingPercent, metadata);
	return metadata.width + padPx * 2;
}

type Geometry = ReturnType<typeof computeCanvasGeometry>;
type MetadataSize = Pick<VideoMetadata, "width" | "height"> | null | undefined;

// Scales a canvas-space rect picked from the geometry into the container; the whole container when there is no geometry yet.
function containerRect(
	[containerW, containerH]: [number, number],
	metadata: MetadataSize,
	paddingPercent: number,
	outputAspect: OutputAspect,
	pick: (geom: Geometry) => Rect,
): Rect {
	const whole = { x: 0, y: 0, w: containerW, h: containerH };
	if (!metadata || containerW <= 0 || containerH <= 0) return whole;
	const geom = computeCanvasGeometry(metadata.width, metadata.height, paddingPercent, outputAspect);
	if (geom.canvasW <= 0 || geom.canvasH <= 0) return whole;
	const sx = containerW / geom.canvasW;
	const sy = containerH / geom.canvasH;
	const r = pick(geom);
	return { x: r.x * sx, y: r.y * sy, w: r.w * sx, h: r.h * sy };
}

/**
 * Device-pixel rect of the video region inside a `containerW × containerH` element.
 * `outputAspect` defaults to the v1 "source matches input" model.
 */
export function videoRectPx(
	containerW: number,
	containerH: number,
	metadata: MetadataSize,
	paddingPercent: number,
	outputAspect: OutputAspect = "source",
): Rect {
	return containerRect([containerW, containerH], metadata, paddingPercent, outputAspect, (g) => ({
		x: g.videoX,
		y: g.videoY,
		w: g.videoW,
		h: g.videoH,
	}));
}

/**
 * Device-pixel rect of the full composition FRAME (source + padding) inside the
 * container: what frame-anchored annotations and captions map 0..1 onto.
 */
export function compositionRectPx(
	containerW: number,
	containerH: number,
	metadata: MetadataSize,
	paddingPercent: number,
	outputAspect: OutputAspect = "source",
): Rect {
	return containerRect([containerW, containerH], metadata, paddingPercent, outputAspect, (g) => ({
		x: g.compX,
		y: g.compY,
		w: g.compW,
		h: g.compH,
	}));
}

/** Convenience: evaluate zoom and project a UV point in one call. */
export function projectUv(
	ux: number,
	uy: number,
	t: number,
	rect: Rect,
	zoomRegions: ZoomRegionLike[],
): { x: number; y: number } {
	return uvToCanvas(ux, uy, rect, evalZoom(zoomRegions, t));
}
