/**
 * Zero-dependency ISO/IEC 18004 QR Code encoder (Byte mode, ECC Level M, Versions 1–14).
 *
 * Produces clean SVG strings/paths for Catbird invite links (~110–160 ASCII chars)
 * without external dependencies or network requests (100% CSP-compliant).
 */

// Total codewords, ECC codewords per block, and block counts for ECC Level M (Versions 1..14)
// Source: ISO/IEC 18004 Table 9
interface QrVersionSpec {
	version: number;
	totalCodewords: number;
	eccPerBlock: number;
	group1Blocks: number;
	group1Data: number;
	group2Blocks: number;
	group2Data: number;
	alignmentCenters: readonly number[];
}

const VERSION_SPECS: readonly QrVersionSpec[] = [
	{
		version: 1,
		totalCodewords: 26,
		eccPerBlock: 10,
		group1Blocks: 1,
		group1Data: 16,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: []
	},
	{
		version: 2,
		totalCodewords: 44,
		eccPerBlock: 16,
		group1Blocks: 1,
		group1Data: 28,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: [6, 18]
	},
	{
		version: 3,
		totalCodewords: 70,
		eccPerBlock: 26,
		group1Blocks: 1,
		group1Data: 44,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: [6, 22]
	},
	{
		version: 4,
		totalCodewords: 100,
		eccPerBlock: 18,
		group1Blocks: 2,
		group1Data: 32,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: [6, 26]
	},
	{
		version: 5,
		totalCodewords: 134,
		eccPerBlock: 24,
		group1Blocks: 2,
		group1Data: 43,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: [6, 30]
	},
	{
		version: 6,
		totalCodewords: 172,
		eccPerBlock: 16,
		group1Blocks: 4,
		group1Data: 27,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: [6, 34]
	},
	{
		version: 7,
		totalCodewords: 196,
		eccPerBlock: 18,
		group1Blocks: 4,
		group1Data: 31,
		group2Blocks: 0,
		group2Data: 0,
		alignmentCenters: [6, 22, 38]
	},
	{
		version: 8,
		totalCodewords: 242,
		eccPerBlock: 22,
		group1Blocks: 2,
		group1Data: 38,
		group2Blocks: 2,
		group2Data: 39,
		alignmentCenters: [6, 24, 42]
	},
	{
		version: 9,
		totalCodewords: 292,
		eccPerBlock: 22,
		group1Blocks: 3,
		group1Data: 36,
		group2Blocks: 2,
		group2Data: 37,
		alignmentCenters: [6, 26, 46]
	},
	{
		version: 10,
		totalCodewords: 346,
		eccPerBlock: 26,
		group1Blocks: 4,
		group1Data: 43,
		group2Blocks: 1,
		group2Data: 44,
		alignmentCenters: [6, 28, 50]
	},
	{
		version: 11,
		totalCodewords: 404,
		eccPerBlock: 30,
		group1Blocks: 1,
		group1Data: 50,
		group2Blocks: 4,
		group2Data: 51,
		alignmentCenters: [6, 30, 54]
	},
	{
		version: 12,
		totalCodewords: 466,
		eccPerBlock: 22,
		group1Blocks: 6,
		group1Data: 36,
		group2Blocks: 2,
		group2Data: 37,
		alignmentCenters: [6, 32, 58]
	},
	{
		version: 13,
		totalCodewords: 532,
		eccPerBlock: 22,
		group1Blocks: 8,
		group1Data: 37,
		group2Blocks: 1,
		group2Data: 38,
		alignmentCenters: [6, 34, 62]
	},
	{
		version: 14,
		totalCodewords: 581,
		eccPerBlock: 24,
		group1Blocks: 4,
		group1Data: 40,
		group2Blocks: 5,
		group2Data: 41,
		alignmentCenters: [6, 26, 46, 66]
	}
];

// GF(256) with primitive polynomial 0x11d
const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
{
	let x = 1;
	for (let i = 0; i < 255; i += 1) {
		GF_EXP[i] = x;
		GF_LOG[x] = i;
		x <<= 1;
		if (x & 0x100) x ^= 0x11d;
	}
	for (let i = 255; i < 512; i += 1) {
		GF_EXP[i] = GF_EXP[i - 255];
	}
}

function gfMul(a: number, b: number): number {
	if (a === 0 || b === 0) return 0;
	return GF_EXP[GF_LOG[a] + GF_LOG[b]];
}

