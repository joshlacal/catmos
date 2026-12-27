import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import type { Message } from '../src/lib/tauri.ts';
import { reconcileMessages } from '../src/lib/message-window.ts';
import { computeRenderedRows } from '../src/lib/message-layout.ts';
import { normalizeWasmValue } from '../src/lib/wasm-normalize.ts';
import { extractMessageDetails } from '../src/lib/message-embed.ts';
import { isSameAccountDid } from '../src/lib/did.ts';
import { formatDayDivider, isSameCalendarDay } from '../src/lib/utils/time.ts';
import { messages } from '../src/lib/stores/messages.ts';
import {
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	sendMessage as wasmSendMessage,
	warmSendServiceAuth
} from '../src/lib/wasm.ts';

function percentile(samples: number[], p: number): number {
	const sorted = [...samples].sort((a, b) => a - b);
	const idx = Math.min(sorted.length - 1, Math.floor(sorted.length * p));
	return sorted[idx];
}

// Legacy double-JSON `plain()` from mls-worker.ts before optimization
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const legacyPlain = (v: any) =>
	v === undefined || v === null
		? v
		: JSON.parse(
				JSON.stringify(v, (_k, val) => {
					if (typeof val === 'bigint') return Number(val);
					if (val instanceof Uint8Array) return Array.from(val);
					return val;
				})
			);

function makeRawWasmMessageRows(count: number) {
	return Array.from({ length: count }, (_, i) => ({
		message_id: `00000000-0000-4000-8000-${String(i + 1).padStart(12, '0')}`,
		conversation_id: '11111111-1111-4111-8111-111111111111',
		group_id: new Uint8Array(32).fill(7),
		epoch: 1n,
		seq: BigInt(i + 1),
		sender_did: i % 2 === 0 ? 'did:plc:aliceperf0001' : 'did:plc:bobperf000002',
		sender_device_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
		plaintext_json: JSON.stringify({
			messageType: 'text',
			text: `Hello message #${i + 1} with a link https://catbird.blue/post/${i}`
		}),
		created_at_ms: BigInt(1_700_000_000_000 + i * 15_000),
		is_own: i % 2 === 0
	}));
}

function makeStoredThread(count: number): Message[] {
	return Array.from({ length: count }, (_, i) => ({
		id: `00000000-0000-4000-8000-${String(i + 1).padStart(12, '0')}`,
		conversationId: '11111111-1111-4111-8111-111111111111',
		senderDid: i % 3 === 0 ? 'did:plc:aliceperf0001#dev1' : 'did:plc:bobperf000002#dev2',
		senderHandle: i % 3 === 0 ? 'alice.bsky.social' : 'bob.bsky.social',
		content: `Thread message #${i + 1}`,
		timestamp: new Date(1_700_000_000_000 + i * 45_000).toISOString(),
		sequenceNumber: i + 1,
		status: 'delivered',
		isOwn: i % 3 === 0,
		messageType: 'text',
		...(i % 5 === 0
			? {
					reactions: {
						'👍': ['did:plc:aliceperf0001#dev1', 'did:plc:aliceperf0001#dev2'],
						'🔥': ['did:plc:bobperf000002#dev2']
					}
				}
			: {})
	}));
}

