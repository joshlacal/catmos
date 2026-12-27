import { stripDidFragment } from './did.ts';

export const BLOCK_COLLECTION = 'app.bsky.graph.block';
const MAX_BLOCK_PAGES = 1000;

export interface PdsExchangeResult {
	status: number;
	body: Uint8Array;
}

export type PdsExchangeFn = (
	method: 'GET' | 'POST',
	path: string,
	body: Uint8Array | null,
	contentType: string | null
) => Promise<PdsExchangeResult>;

/**
 * Extract the record key (`rkey`) from an `at://<repo>/app.bsky.graph.block/<rkey>` URI.
 */
export function extractBlockRecordKey(uri: string): string {
	const trimmed = uri.trim();
	const slashIdx = trimmed.lastIndexOf('/');
	if (slashIdx <= 0) {
		throw new Error(`Invalid block record URI: ${trimmed}`);
	}
	const prefix = trimmed.slice(0, slashIdx);
	const rkey = trimmed.slice(slashIdx + 1).trim();
	if (!prefix.startsWith('at://') || !prefix.endsWith(`/${BLOCK_COLLECTION}`) || !rkey) {
		throw new Error(`Invalid block record URI: ${trimmed}`);
	}
	return rkey;
}

/**
 * Delete all `app.bsky.graph.block` records authored by `repoDid` whose `subject` matches
 * `targetDid` (ignoring any `#device` fragment).
 *
 * ATProto permits multiple block records per subject under distinct TID `rkey`s, so every
 * matching record is deleted via `com.atproto.repo.deleteRecord`.
 */
export async function deleteBlockViaPdsExchange(
	repoDid: string,
	targetDid: string,
	exchange: PdsExchangeFn
): Promise<number> {
	const cleanRepo = stripDidFragment(repoDid) || repoDid.trim();
	const cleanTarget = stripDidFragment(targetDid) || targetDid.trim();
	if (!cleanRepo.startsWith('did:')) {
		throw new Error('Not authenticated');
	}
	if (!cleanTarget.startsWith('did:')) {
		throw new Error(`Invalid target DID: ${targetDid}`);
	}

	const matchedRkeys: string[] = [];
	let cursor: string | undefined;
	for (let page = 0; page < MAX_BLOCK_PAGES; page++) {
		const params = new URLSearchParams({
			repo: cleanRepo,
			collection: BLOCK_COLLECTION,
			limit: '100'
		});
		if (cursor) params.set('cursor', cursor);
		const resp = await exchange(
			'GET',
			`/xrpc/com.atproto.repo.listRecords?${params.toString()}`,
			null,
			null
		);
		if (resp.status < 200 || resp.status >= 300) {
			const text = new TextDecoder().decode(resp.body);
			throw new Error(`deleteBlock listRecords failed: ${resp.status} ${text}`);
		}
		const data = JSON.parse(new TextDecoder().decode(resp.body)) as {
			records?: Array<{ uri?: string; value?: { subject?: string } }>;
			cursor?: string;
		};
		const records = data.records ?? [];
		for (const rec of records) {
			const subj =
				typeof rec.value?.subject === 'string' ? stripDidFragment(rec.value.subject) : '';
			if (subj === cleanTarget && typeof rec.uri === 'string') {
				matchedRkeys.push(extractBlockRecordKey(rec.uri));
			}
		}
		if (!data.cursor || records.length === 0 || data.cursor === cursor) {
			break;
		}
		cursor = data.cursor;
	}

	if (matchedRkeys.length === 0) {
		return 0;
	}

	let deleted = 0;
	let lastFailure: { status: number; text: string } | null = null;
	for (const rkey of matchedRkeys) {
		const payload = new TextEncoder().encode(
			JSON.stringify({
				repo: cleanRepo,
				collection: BLOCK_COLLECTION,
				rkey
			})
		);
		const resp = await exchange(
			'POST',
			'/xrpc/com.atproto.repo.deleteRecord',
			payload,
			'application/json'
		);
		if (resp.status >= 200 && resp.status < 300) {
			deleted += 1;
		} else {
			lastFailure = {
				status: resp.status,
				text: new TextDecoder().decode(resp.body)
			};
		}
	}

	if (lastFailure) {
		const scopeHint =
			lastFailure.status === 401 || lastFailure.status === 403
				? ' Removing a block requires OAuth delete permission for app.bsky.graph.block; sign out and sign back in if this session was authorized earlier.'
				: '';
		throw new Error(
			`deleteBlock removed ${deleted} of ${matchedRkeys.length} block records: ${lastFailure.status} ${lastFailure.text}.${scopeHint}`
		);
	}

	return deleted;
}
