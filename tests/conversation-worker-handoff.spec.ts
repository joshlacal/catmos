import assert from 'node:assert/strict';
import { afterEach, describe, it } from 'node:test';
import {
	__setWorkerFactoryForTests,
	createGroup,
	suspendWorkerForTabHandoff
} from '../src/lib/wasm.ts';
import { installMockWorker } from './helpers/mock-worker.ts';

function hold(stage: 'prepare' | 'create' | 'requests', delayClose = false) {
	const arrived = Promise.withResolvers<void>();
	const resume = Promise.withResolvers<void>();
	const closing = Promise.withResolvers<void>();
	const finishClose = Promise.withResolvers<void>();
	let opened = 0;
	const calls: string[] = [];
	installMockWorker(() => {
		const id = ++opened;
		async function record(step: string) {
			calls.push(`${id}:${step}`);
			if (id === 1 && step === stage) {
				arrived.resolve();
				await resume.promise;
			}
		}
		return {
			async replenishKeyPackages() {
				await record('prepare');
				return 1;
			},
			async createConversation(name) {
				await record('create');
				return {
					id: 'room',
					groupId: 'group',
					displayName: name,
					description: undefined,
					members: [],
					isGroup: true,
					lastMessage: undefined,
					lastMessageAt: undefined,
					unreadCount: 0
				};
			},
			async listDirectRequests() {
				await record('requests');
				return [];
			},
			async closeUnifiedClient() {
				await record('close');
				closing.resolve();
				if (delayClose) await finishClose.promise;
			}
		};
	});
	return {
		calls,
		arrived: arrived.promise,
		resume: () => resume.resolve(),
		closing: closing.promise,
		finishClose: () => finishClose.resolve()
	};
}

describe('browser conversation creation during tab handoff', { timeout: 5000 }, () => {
	afterEach(async () => {
		await suspendWorkerForTabHandoff();
		__setWorkerFactoryForTests(null);
	});

	it('stops before create and lets a fresh submission use the replacement worker', async () => {
		const worker = hold('prepare');
		const creation = createGroup('Original', []);
		await worker.arrived;
		await suspendWorkerForTabHandoff();
		worker.resume();
		await assert.rejects(creation, { name: 'AbortError' });
		assert.deepEqual(worker.calls, ['1:prepare', '1:close']);
		assert.equal((await createGroup('New', [])).displayName, 'New');
		assert.deepEqual(worker.calls, ['1:prepare', '1:close', '2:prepare', '2:create']);
	});

	it('stops as soon as handoff starts, before closing the worker completes', async () => {
		const worker = hold('prepare', true);
		const creation = createGroup('Original', []);
		await worker.arrived;
		const closing = suspendWorkerForTabHandoff();
		try {
			await worker.closing;
			worker.resume();
			await assert.rejects(creation, { name: 'AbortError' });
		} finally {
			worker.finishClose();
			await closing;
		}
		assert.deepEqual(worker.calls, ['1:prepare', '1:close']);
	});

	for (const stage of ['create', 'requests'] as const) {
		it(`ignores a late direct conversation result at ${stage}`, async () => {
			const worker = hold(stage);
			const creation = createGroup('', ['did:example:peer']);
			await worker.arrived;
			await suspendWorkerForTabHandoff();
			worker.resume();
			await assert.rejects(creation, { name: 'AbortError' });
			const expected = ['1:prepare', '1:create'];
			if (stage === 'requests') expected.push('1:requests');
			assert.deepEqual(worker.calls, [...expected, '1:close']);
		});
	}

	it('keeps a normal direct conversation and its request projection on one worker', async () => {
		const worker = hold('prepare');
		const creation = createGroup('', ['did:example:peer']);
		await worker.arrived;
		worker.resume();
		assert.equal((await creation).id, 'room');
		assert.deepEqual(worker.calls, ['1:prepare', '1:create', '1:requests']);
	});
});