function legacyComputeRenderedRows(list: Message[]) {
	const CLUSTER_GAP_MS = 5 * 60 * 1000;
	const MAX_CLUSTER_SIZE = 5;
	const ABOVE_THE_FOLD_COUNT = 25;
	const total = list.length;
	if (total === 0) return [];

	const canCluster = (a: Message, b: Message) => {
		if (a.messageType === 'event' || b.messageType === 'event') return false;
		if (!a.senderDid || !b.senderDid || !isSameAccountDid(a.senderDid, b.senderDid)) return false;
		if (!isSameCalendarDay(a.timestamp, b.timestamp)) return false;
		const timeA = Date.parse(a.timestamp);
		const timeB = Date.parse(b.timestamp);
		if (!Number.isFinite(timeA) || !Number.isFinite(timeB)) return false;
		return Math.abs(timeB - timeA) <= CLUSTER_GAP_MS;
	};

	const clusterIndices: number[][] = [];
	for (let i = 0; i < total; i += 1) {
		const msg = list[i];
		const currentCluster = clusterIndices[clusterIndices.length - 1];
		if (
			currentCluster &&
			currentCluster.length < MAX_CLUSTER_SIZE &&
			canCluster(list[currentCluster[currentCluster.length - 1]], msg)
		) {
			currentCluster.push(i);
		} else {
			clusterIndices.push([i]);
		}
	}

	const positionByIndex = new Array<string>(total).fill('single');
	const groupStartByIndex = new Array<boolean>(total).fill(false);
	for (const cluster of clusterIndices) {
		groupStartByIndex[cluster[0]] = true;
		if (cluster.length > 1) {
			positionByIndex[cluster[0]] = 'first';
			for (let k = 1; k < cluster.length - 1; k += 1) positionByIndex[cluster[k]] = 'middle';
			positionByIndex[cluster[cluster.length - 1]] = 'last';
		}
	}
	const deferCutoff = total - ABOVE_THE_FOLD_COUNT;
	return list.map((msg, i) => {
		const prev = i > 0 ? list[i - 1] : null;
		const showDayDivider = i === 0 || !isSameCalendarDay(prev?.timestamp, msg.timestamp);
		return {
			message: msg,
			clusterPosition: positionByIndex[i],
			startsNewGroup: i > 0 && groupStartByIndex[i],
			showDayDivider,
			dayLabel: showDayDivider ? formatDayDivider(msg.timestamp) : '',
			showUnreadDivider: false,
			deferRendering: i < deferCutoff
		};
	});
}

