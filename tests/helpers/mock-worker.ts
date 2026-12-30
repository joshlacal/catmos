import type { Remote } from 'comlink';
import type { WorkerApi } from '../../src/lib/mls-worker.ts';
import { __setWorkerFactoryForTests } from '../../src/lib/wasm.ts';

export interface MockWorkerInstance {
	api: Partial<WorkerApi>;
	rawWorker?: { terminate(): void };
}

function isMockWorkerInstance(
	value: Partial<WorkerApi> | MockWorkerInstance
): value is MockWorkerInstance {
	return 'api' in value && typeof value.api === 'object' && value.api !== null;
}

export function createMockWorkerProxy(api: Partial<WorkerApi>): Remote<WorkerApi> {
	const worker = new Proxy(api, {
		get: (target, name) =>
			name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
	});
	return worker as unknown as Remote<WorkerApi>;
}

export function installMockWorker(factory: () => Partial<WorkerApi> | MockWorkerInstance): void {
	__setWorkerFactoryForTests(() => {
		const built = factory();
		if (isMockWorkerInstance(built)) {
			const worker = createMockWorkerProxy(built.api);
			return built.rawWorker ? { worker, rawWorker: built.rawWorker } : { worker };
		}
		return { worker: createMockWorkerProxy(built) };
	});
}
