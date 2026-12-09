/** Modular index wrapping for keyboard list navigation (arrow up/down cycling). */

/** Wrap `i` into `[0, len)`, handling negatives. Returns 0 for an empty list. */
export function wrapIndex(i: number, len: number): number {
	if (len <= 0) return 0;
	return ((i % len) + len) % len;
}
