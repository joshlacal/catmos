/**
 * Helpers for surviving a crashed (trapped) WebAssembly instance.
 *
 * A Rust panic inside catbird-mls-web aborts to a wasm `unreachable` trap. After that the
 * instance's memory and `RefCell` borrows are in an undefined state, so every later call on
 * the same instance can fail again. The only safe recovery is a fresh Worker + wasm instance.
 */

/** Plain-language status for users; never show raw wasm trap text such as `unreachable`. */
export const WASM_TRAP_MESSAGE =
	'Catbird Chat’s encryption engine stopped unexpectedly. Retry restarts it.';

const TRAP_PATTERN =
	/\bunreachable\b|already (?:mutably )?borrowed|BorrowMutError|BorrowError|panicked at|recursive use of an object detected/i;

/** True when `err` looks like a wasm trap / Rust panic rather than an ordinary failure. */
export function isWasmTrap(err: unknown): boolean {
	if (err === null || err === undefined) return false;
	if (typeof err === 'object') {
		if ((err as { name?: unknown }).name === 'RuntimeError') return true;
		const message = (err as { message?: unknown }).message;
		if (typeof message === 'string') return TRAP_PATTERN.test(message);
	}
	return TRAP_PATTERN.test(String(err));
}

/** Replace wasm trap text with {@link WASM_TRAP_MESSAGE}; pass other messages through. */
export function humanizeWasmError(err: unknown): string {
	if (isWasmTrap(err)) return WASM_TRAP_MESSAGE;
	return err instanceof Error && err.message ? err.message : String(err);
}

/**
 * Runs async tasks one at a time, in call order. Keeps client open / OAuth bind calls from
 * interleaving at `await` points when Comlink delivers them concurrently. A rejected task
 * does not block the tasks queued behind it.
 */
export function createSerialQueue(): <T>(task: () => Promise<T> | T) => Promise<T> {
	let tail: Promise<unknown> = Promise.resolve();
	return <T>(task: () => Promise<T> | T): Promise<T> => {
		const run = tail.then(() => task());
		tail = run.then(
			() => undefined,
			() => undefined
		);
		return run;
	};
}
