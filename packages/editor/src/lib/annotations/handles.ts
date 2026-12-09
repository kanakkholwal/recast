/** 8 selection handles for a box. */
export function handlePositions(
	x: number,
	y: number,
	w: number,
	h: number,
): Record<"nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w", { x: number; y: number }> {
	return {
		nw: { x, y },
		n: { x: x + w / 2, y },
		ne: { x: x + w, y },
		e: { x: x + w, y: y + h / 2 },
		se: { x: x + w, y: y + h },
		s: { x: x + w / 2, y: y + h },
		sw: { x, y: y + h },
		w: { x, y: y + h / 2 },
	};
}