function rsGeneratorPoly(degree: number): Uint8Array {
	let poly = new Uint8Array([1]);
	for (let i = 0; i < degree; i += 1) {
		const next = new Uint8Array(poly.length + 1);
		const factor = GF_EXP[i];
		for (let j = 0; j < poly.length; j += 1) {
			next[j] ^= poly[j];
			next[j + 1] ^= gfMul(poly[j], factor);
		}
		poly = next;
	}
	return poly;
}

function rsComputeEcc(data: Uint8Array, eccLen: number): Uint8Array {
	const gen = rsGeneratorPoly(eccLen);
	const rem = new Uint8Array(eccLen);
	for (let i = 0; i < data.length; i += 1) {
		const factor = data[i] ^ rem[0];
		rem.copyWithin(0, 1);
		rem[eccLen - 1] = 0;
		for (let j = 0; j < eccLen; j += 1) {
			rem[j] ^= gfMul(gen[j + 1], factor);
		}
	}
	return rem;
}

function selectVersion(byteLen: number): QrVersionSpec {
	for (const spec of VERSION_SPECS) {
		const totalData = spec.group1Blocks * spec.group1Data + spec.group2Blocks * spec.group2Data;
		const charCountBits = spec.version <= 9 ? 8 : 16;
		const maxBytes = Math.floor((totalData * 8 - 4 - charCountBits) / 8);
		if (byteLen <= maxBytes) return spec;
	}
	throw new Error('QR payload exceeds supported Version 14 Level M capacity.');
}

function encodeDataCodewords(bytes: Uint8Array, spec: QrVersionSpec): Uint8Array {
	const totalData = spec.group1Blocks * spec.group1Data + spec.group2Blocks * spec.group2Data;
	const bits: number[] = [];
	const pushBits = (val: number, len: number) => {
		for (let i = len - 1; i >= 0; i -= 1) {
			bits.push((val >>> i) & 1);
		}
	};

	// Byte mode indicator (0100)
	pushBits(0b0100, 4);
	// Character count indicator
	pushBits(bytes.length, spec.version <= 9 ? 8 : 16);
	for (let i = 0; i < bytes.length; i += 1) {
		pushBits(bytes[i], 8);
	}
	// Terminator (up to 4 zero bits)
	const maxBits = totalData * 8;
	const termLen = Math.min(4, maxBits - bits.length);
	pushBits(0, termLen);
	// Pad to byte boundary
	while (bits.length % 8 !== 0) bits.push(0);

	const out = new Uint8Array(totalData);
	let byteIdx = 0;
	for (let i = 0; i < bits.length; i += 8) {
		let v = 0;
		for (let b = 0; b < 8; b += 1) v = (v << 1) | bits[i + b];
		out[byteIdx++] = v;
	}
	const padBytes = [0xec, 0x11];
	let padIdx = 0;
	while (byteIdx < totalData) {
		out[byteIdx++] = padBytes[padIdx % 2];
		padIdx += 1;
	}
	return out;
}

function interleaveCodewords(data: Uint8Array, spec: QrVersionSpec): Uint8Array {
	const blocks: Uint8Array[] = [];
	const eccs: Uint8Array[] = [];
	let offset = 0;
	for (let i = 0; i < spec.group1Blocks; i += 1) {
		const blk = data.subarray(offset, offset + spec.group1Data);
		offset += spec.group1Data;
		blocks.push(blk);
		eccs.push(rsComputeEcc(blk, spec.eccPerBlock));
	}
	for (let i = 0; i < spec.group2Blocks; i += 1) {
		const blk = data.subarray(offset, offset + spec.group2Data);
		offset += spec.group2Data;
		blocks.push(blk);
		eccs.push(rsComputeEcc(blk, spec.eccPerBlock));
	}

	const result = new Uint8Array(spec.totalCodewords);
	let pos = 0;
	const maxDataLen = Math.max(spec.group1Data, spec.group2Data);
	for (let i = 0; i < maxDataLen; i += 1) {
		for (const blk of blocks) {
			if (i < blk.length) result[pos++] = blk[i];
		}
	}
	for (let i = 0; i < spec.eccPerBlock; i += 1) {
		for (const ecc of eccs) {
			result[pos++] = ecc[i];
		}
	}
	return result;
}

function computeFormatBits(mask: number): number {
	// ECC Level M = 00
	const data = (0b00 << 3) | mask;
	let rem = data << 10;
	const poly = 0x537;
	for (let i = 14; i >= 10; i -= 1) {
		if ((rem >>> i) & 1) {
			rem ^= poly << (i - 10);
		}
	}
	return ((data << 10) | rem) ^ 0x5412;
}