describe('Catmos chat hot-path latency & correctness', () => {
	it('benchmarks worker row normalization, 500-msg reconcile reference preservation, and thread clustering', () => {
		const rawRows = makeRawWasmMessageRows(100);
		const legacyWorkerSamples: number[] = [];
		const optWorkerSamples: number[] = [];

		for (let iter = 0; iter < 60; iter += 1) {
			const t0 = performance.now();
			const rows = legacyPlain(rawRows) as Record<string, unknown>[];
			const mapped = rows.map((rawRow) => {
				const row = legacyPlain(rawRow);
				const { messageType, content } = extractMessageDetails(String(row.plaintext_json ?? ''));
				return {
					id: String(row.message_id ?? ''),
					content,
					messageType,
					sequenceNumber: Math.max(0, Number(row.seq ?? 0)),
					timestamp: new Date(Number(row.created_at_ms ?? 0)).toISOString()
				};
			});
			mapped.sort((a, b) => a.sequenceNumber - b.sequenceNumber);
			if (iter >= 10) legacyWorkerSamples.push(performance.now() - t0);
			assert.equal(mapped.length, 100);
		}

		for (let iter = 0; iter < 60; iter += 1) {
			const t0 = performance.now();
			const rows = normalizeWasmValue(rawRows) as Record<string, unknown>[];
			const mapped = rows.map((row) => {
				const { messageType, content } = extractMessageDetails(String(row.plaintext_json ?? ''));
				return {
					id: String(row.message_id ?? ''),
					content,
					messageType,
					sequenceNumber: Math.max(0, Number(row.seq ?? 0)),
					timestamp: new Date(Number(row.created_at_ms ?? 0)).toISOString()
				};
			});
			mapped.sort((a, b) => a.sequenceNumber - b.sequenceNumber);
			if (iter >= 10) optWorkerSamples.push(performance.now() - t0);
			assert.equal(mapped.length, 100);
		}

		const initial500 = reconcileMessages([], makeStoredThread(500));
		const incoming501 = [
			...makeStoredThread(500),
			{
				...makeStoredThread(1)[0],
				id: '00000000-0000-4000-8000-000000000501',
				sequenceNumber: 501,
				timestamp: new Date(1_700_000_000_000 + 500 * 45_000).toISOString()
			}
		];

		const reconcileSamples: number[] = [];
		let preservedRefs = 0;
		for (let iter = 0; iter < 60; iter += 1) {
			const t0 = performance.now();
			const next = reconcileMessages(initial500, incoming501);
			if (iter >= 10) reconcileSamples.push(performance.now() - t0);
			if (iter === 59) {
				preservedRefs = next.slice(0, 500).filter((m, idx) => m === initial500[idx]).length;
			}
		}
		assert.equal(preservedRefs, 500, 'all 500 unchanged messages must keep exact object identity');

		const legacyClusterSamples: number[] = [];
		const optClusterSamples: number[] = [];
		let legacyOut = legacyComputeRenderedRows(initial500);
		let optOut = computeRenderedRows(initial500, null, 25);
		assert.deepEqual(
			optOut,
			legacyOut,
			'computeRenderedRows must match legacy clustering & day dividers 100%'
		);

		for (let iter = 0; iter < 60; iter += 1) {
			const t0 = performance.now();
			legacyOut = legacyComputeRenderedRows(initial500);
			if (iter >= 10) legacyClusterSamples.push(performance.now() - t0);
		}
		for (let iter = 0; iter < 60; iter += 1) {
			const t0 = performance.now();
			optOut = computeRenderedRows(initial500, null, 25);
			if (iter >= 10) optClusterSamples.push(performance.now() - t0);
		}
		assert.equal(optOut.length, 500);

		console.log(
			`[PERF_CATMOS] worker_map_100_p50_ms=${percentile(legacyWorkerSamples, 0.5).toFixed(3)} -> ${percentile(optWorkerSamples, 0.5).toFixed(3)} | reconcile_500_p50_ms=${percentile(reconcileSamples, 0.5).toFixed(3)} preserved_refs=${preservedRefs}/500 | cluster_500_p50_ms=${percentile(legacyClusterSamples, 0.5).toFixed(3)} -> ${percentile(optClusterSamples, 0.5).toFixed(3)}`
		);
	});

	it('serializes rapid consecutive sends per room with zero disappearance flash and passes sequenceNumber to loadOlder', async () => {
		const cid = 'room-rapid';
		const committed: Message[] = [
			{
				id: 'uuid-oldest-50',
				conversationId: cid,
				senderDid: 'did:plc:aliceperf0001',
				senderHandle: 'alice',
				content: 'msg 50',
				timestamp: new Date(1_700_000_050_000).toISOString(),
				sequenceNumber: 50,
				status: 'sent',
				isOwn: true,
				messageType: 'text'
			}
		];
		const inFlightOrder: string[] = [];
		let activeSends = 0;
		let maxConcurrentSends = 0;
		const beforeCursors: Array<string | undefined> = [];

		__setWorkerFactoryForTests(() => ({
			worker: {
				getMessages: async (_c: string, before?: string) => {
					beforeCursors.push(before);
					if (before) return [];
					return [...committed];
				},
				sendMessage: async (_c: string, content: string) => {
					activeSends += 1;
					maxConcurrentSends = Math.max(maxConcurrentSends, activeSends);
					inFlightOrder.push(`start:${content}`);
					await new Promise((r) => setTimeout(r, 10));
					const msg: Message = {
						id: `uuid-${committed.length + 50}`,
						conversationId: cid,
						senderDid: 'did:plc:aliceperf0001',
						senderHandle: 'alice',
						content,
						timestamp: new Date(1_700_000_100_000 + committed.length * 1000).toISOString(),
						sequenceNumber: 50 + committed.length,
						status: 'sent',
						isOwn: true,
						messageType: 'text'
					};
					committed.push(msg);
					inFlightOrder.push(`done:${content}`);
					activeSends -= 1;
					return msg;
				}
			} as never
		}));

		messages.setAccount('did:plc:aliceperf0001');
		await messages.load(cid);

		// Verify loadOlder passes numeric sequenceNumber ("50"), NOT UUID ("uuid-oldest-50")
		await messages.loadOlder(cid);
		assert.equal(beforeCursors[beforeCursors.length - 1], '50');

		// Track every store snapshot during two rapid consecutive sends to verify ZERO disappearance gap
		const observedCounts: number[] = [];
		const unsub = messages.subscribe((state) => {
			const rows = state.byConversation.get(cid);
			if (rows) observedCounts.push(rows.length);
		});

		const p1 = messages.send(cid, 'first rapid');
		const p2 = messages.send(cid, 'second rapid');
		// Both optimistic bubbles must appear immediately before network completes
		assert.equal(get(messages).byConversation.get(cid)?.length, 3);

		await Promise.all([p1, p2]);
		unsub();

		assert.equal(maxConcurrentSends, 1, 'sends on the same conversation must be serialized');
		assert.deepEqual(inFlightOrder, [
			'start:first rapid',
			'done:first rapid',
			'start:second rapid',
			'done:second rapid'
		]);
		assert.ok(
			observedCounts.every((n) => n >= 1) && !observedCounts.slice(2).some((n) => n < 3),
			`sent bubbles must never disappear mid-refresh; observed counts=${JSON.stringify(observedCounts)}`
		);
	});

	it('enforces strict weak ordering in reconcileMessages under clock skew with temp- and unsequenced rows', () => {
		const makeRow = (
			id: string,
			seq: number | undefined,
			tsMs: number,
			status: Message['status'] = 'sent'
		): Message => ({
			id,
			conversationId: 'room-skew',
			senderDid: 'did:plc:aliceperf0001',
			senderHandle: 'alice',
			content: id,
			timestamp: new Date(tsMs).toISOString(),
			...(seq !== undefined ? { sequenceNumber: seq } : {}),
			status,
			isOwn: true,
			messageType: 'text'
		});

		// Clock-skewed triad that previously violated transitivity:
		// A(seq=10, t=1002) < B(seq=11, t=1000), while C(temp, t=1001) sat between t=1000 and t=1002
		// and D(temp, t=999) had a local clock earlier than both sequenced rows.
		const a = makeRow('msg-a', 10, 1_700_000_001_002);
		const b = makeRow('msg-b', 11, 1_700_000_001_000);
		const c = makeRow('temp-c', 0, 1_700_000_001_001, 'sending');
		const d = makeRow('temp-d', 0, 1_700_000_000_999, 'sending');
		const u = makeRow('unseq-u', 0, 1_700_000_001_000);

		const storedPermutations = [
			[a, b, u],
			[b, a, u],
			[u, b, a],
			[a, u, b]
		];
		for (const stored of storedPermutations) {
			for (const current of [
				[c, d],
				[d, c]
			]) {
				const ordered = reconcileMessages(current, stored).map((m) => m.id);
				assert.deepEqual(
					ordered,
					['msg-a', 'msg-b', 'temp-d', 'unseq-u', 'temp-c'],
					'confirmed sequenced rows must strictly precede unsequenced/temp rows in deterministic order'
				);
			}
		}
	});

	it('coalesces warmSendServiceAuth across room-select + composer-focus and resets on send/auth clear (WP-4)', async () => {
		let warmWorkerCalls = 0;
		let sendWorkerCalls = 0;
		clearBrowserAuth();

		__setWorkerFactoryForTests(() => ({
			worker: {
				warmSendServiceAuth: async () => {
					warmWorkerCalls += 1;
					return true;
				},
				sendMessage: async (cid: string, content: string) => {
					sendWorkerCalls += 1;
					return {
						id: `sent-${sendWorkerCalls}`,
						conversationId: cid,
						senderDid: 'did:plc:aliceperf0001',
						senderHandle: 'alice',
						content,
						timestamp: new Date(1_700_000_200_000).toISOString(),
						sequenceNumber: sendWorkerCalls,
						status: 'sent',
						isOwn: true,
						messageType: 'text'
					};
				}
			} as never
		}));

		// Initialize worker singleton via send, then test UI warm coalescing
		await wasmSendMessage('room-warm', 'init');
		assert.equal(sendWorkerCalls, 1);

		// Room selection + immediate composer focus should coalesce to 1 worker warm call
		assert.equal(await warmSendServiceAuth('room-warm'), true);
		assert.equal(await warmSendServiceAuth('room-warm'), true);
		assert.equal(warmWorkerCalls, 1, 'repeated UI warm calls within 25s must coalesce');

		// Sending consumes the 1-slot token and resets the UI throttle so next focus warms again
		await wasmSendMessage('room-warm', 'consume');
		assert.equal(await warmSendServiceAuth('room-warm'), true);
		assert.equal(warmWorkerCalls, 2, 'sendMessage must reset warm throttle for replenishment');

		// Clearing auth also resets warm throttle
		clearBrowserAuth();
		assert.equal(await warmSendServiceAuth('room-warm'), true);
		assert.equal(warmWorkerCalls, 3, 'clearBrowserAuth must reset warm throttle');
	});
});
