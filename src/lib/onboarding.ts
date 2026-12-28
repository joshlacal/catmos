// Per-account "welcome seen" flag. UI-only; it never gates enrollment.
import { tryNormalizeAccountDid } from './did.ts';

function key(did: string): string | null {
	const normalized = tryNormalizeAccountDid(did);
	return normalized ? `catbird:welcome_done:${normalized}` : null;
}

function resetNoticeKey(did: string): string | null {
	const normalized = tryNormalizeAccountDid(did);
	return normalized ? `catbird:local_state_reset:${normalized}` : null;
}

function defaultStorage(): Storage | null {
	try {
		return typeof localStorage !== 'undefined' ? localStorage : null;
	} catch {
		return null;
	}
}

export function isWelcomeDone(
	did: string,
	storage: Pick<Storage, 'getItem'> | null = defaultStorage()
): boolean {
	const k = key(did);
	if (!k || !storage) return false;
	try {
		return storage.getItem(k) === '1';
	} catch {
		return false;
	}
}

export function setWelcomeDone(
	did: string,
	done: boolean,
	storage: Pick<Storage, 'setItem' | 'removeItem'> | null = defaultStorage()
): void {
	const k = key(did);
	if (!k || !storage) return;
	try {
		if (done) storage.setItem(k, '1');
		else storage.removeItem(k);
	} catch {
		// Storage can be blocked (private mode); the welcome screen simply shows again.
	}
}

export function hasLocalStateResetNotice(
	did: string,
	storage: Pick<Storage, 'getItem'> | null = defaultStorage()
): boolean {
	const k = resetNoticeKey(did);
	if (!k || !storage) return false;
	try {
		return storage.getItem(k) === '1';
	} catch {
		return false;
	}
}

export function setLocalStateResetNotice(
	did: string,
	pending: boolean,
	storage: Pick<Storage, 'setItem' | 'removeItem'> | null = defaultStorage()
): void {
	const k = resetNoticeKey(did);
	if (!k || !storage) return;
	try {
		if (pending) storage.setItem(k, '1');
		else storage.removeItem(k);
	} catch {
		// Storage can be blocked (private mode); skip persisting the notice flag.
	}
}