function computeVersionBits(version: number): number {
	let rem = version << 12;
	const poly = 0x1f25;
	for (let i = 17; i >= 12; i -= 1) {
		if ((rem >>> i) & 1) {
			rem ^= poly << (i - 12);
		}
	}
	return (version << 12) | rem;
}

function maskCondition(mask: number, row: number, col: number): boolean {
	switch (mask) {
		case 0:
			return (row + col) % 2 === 0;
		case 1:
			return row % 2 === 0;
		case 2:
			return col % 3 === 0;
		case 3:
			return (row + col) % 3 === 0;
		case 4:
			return (Math.floor(row / 2) + Math.floor(col / 3)) % 2 === 0;
		case 5:
			return ((row * col) % 2) + ((row * col) % 3) === 0;
		case 6:
			return (((row * col) % 2) + ((row * col) % 3)) % 2 === 0;
		default:
			return (((row + col) % 2) + ((row * col) % 3)) % 2 === 0;
	}
}

export interface QrMatrix {
	version: number;
	size: number;
	modules: boolean[][];
}

function scorePenalty(modules: boolean[][], size: number): number {
	let penalty = 0;
	// Rule 1: runs of 5+ same-colored modules in rows/cols
	for (let r = 0; r < size; r += 1) {
		let run = 1;
		for (let c = 1; c < size; c += 1) {
			if (modules[r][c] === modules[r][c - 1]) {
				run += 1;
				if (run === 5) penalty += 3;
				else if (run > 5) penalty += 1;
			} else {
				run = 1;
			}
		}
	}
	for (let c = 0; c < size; c += 1) {
		let run = 1;
		for (let r = 1; r < size; r += 1) {
			if (modules[r][c] === modules[r - 1][c]) {
				run += 1;
				if (run === 5) penalty += 3;
				else if (run > 5) penalty += 1;
			} else {
				run = 1;
			}
		}
	}
	// Rule 2: 2x2 blocks
	for (let r = 0; r < size - 1; r += 1) {
		for (let c = 0; c < size - 1; c += 1) {
			const v = modules[r][c];
			if (modules[r][c + 1] === v && modules[r + 1][c] === v && modules[r + 1][c + 1] === v) {
				penalty += 3;
			}
		}
	}
	// Rule 4: dark/light balance
	let dark = 0;
	for (let r = 0; r < size; r += 1) {
		for (let c = 0; c < size; c += 1) {
			if (modules[r][c]) dark += 1;
		}
	}
	const ratio = Math.abs(Math.trunc((dark * 100) / (size * size)) - 50);
	penalty += Math.floor(ratio / 5) * 10;
	return penalty;
}

