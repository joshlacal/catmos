/**
 * Zero-dependency windowing helpers for variable-height message threads
 * and fixed-height conversation lists in Svelte 5.
 */

export interface WindowRange {
	startIndex: number;
	endIndex: number;
	topSpacerPx: number;
	bottomSpacerPx: number;
	totalHeight: number;
}

/**
 * Resolve the message list cluster gap (in px) matching `--density-cluster-gap` in `src/app.css`.
 */
export function getDensityClusterGapPx(density: 'comfortable' | 'compact'): number {
	return density === 'compact' ? 2 : 3;
}

/**
 * O(1) fixed-height window calculation for uniform lists (e.g. Sidebar conversations).
 */
export function computeFixedWindow(
	itemCount: number,
	itemHeight: number,
	scrollTop: number,
	viewportHeight: number,
	overscanCount = 6
): WindowRange {
	if (itemCount <= 0 || itemHeight <= 0) {
		return {
			startIndex: 0,
			endIndex: 0,
			topSpacerPx: 0,
			bottomSpacerPx: 0,
			totalHeight: 0
		};
	}

	const totalHeight = itemCount * itemHeight;
	const safeViewport = viewportHeight > 0 ? viewportHeight : 600;
	const safeScrollTop = Math.max(0, Math.min(scrollTop, Math.max(0, totalHeight - safeViewport)));

	const rawStart = Math.floor(safeScrollTop / itemHeight);
	const rawEnd = Math.ceil((safeScrollTop + safeViewport) / itemHeight);

	const startIndex = Math.max(0, rawStart - overscanCount);
	const endIndex = Math.min(itemCount, rawEnd + overscanCount);

	return {
		startIndex,
		endIndex,
		topSpacerPx: startIndex * itemHeight,
		bottomSpacerPx: Math.max(0, (itemCount - endIndex) * itemHeight),
		totalHeight
	};
}

export interface VariableLayout {
	/** Starting Y offset of each item `i` (length = itemCount). */
	offsets: Float64Array;
	/** Height of each item `i` (length = itemCount). */
	sizes: Float64Array;
	/** Total height of all items including inter-item gaps. */
	totalHeight: number;
	/** Gap between adjacent items. */
	gap: number;
}

/**
 * Tracks measured row heights keyed by stable item ID and builds prefix offsets
 * for variable-height windowed lists (e.g. MessageList).
 */
export class VariableHeightTracker {
	private readonly measured = new Map<string, number>();
	private readonly defaultEstimate: number;

	constructor(defaultEstimate = 72) {
		this.defaultEstimate = defaultEstimate;
	}

	/**
	 * Record a measured height for an item ID. Returns the height delta if it changed
	 * meaningfully (>= 0.5px), or 0 if unchanged.
	 */
	setSize(id: string, height: number, fallbackEstimate = this.defaultEstimate): number {
		if (!Number.isFinite(height) || height <= 0) return 0;
		const rounded = Math.round(height * 2) / 2;
		const prev = this.measured.get(id);
		if (prev !== undefined && Math.abs(prev - rounded) < 0.5) {
			return 0;
		}
		this.measured.set(id, rounded);
		return prev === undefined ? rounded - fallbackEstimate : rounded - prev;
	}

	getMeasuredSize(id: string): number | undefined {
		return this.measured.get(id);
	}

	hasMeasuredSize(id: string): boolean {
		return this.measured.has(id);
	}

	clear(): void {
		this.measured.clear();
	}

	/**
	 * Remove cached measurements for IDs no longer in the active set to keep memory bounded.
	 */
	prune(activeIds: Set<string>): void {
		for (const id of this.measured.keys()) {
			if (!activeIds.has(id)) {
				this.measured.delete(id);
			}
		}
	}

	/**
	 * Build prefix-sum offsets for the current ordered item list.
	 */
	buildLayout<T>(
		items: readonly T[],
		getId: (item: T) => string,
		estimateSize: (item: T, index: number) => number = () => this.defaultEstimate,
		gap = 0
	): VariableLayout {
		const count = items.length;
		const offsets = new Float64Array(count);
		const sizes = new Float64Array(count);
		let y = 0;

		for (let i = 0; i < count; i += 1) {
			offsets[i] = y;
			const id = getId(items[i]);
			const measured = this.measured.get(id);
			const h = measured !== undefined ? measured : Math.max(1, estimateSize(items[i], i));
			sizes[i] = h;
			y += h + (i + 1 < count ? gap : 0);
		}

		return { offsets, sizes, totalHeight: y, gap };
	}
}

/**
 * Binary-search the visible item slice `[startIndex, endIndex)` for a variable-height layout.
 */
export function computeVariableWindow(
	layout: VariableLayout,
	scrollTop: number,
	viewportHeight: number,
	overscanPx = 400
): WindowRange {
	const count = layout.offsets.length;
	if (count === 0) {
		return {
			startIndex: 0,
			endIndex: 0,
			topSpacerPx: 0,
			bottomSpacerPx: 0,
			totalHeight: 0
		};
	}

	const { offsets, sizes, totalHeight } = layout;
	const safeViewport = viewportHeight > 0 ? viewportHeight : 600;
	const minTop = Math.max(0, scrollTop - overscanPx);
	const maxBottom = scrollTop + safeViewport + overscanPx;

	// Binary search first index whose bottom (offset + size) >= minTop
	let lo = 0;
	let hi = count - 1;
	while (lo < hi) {
		const mid = (lo + hi) >>> 1;
		if (offsets[mid] + sizes[mid] < minTop) {
			lo = mid + 1;
		} else {
			hi = mid;
		}
	}
	const startIndex = lo;

	// Binary search first index whose top (offset) > maxBottom
	lo = startIndex;
	hi = count;
	while (lo < hi) {
		const mid = (lo + hi) >>> 1;
		if (offsets[mid] <= maxBottom) {
			lo = mid + 1;
		} else {
			hi = mid;
		}
	}
	const endIndex = Math.max(startIndex + 1, lo);

	const topSpacerPx = startIndex > 0 ? offsets[startIndex] : 0;
	const lastVisibleBottom = offsets[endIndex - 1] + sizes[endIndex - 1];
	const bottomSpacerPx = endIndex < count ? Math.max(0, totalHeight - lastVisibleBottom) : 0;

	return {
		startIndex,
		endIndex,
		topSpacerPx,
		bottomSpacerPx,
		totalHeight
	};
}
