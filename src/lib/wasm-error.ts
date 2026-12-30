/**
 * Shared structured error contract between the Dedicated Worker (`catbird-mls-web` WASM)
 * and the main thread (`catmos`).
 *
 * `catbird-mls-web` serializes errors across the WASM boundary as `WasmErrorPayload` objects.
 * Comlink's default `'throw'` transfer handler strips custom fields from `Error` instances, so
 * both the worker (`mls-worker.ts`) and the main thread (`wasm.ts`) register our Comlink
 * transfer handler via `registerWasmErrorTransferHandler()` to preserve every structured field
 * while leaving `WebAssembly.RuntimeError` traps untouched for `wasm-recovery.ts`.
 */

import * as comlink from 'comlink';
import type { TransferHandler } from 'comlink';

export type WasmErrorCategory =
	'storage' | 'auth' | 'protocol' | 'network' | 'backup' | 'validation' | 'internal';

export type WasmRecoveryAction =
	| 'retry'
	| 'reauthenticate'
	| 'rebind'
	| 'rejoin'
	| 'access-ended'
	| 'close-duplicate-tabs'
	| 'check-storage'
	| 'none';

export interface WasmErrorPayload {
	code: string;
	category: WasmErrorCategory;
	recoveryAction: WasmRecoveryAction;
	retryable: boolean;
	httpStatus: number | null;
	diagnostic: string;
}

const VALID_CATEGORIES = new Set<WasmErrorCategory>([
	'storage',
	'auth',
	'protocol',
	'network',
	'backup',
	'validation',
	'internal'
]);

const VALID_RECOVERY_ACTIONS = new Set<WasmRecoveryAction>([
	'retry',
	'reauthenticate',
	'rebind',
	'rejoin',
	'access-ended',
	'close-duplicate-tabs',
	'check-storage',
	'none'
]);

/** Runtime type guard for a serialized `WasmErrorPayload` object. */
export function isWasmErrorPayload(value: unknown): value is WasmErrorPayload {
	if (!value || typeof value !== 'object') return false;
	const rec = value as Record<string, unknown>;
	return (
		typeof rec.code === 'string' &&
		rec.code.length > 0 &&
		typeof rec.category === 'string' &&
		VALID_CATEGORIES.has(rec.category as WasmErrorCategory) &&
		typeof rec.recoveryAction === 'string' &&
		VALID_RECOVERY_ACTIONS.has(rec.recoveryAction as WasmRecoveryAction) &&
		typeof rec.retryable === 'boolean' &&
		(rec.httpStatus === null ||
			rec.httpStatus === undefined ||
			typeof rec.httpStatus === 'number') &&
		typeof rec.diagnostic === 'string'
	);
}

function normalizePayload(raw: WasmErrorPayload): WasmErrorPayload {
	return {
		code: raw.code,
		category: raw.category,
		recoveryAction: raw.recoveryAction,
		retryable: raw.retryable,
		httpStatus: typeof raw.httpStatus === 'number' ? raw.httpStatus : null,
		diagnostic: raw.diagnostic
	};
}

/**
 * Error subclass carrying a typed `WasmErrorPayload` across the Comlink worker boundary.
 *
 * `message` intentionally holds `payload.code` rather than `payload.diagnostic` so accidental
 * `err.message` reads can never leak raw SQLite, OPFS, OAuth scope, or HTTP body text.
 */
export class WasmStructuredError extends Error {
	readonly wasmError: WasmErrorPayload;
	readonly code: string;
	readonly category: WasmErrorCategory;
	readonly recoveryAction: WasmRecoveryAction;
	readonly retryable: boolean;
	readonly httpStatus: number | null;
	readonly diagnostic: string;