export function generateQrMatrix(text: string): QrMatrix {
	const bytes = new TextEncoder().encode(text);
	const spec = selectVersion(bytes.length);
	const data = encodeDataCodewords(bytes, spec);
	const codewords = interleaveCodewords(data, spec);
	const size = spec.version * 4 + 17;

	const isFunction: boolean[][] = Array.from({ length: size }, () => Array(size).fill(false));
	const base: boolean[][] = Array.from({ length: size }, () => Array(size).fill(false));

	const setFunc = (r: number, c: number, dark: boolean) => {
		if (r < 0 || r >= size || c < 0 || c >= size) return;
		base[r][c] = dark;
		isFunction[r][c] = true;
	};

	const drawFinder = (top: number, left: number) => {
		for (let dr = -1; dr <= 7; dr += 1) {
			for (let dc = -1; dc <= 7; dc += 1) {
				const r = top + dr;
				const c = left + dc;
				if (r < 0 || r >= size || c < 0 || c >= size) continue;
				const inOuter = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6;
				const border = dr === 0 || dr === 6 || dc === 0 || dc === 6;
				const core = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4;
				setFunc(r, c, inOuter && (border || core));
			}
		}
	};

	drawFinder(0, 0);
	drawFinder(0, size - 7);
	drawFinder(size - 7, 0);

	// Timing patterns
	for (let i = 8; i < size - 8; i += 1) {
		setFunc(6, i, i % 2 === 0);
		setFunc(i, 6, i % 2 === 0);
	}

	// Alignment patterns
	const centers = spec.alignmentCenters;
	for (let i = 0; i < centers.length; i += 1) {
		for (let j = 0; j < centers.length; j += 1) {
			const cr = centers[i];
			const cc = centers[j];
			if (
				(i === 0 && j === 0) ||
				(i === 0 && j === centers.length - 1) ||
				(i === centers.length - 1 && j === 0)
			) {
				continue;
			}
			for (let dr = -2; dr <= 2; dr += 1) {
				for (let dc = -2; dc <= 2; dc += 1) {
					const dist = Math.max(Math.abs(dr), Math.abs(dc));
					setFunc(cr + dr, cc + dc, dist !== 1);
				}
			}
		}
	}

	// Reserve format areas + dark module
	for (let i = 0; i <= 8; i += 1) {
		if (i !== 6) {
			setFunc(8, i, false);
			setFunc(i, 8, false);
		}
	}
	for (let i = 0; i < 8; i += 1) {
		setFunc(8, size - 1 - i, false);
		setFunc(size - 1 - i, 8, false);
	}
	setFunc(size - 8, 8, true);

	// Version info for v >= 7
	if (spec.version >= 7) {
		const vBits = computeVersionBits(spec.version);
		for (let i = 0; i < 18; i += 1) {
			const dark = ((vBits >>> i) & 1) === 1;
			const a = Math.floor(i / 3);
			const b = size - 11 + (i % 3);
			setFunc(a, b, dark);
			setFunc(b, a, dark);
		}
	}

	// Place data bits in zig-zag columns
	let bitIdx = 0;
	const totalBits = codewords.length * 8;
	for (let right = size - 1; right >= 1; right -= 2) {
		if (right === 6) right = 5;
		const upward = ((right + 1) & 2) === 0;
		for (let vert = 0; vert < size; vert += 1) {
			const r = upward ? size - 1 - vert : vert;
			for (let j = 0; j < 2; j += 1) {
				const c = right - j;
				if (isFunction[r][c]) continue;
				let dark = false;
				if (bitIdx < totalBits) {
					dark = ((codewords[bitIdx >>> 3] >>> (7 - (bitIdx & 7))) & 1) === 1;
					bitIdx += 1;
				}
				base[r][c] = dark;
			}
		}
	}

	// Choose best mask 0..7
	let bestMask = 0;
	let bestPenalty = Number.POSITIVE_INFINITY;
	let bestModules = base;

	for (let mask = 0; mask < 8; mask += 1) {
		const candidate = base.map((row, r) =>
			row.map((val, c) => (isFunction[r][c] ? val : maskCondition(mask, r, c) ? !val : val))
		);
		const fmt = computeFormatBits(mask);
		const fmtBit = (idx: number) => ((fmt >>> idx) & 1) === 1;
		// Place format bits per ISO/IEC 18004 Fig. 25 (MSB bit 14 -> LSB bit 0)
		for (let i = 0; i <= 5; i += 1) candidate[8][i] = fmtBit(14 - i);
		candidate[8][7] = fmtBit(8);
		candidate[8][8] = fmtBit(7);
		candidate[7][8] = fmtBit(6);
		for (let r = 0; r <= 5; r += 1) candidate[r][8] = fmtBit(r);

		// Bottom-left vertical strip (7 bits: 14..8) + fixed dark module + top-right strip (8 bits: 7..0)
		for (let i = 0; i < 7; i += 1) candidate[size - 1 - i][8] = fmtBit(14 - i);
		candidate[size - 8][8] = true;
		for (let i = 0; i < 8; i += 1) candidate[8][size - 8 + i] = fmtBit(7 - i);

		const penalty = scorePenalty(candidate, size);
		if (penalty < bestPenalty) {
			bestPenalty = penalty;
			bestMask = mask;
			bestModules = candidate;
		}
	}
	void bestMask;

	return {
		version: spec.version,
		size,
		modules: bestModules
	};
}

export function qrMatrixToSvgPath(
	matrix: QrMatrix,
	quietZone = 4
): {
	viewBoxSize: number;
	pathData: string;
} {
	const viewBoxSize = matrix.size + quietZone * 2;
	const parts: string[] = [];
	for (let r = 0; r < matrix.size; r += 1) {
		const row = matrix.modules[r];
		for (let c = 0; c < matrix.size; c += 1) {
			if (row[c]) {
				parts.push(`M${c + quietZone} ${r + quietZone}h1v1h-1z`);
			}
		}
	}
	return {
		viewBoxSize,
		pathData: parts.join('')
	};
}

export function buildQrSvgDocument(text: string, quietZone = 4): string {
	const matrix = generateQrMatrix(text);
	const { viewBoxSize, pathData } = qrMatrixToSvgPath(matrix, quietZone);
	return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${viewBoxSize} ${viewBoxSize}" shape-rendering="crispEdges"><rect width="${viewBoxSize}" height="${viewBoxSize}" fill="#ffffff"/><path d="${pathData}" fill="#111114"/></svg>`;
}
