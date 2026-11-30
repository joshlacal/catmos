/**
 * Fast structured-clone normalizer and hex encoder for WASM boundary values.
 * Replaces `JSON.parse(JSON.stringify(v, replacer))` (`plain()`) to avoid double
 * JSON serialize/parse passes on every message and conversation batch.
 */

const HEX_TABLE: string[] = Array.from({ length: 256 }, (_, i) =>
	i.toString(16).padStart(2, '0')
);

export function bytesToHex(bytes: number[] | Uint8Array | undefined | null): string {
	if (!bytes || bytes.length === 0) return '';
	let out = '';
	for (let i = 0; i < bytes.length; i += 1) {
		out += HEX_TABLE[bytes[i] & 0xff];
	}
	return out;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function normalizeWasmValue<T = any>(value: T): T {
	if (value === null || value === undefined) return value;
	const kind = typeof value;
	if (kind === 'string' || kind === 'number' || kind === 'boolean') return value;
	if (kind === 'bigint') return Number(value) as unknown as T;
	if (value instanceof Uint8Array) {
		const copy = new Array<number>(value.length);
		for (let i = 0; i < value.length; i += 1) copy[i] = value[i];
		return copy as unknown as T;
	}
	if (Array.isArray(value)) {
		const out = new Array(value.length);
		for (let i = 0; i < value.length; i += 1) {
			out[i] = normalizeWasmValue(value[i]);
		}
		return out as unknown as T;
	}
	if (value instanceof Map) {
		const obj: Record<string, unknown> = {};
		for (const [k, v] of value.entries()) {
			obj[String(k)] = normalizeWasmValue(v);
		}
		return obj as unknown as T;
	}
	if (kind === 'object') {
		const src = value as Record<string, unknown>;
		const out: Record<string, unknown> = {};
		const keys = Object.keys(src);
		for (let i = 0; i < keys.length; i += 1) {
			const k = keys[i];
			const normalized = normalizeWasmValue(src[k]);
			if (normalized !== undefined) {
				out[k] = normalized;
			}
		}
		return out as unknown as T;
	}
	return value;
}