	constructor(payload: WasmErrorPayload, stack?: string) {
		const normalized = normalizePayload(payload);
		super(normalized.code);
		this.name = 'WasmStructuredError';
		this.wasmError = normalized;
		this.code = normalized.code;
		this.category = normalized.category;
		this.recoveryAction = normalized.recoveryAction;
		this.retryable = normalized.retryable;
		this.httpStatus = normalized.httpStatus;
		this.diagnostic = normalized.diagnostic;
		if (stack) {
			this.stack = stack;
		}
	}
}

export function isWasmStructuredError(value: unknown): value is WasmStructuredError {
	return (
		value instanceof WasmStructuredError ||
		(Boolean(value) &&
			typeof value === 'object' &&
			'wasmError' in (value as Record<string, unknown>) &&
			isWasmErrorPayload((value as { wasmError?: unknown }).wasmError))
	);
}

const MAX_CAUSE_DEPTH = 32;

/** Extract a typed `WasmErrorPayload` from a `WasmStructuredError`, plain payload, or nested `cause`. */
export function extractWasmErrorPayload(err: unknown): WasmErrorPayload | null {
	const visited = new Set<object>();
	let current: unknown = err;

	for (let depth = 0; depth < MAX_CAUSE_DEPTH; depth++) {
		if (!current || typeof current !== 'object') return null;
		if (visited.has(current)) return null;
		visited.add(current);

		if (isWasmStructuredError(current)) {
			return normalizePayload(current.wasmError);
		}
		if (isWasmErrorPayload(current)) {
			return normalizePayload(current);
		}
		if (!('cause' in current)) {
			return null;
		}
		current = (current as { cause?: unknown }).cause;
	}

	return null;
}

interface SerializedThrow {
	isError: boolean;
	isWasmError?: boolean;
	wasmError?: WasmErrorPayload;
	value: unknown;
}

let handlerRegistered = false;

/**
 * Registers a Comlink `'throw'` transfer handler that preserves `WasmErrorPayload` fields
 * across Dedicated Worker / MessagePort boundaries while keeping `WebAssembly.RuntimeError`
 * and standard `Error` propagation intact.
 *
 * Must be called on both sides of the Comlink channel (`mls-worker.ts` and `wasm.ts`).
 */
export function registerWasmErrorTransferHandler(): void {
	if (handlerRegistered) return;
	const handlers = (
		comlink as unknown as {
			transferHandlers?: Map<string, TransferHandler<unknown, unknown>>;
		}
	).transferHandlers;
	if (!handlers) return;
	const baseThrowHandler = handlers.get('throw') as
		TransferHandler<{ value: unknown }, SerializedThrow> | undefined;
	if (!baseThrowHandler) return;

	const wasmThrowHandler: TransferHandler<{ value: unknown }, SerializedThrow> = {
		canHandle(obj: unknown): obj is { value: unknown } {
			return baseThrowHandler.canHandle(obj);
		},
		serialize(thrown: { value: unknown }): [SerializedThrow, Transferable[]] {
			const payload = extractWasmErrorPayload(thrown.value);
			if (payload) {
				const stack = thrown.value instanceof Error ? thrown.value.stack : undefined;
				return [
					{
						isError: true,
						isWasmError: true,
						wasmError: payload,
						value: {
							name: 'WasmStructuredError',
							message: payload.code,
							stack
						}
					},
					[]
				];
			}
			return baseThrowHandler.serialize(thrown);
		},
		deserialize(serialized: SerializedThrow): never {
			if (serialized?.isWasmError && isWasmErrorPayload(serialized.wasmError)) {
				const stack =
					serialized.value &&
					typeof serialized.value === 'object' &&
					typeof (serialized.value as { stack?: unknown }).stack === 'string'
						? (serialized.value as { stack: string }).stack
						: undefined;
				throw new WasmStructuredError(serialized.wasmError, stack);
			}
			return baseThrowHandler.deserialize(serialized) as never;
		}
	};

	handlers.set('throw', wasmThrowHandler as unknown as TransferHandler<unknown, unknown>);
	handlerRegistered = true;
}
