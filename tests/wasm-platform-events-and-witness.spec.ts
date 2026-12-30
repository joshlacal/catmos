import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { afterEach, beforeEach, describe, it } from 'node:test';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';

import { REQUIRED_LABYRINTH_OAUTH_SCOPES, setMlsOptedInForDid } from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import {
	securityAlerts,
	type PlatformSecurityEventPayload
} from '../src/lib/stores/security-alerts.ts';
import {
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	crossCheckWitness,
	getMessages,
	getPlatformChangeObservationStatus,
	listenForEvent,
	logout,
	persistBrowserAuth,
	setWitnessEndpoint,
	wipeBrowserDeviceId,
	type WitnessCrossCheckReportView
} from '../src/lib/wasm.ts';
import {
	accountDidHashHex,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');

class MemoryStorage implements Storage {
	#map = new Map<string, string>();
	get length(): number {
		return this.#map.size;
	}
	clear(): void {
		this.#map.clear();
	}
	getItem(key: string): string | null {
		return this.#map.get(key) ?? null;
	}
	key(index: number): string | null {
		return Array.from(this.#map.keys())[index] ?? null;
	}
	removeItem(key: string): void {
		this.#map.delete(key);
	}
	setItem(key: string, value: string): void {
		this.#map.set(key, String(value));
	}
}

const DID = 'did:plc:wasmsecurity0001';
const PEER_DID = 'did:plc:peerrotate0002';
const CONVO_ID = '11111111-1111-4111-8111-111111111111';
const SCOPES = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];

interface MockWorkerHarness {
	index: number;
	terminated: boolean;
	observer: ((event: unknown) => void) | null;
	observerRegistrations: number;
	witnessEndpoints: Array<string | null>;
	witnessCalls: Array<{ targetDid?: string | null; endpointOverride?: string | null }>;
}

describe('Browser WASM platform-change event bus and witness cross-check', () => {
	beforeEach(() => {
		for (const name of ['localStorage', 'sessionStorage']) {
			Object.defineProperty(globalThis, name, {
				value: new MemoryStorage(),
				configurable: true,
				writable: true
			});
		}
		resetKeyStoreMemoryFallbackForTests();
		securityAlerts.reset();
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.example.test',
			pds: 'https://pds.example.test',
			grantedScopes: SCOPES
		});
		setMlsOptedInForDid(DID, true);
	});

	afterEach(async () => {
		securityAlerts.reset();
		await logout().catch(() => {});
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
	});

	it('delivers all 4 security PlatformChangeEvent variants through listenForEvent and detaches on unsubscribe', async () => {
		const workers: MockWorkerHarness[] = [];

		__setWorkerFactoryForTests(() => {
			const harness: MockWorkerHarness = {
				index: workers.length,
				terminated: false,
				observer: null,
				observerRegistrations: 0,
				witnessEndpoints: [],
				witnessCalls: []
			};
			workers.push(harness);

			const api: Partial<WorkerApi> = {
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				setPlatformChangeObserver: async (handler) => {
					harness.observer = handler;
					if (handler) harness.observerRegistrations += 1;
					return { supported: true, attached: Boolean(handler) };
				},
				getMessages: (async () => []) as unknown as WorkerApi['getMessages']
			};

			return {
				worker: api as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						harness.terminated = true;
					}
				}
			};
		});

		const receivedPage: PlatformSecurityEventPayload[] = [];
		const receivedLayout: unknown[] = [];

		const unlistenPage = await listenForEvent<PlatformSecurityEventPayload>(
			'mls://platform-change',
			(event) => {
				receivedPage.push(event);
				securityAlerts.applyPlatformChangeEvent(event);
			}
		);
		const unlistenLayout = await listenForEvent<unknown>('mls://platform-change', (event) => {
			receivedLayout.push(event);
		});

		// Trigger worker open so ensurePlatformChangeObserverAttached runs.
		await getMessages(CONVO_ID);

		assert.equal(workers.length, 1);
		assert.equal(workers[0]?.observerRegistrations, 1);
		assert.ok(workers[0]?.observer, 'worker observer callback must be registered');
		assert.equal(getPlatformChangeObservationStatus(), 'attached');

		const emit = workers[0]!.observer!;
		emit({
			UnrecognizedOwnDeviceDetected: {
				device_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
				status: 'pds_only'
			}
		});
		emit({
			UnexpectedOwnLeafAdded: {
				conversation_id: CONVO_ID,
				device_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'
			}
		});
		emit({
			PeerDeviceAdded: {
				conversation_id: CONVO_ID,
				peer_did: PEER_DID,
				device_id: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc'
			}
		});
		emit({
			PeerIdentityKeyChanged: {
				peer_did: PEER_DID
			}
		});

		assert.equal(receivedPage.length, 4);
		assert.equal(receivedLayout.length, 4);

		const snap = get(securityAlerts);
		assert.equal(snap.alertDevices.length, 2);
		assert.equal(snap.alertDevices[0]?.deviceId, 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb');
		assert.equal(snap.alertDevices[1]?.status, 'pds_only');
		assert.equal(snap.peerKeyChangedDids.has(PEER_DID), true);
		const notices = snap.noticesByConversation.get(CONVO_ID) ?? [];
		assert.deepEqual(
			notices.map((n) => n.kind),
			['unexpected_own_leaf', 'peer_device_added']
		);

		unlistenPage();
		assert.ok(workers[0]?.observer, 'observer stays attached while another listener remains');
		unlistenLayout();
		assert.equal(workers[0]?.observer, null, 'observer detaches when last listener unsubscribes');
	});

	it('re-attaches platform-change observer automatically after a WASM trap restart', async () => {
		const workers: MockWorkerHarness[] = [];
		let trapNextCall = false;

		__setWorkerFactoryForTests(() => {
			const harness: MockWorkerHarness = {
				index: workers.length,
				terminated: false,
				observer: null,
				observerRegistrations: 0,
				witnessEndpoints: [],
				witnessCalls: []
			};
			workers.push(harness);

			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => ({
					did: DID,
					handle: 'alice.example.test',
					pds: 'https://pds.example.test',
					grantedScopes: SCOPES
				}),
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				setPlatformChangeObserver: async (handler) => {
					harness.observer = handler;
					if (handler) harness.observerRegistrations += 1;
					return { supported: true, attached: Boolean(handler) };
				},
				getMessages: (async () => {
					if (trapNextCall) {
						trapNextCall = false;
						throw new WebAssembly.RuntimeError('unreachable');
					}
					return [];
				}) as unknown as WorkerApi['getMessages']
			};

			return {
				worker: api as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						harness.terminated = true;
					}
				}
			};
		});

		const received: PlatformSecurityEventPayload[] = [];
		const unlisten = await listenForEvent<PlatformSecurityEventPayload>(
			'mls://platform-change',
			(event) => {
				received.push(event);
			}
		);

		await getMessages(CONVO_ID);
		assert.equal(workers.length, 1);
		assert.equal(workers[0]?.observerRegistrations, 1);

		// Force a WASM trap so worker 0 is terminated.
		trapNextCall = true;
		await assert.rejects(() => getMessages(CONVO_ID));
		assert.equal(workers[0]?.terminated, true);

		// Next call spawns worker 1 and restores the platform-change observer.
		await getMessages(CONVO_ID);
		assert.equal(workers.length, 2);
		assert.equal(workers[1]?.observerRegistrations, 1);
		assert.ok(workers[1]?.observer, 'replacement worker must re-attach platform-change observer');

		workers[1]!.observer!({ PeerIdentityKeyChanged: { peer_did: PEER_DID } });
		assert.equal(received.length, 1);
		assert.equal(received[0]?.PeerIdentityKeyChanged?.peer_did, PEER_DID);

		unlisten();
	});

	it('delegates browser crossCheckWitness to worker and fails safely when unset or unavailable', async () => {
		const workers: MockWorkerHarness[] = [];
		let nextReport: WitnessCrossCheckReportView = {
			witness_available: true,
			anomalies_detected: true,
			missing_from_pds_devices: ['missing-dev-1'],
			divergent_device_keys: ['divergent-dev-2'],
			recorded_anomalies: ['ChatDeviceSplitViewEquivocation']
		};
		let throwOnCrossCheck = false;

		__setWorkerFactoryForTests(() => {
			const harness: MockWorkerHarness = {
				index: workers.length,
				terminated: false,
				observer: null,
				observerRegistrations: 0,
				witnessEndpoints: [],
				witnessCalls: []
			};
			workers.push(harness);

			const api: Partial<WorkerApi> = {
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				setWitnessEndpoint: async (endpoint) => {
					harness.witnessEndpoints.push(endpoint);
					return true;
				},
				crossCheckWitness: async (targetDid, endpointOverride) => {
					harness.witnessCalls.push({ targetDid, endpointOverride });
					if (throwOnCrossCheck) {
						throw new Error('witness network error');
					}
					return nextReport;
				},
				currentDeviceId: async () => 'current-dev-0',
				listRegisteredDevices: async () => []
			};

			return {
				worker: api as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						harness.terminated = true;
					}
				}
			};
		});

		// Unset witness endpoint must fail safely with witness_available: false.
		const unsetReport = await crossCheckWitness(DID);
		assert.deepEqual(unsetReport, {
			witness_available: false,
			anomalies_detected: false,
			missing_from_pds_devices: [],
			divergent_device_keys: [],
			recorded_anomalies: []
		});
		assert.equal(workers.length, 0, 'unset endpoint should not call worker');

		// Configure witness endpoint and verify anomalies are returned verbatim.
		await setWitnessEndpoint(DID, 'https://witness.example.test/');
		assert.deepEqual(workers[0]?.witnessEndpoints, ['https://witness.example.test']);

		const anomalyReport = await crossCheckWitness(DID);
		assert.equal(anomalyReport.witness_available, true);
		assert.equal(anomalyReport.anomalies_detected, true);
		assert.deepEqual(anomalyReport.missing_from_pds_devices, ['missing-dev-1']);
		assert.deepEqual(anomalyReport.divergent_device_keys, ['divergent-dev-2']);
		assert.deepEqual(anomalyReport.recorded_anomalies, ['ChatDeviceSplitViewEquivocation']);
		assert.deepEqual(workers[0]?.witnessCalls[0], {
			targetDid: DID,
			endpointOverride: 'https://witness.example.test'
		});

		// Refreshing security alerts surfaces the witness report for DeviceSecurityBanner.
		await securityAlerts.refreshDevicesAndWitness(DID);
		const snap = get(securityAlerts);
		assert.equal(snap.witnessReport?.anomalies_detected, true);
		assert.deepEqual(snap.witnessReport?.missing_from_pds_devices, ['missing-dev-1']);
		assert.deepEqual(snap.witnessReport?.divergent_device_keys, ['divergent-dev-2']);

		// Worker errors fail safely with witness_available: false rather than a false passing status.
		throwOnCrossCheck = true;
		const errorReport = await crossCheckWitness(DID);
		assert.equal(errorReport.witness_available, false);
		assert.equal(errorReport.anomalies_detected, false);

		// Clean passing report clears witnessReport on refresh.
		throwOnCrossCheck = false;
		nextReport = {
			witness_available: true,
			anomalies_detected: false,
			missing_from_pds_devices: [],
			divergent_device_keys: [],
			recorded_anomalies: []
		};
		const cleanReport = await crossCheckWitness(DID);
		assert.equal(cleanReport.witness_available, true);
		assert.equal(cleanReport.anomalies_detected, false);
	});

	it('exercises pinned catbird-mls-web (missing exports) and upgraded package (present exports) through real mls-worker.ts and wasm.ts', async (t) => {
		// 1. Verify the pinned catbird-mls-web package declaration committed in this repo
		//    is pinned to a valid 40-char commit SHA and exposes none of the three newer WasmMlsClient methods.
		const qualifiedInputs = JSON.parse(
			fs.readFileSync(path.join(CATMOS_ROOT, 'scripts/qualified-inputs.json'), 'utf8')
		) as { sources?: Record<string, string> };
		const pinnedCatbirdMlsWebSha = qualifiedInputs.sources?.['catbird-mls-web'];
		assert.match(
			pinnedCatbirdMlsWebSha ?? '',
			/^[0-9a-f]{40}$/,
			`expected pinned catbird-mls-web to be a 40-char commit SHA, got ${pinnedCatbirdMlsWebSha}`
		);

		const pinnedDts = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/types/catbird-mls-web.d.ts'),
			'utf8'
		);
		const classStart = pinnedDts.indexOf('export class WasmMlsClient {');
		assert.notEqual(classStart, -1, 'pinned .d.ts must declare WasmMlsClient');
		const classEnd = pinnedDts.indexOf('\n}', classStart);
		const wasmMlsClientDts = pinnedDts.slice(classStart, classEnd);
		assert.equal(
			wasmMlsClientDts.includes('setPlatformChangeObserver'),
			false,
			'pinned catbird-mls-web WasmMlsClient must not declare setPlatformChangeObserver'
		);
		assert.equal(
			wasmMlsClientDts.includes('setWitnessEndpoint'),
			false,
			'pinned catbird-mls-web WasmMlsClient must not declare setWitnessEndpoint'
		);
		assert.equal(
			wasmMlsClientDts.includes('crossCheckWitness'),
			false,
			'pinned catbird-mls-web WasmMlsClient must not declare crossCheckWitness'
		);

		// Helper to load a fresh instance of the real src/lib/mls-worker.ts against either
		// the pinned catbird-mls-web WasmMlsClient surface or an upgraded WasmMlsClient surface.
		async function loadRealWorker(mode: 'pinned' | 'upgraded') {
			let workerApi!: WorkerApi;
			let registeredObserver: ((event: unknown) => void) | null = null;
			const wasmWitnessEndpoints: Array<string | null> = [];
			const wasmWitnessCalls: Array<{
				targetDid: string | null;
				endpointOverride: string | null;
			}> = [];
			const didHash = await accountDidHashHex(DID);

			class PinnedWasmMlsClient {
				accountDid() {
					return DID;
				}
				accountDidHash() {
					return didHash;
				}
				setAuthToken() {}
				currentDeviceId() {
					return 'pinned-dev-0';
				}
				async listRegisteredDevices() {
					return [];
				}
				listMessages() {
					return [];
				}
				close() {}
				static async openAsync() {
					return new PinnedWasmMlsClient();
				}
			}

			class UpgradedWasmMlsClient extends PinnedWasmMlsClient {
				setPlatformChangeObserver(cb: ((event: unknown) => void) | null) {
					registeredObserver = cb;
				}
				setWitnessEndpoint(endpoint: string | null) {
					wasmWitnessEndpoints.push(endpoint);
				}
				async crossCheckWitness(targetDid: string | null, endpointOverride: string | null) {
					wasmWitnessCalls.push({ targetDid, endpointOverride });
					return {
						witness_available: true,
						anomalies_detected: true,
						missing_from_pds_devices: ['worker-missing-dev'],
						divergent_device_keys: ['worker-divergent-dev'],
						recorded_anomalies: ['WorkerDetectedEquivocation']
					};
				}
				static override async openAsync() {
					return new UpgradedWasmMlsClient();
				}
			}

			const bindingsKey = `__catmosPinnedPkgTest_${mode}_${Date.now()}`;
			Object.assign(globalThis, {
				[bindingsKey]: {
					capture: (api: WorkerApi) => {
						workerApi = api;
					},
					WasmMlsClient: mode === 'pinned' ? PinnedWasmMlsClient : UpgradedWasmMlsClient
				}
			});

			const modules: Record<string, string> = {
				comlink: `export const expose = globalThis[${JSON.stringify(bindingsKey)}].capture;`,
				'catbird-mls-web': `
					export default async function init() {}
					export class WasmAuthClient {
						async logout() {}
					}
					export const WasmMlsClient = globalThis[${JSON.stringify(bindingsKey)}].WasmMlsClient;
				`
			};

			const hooks = registerHooks({
				resolve(specifier, context, nextResolve) {
					const source = modules[specifier];
					return source
						? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
						: nextResolve(specifier, context);
				}
			});

			try {
				await import(`../src/lib/mls-worker.ts?pkgMode=${mode}&t=${Date.now()}`);
			} finally {
				hooks.deregister();
				Reflect.deleteProperty(globalThis, bindingsKey);
			}

			return {
				workerApi,
				getRegisteredObserver: () => registeredObserver,
				wasmWitnessEndpoints,
				wasmWitnessCalls
			};
		}

		// 2. Outcome A — Pinned catbird-mls-web package (missing exports):
		//    - event observation is explicitly reported unsupported
		//    - browser fetch() witness cross-check path is preserved
		const origFetch = globalThis.fetch;
		const origWarn = console.warn;
		t.after(() => {
			globalThis.fetch = origFetch;
			console.warn = origWarn;
		});

		const warnings: string[] = [];
		console.warn = (...args: unknown[]) => {
			warnings.push(args.map(String).join(' '));
		};

		const pinned = await loadRealWorker('pinned');
		__setWorkerFactoryForTests(() => ({
			worker: pinned.workerApi as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		const unlistenPinned = await listenForEvent<PlatformSecurityEventPayload>(
			'mls://platform-change',
			() => {}
		);
		await getMessages(CONVO_ID);

		assert.equal(
			getPlatformChangeObservationStatus(),
			'unsupported',
			'pinned catbird-mls-web package must explicitly report unsupported platform-change observation'
		);
		assert.ok(
			warnings.some((msg) => msg.includes('setPlatformChangeObserver')),
			'unsupported platform-change observation must emit an explicit warning'
		);

		const directObserverResult = await pinned.workerApi.setPlatformChangeObserver(() => {});
		assert.deepEqual(directObserverResult, { supported: false, attached: false });

		await setWitnessEndpoint(DID, 'https://witness.example.test/');
		assert.equal(
			await pinned.workerApi.crossCheckWitness(DID, 'https://witness.example.test'),
			null,
			'worker crossCheckWitness must return null when pinned WASM package lacks the export'
		);

		const fetchedUrls: string[] = [];
		let fetchMode: 'anomaly' | 'clean' | 'error' = 'anomaly';
		globalThis.fetch = (async (input: RequestInfo | URL) => {
			fetchedUrls.push(String(input));
			if (fetchMode === 'error') {
				return new Response('unavailable', { status: 503 });
			}
			const body =
				fetchMode === 'anomaly'
					? { anomalies: [{ kind: 'ChatDeviceSplitViewEquivocation' }] }
					: { anomalies: [] };
			return new Response(JSON.stringify(body), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			});
		}) as typeof fetch;

		const fetchedAnomaly = await crossCheckWitness(DID);
		assert.deepEqual(fetchedAnomaly, {
			witness_available: true,
			anomalies_detected: true,
			missing_from_pds_devices: [],
			divergent_device_keys: [],
			recorded_anomalies: ['ChatDeviceSplitViewEquivocation']
		});
		assert.equal(fetchedUrls.length, 1);
		assert.equal(
			fetchedUrls[0],
			`https://witness.example.test/witness/v1/actor?did=${encodeURIComponent(DID)}`
		);

		await securityAlerts.refreshDevicesAndWitness(DID);
		assert.deepEqual(get(securityAlerts).witnessReport?.recorded_anomalies, [
			'ChatDeviceSplitViewEquivocation'
		]);

		fetchMode = 'clean';
		const fetchedClean = await crossCheckWitness(DID);
		assert.equal(fetchedClean.witness_available, true);
		assert.equal(fetchedClean.anomalies_detected, false);

		fetchMode = 'error';
		const fetchedError = await crossCheckWitness(DID);
		assert.equal(fetchedError.witness_available, false);
		assert.equal(fetchedError.anomalies_detected, false);

		unlistenPinned();
		await logout().catch(() => {});

		// 3. Outcome B — Upgraded package exposing all 3 WasmMlsClient methods:
		//    - event observation attaches and delivers events into securityAlerts
		//    - witness cross-check delegates to WASM without calling browser fetch()
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.example.test',
			pds: 'https://pds.example.test',
			grantedScopes: SCOPES
		});
		setMlsOptedInForDid(DID, true);
		securityAlerts.reset();

		const upgraded = await loadRealWorker('upgraded');
		__setWorkerFactoryForTests(() => ({
			worker: upgraded.workerApi as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		let browserFetchCalls = 0;
		globalThis.fetch = (async () => {
			browserFetchCalls += 1;
			throw new Error('browser fetch should not be called when worker crossCheckWitness exists');
		}) as typeof fetch;

		const receivedUpgraded: PlatformSecurityEventPayload[] = [];
		const unlistenUpgraded = await listenForEvent<PlatformSecurityEventPayload>(
			'mls://platform-change',
			(event) => {
				receivedUpgraded.push(event);
				securityAlerts.applyPlatformChangeEvent(event);
			}
		);
		await getMessages(CONVO_ID);

		assert.equal(getPlatformChangeObservationStatus(), 'attached');
		const observer = upgraded.getRegisteredObserver();
		assert.ok(observer, 'upgraded WasmMlsClient must receive the platform-change observer');
		observer!({ PeerIdentityKeyChanged: { peer_did: PEER_DID } });
		// mls-worker dispatches observer events asynchronously via queueMicrotask.
		await new Promise((resolve) => setTimeout(resolve, 0));
		assert.equal(receivedUpgraded.length, 1);
		assert.equal(get(securityAlerts).peerKeyChangedDids.has(PEER_DID), true);

		await setWitnessEndpoint(DID, 'https://witness.example.test/');
		assert.deepEqual(upgraded.wasmWitnessEndpoints, ['https://witness.example.test']);

		const workerReport = await crossCheckWitness(DID);
		assert.deepEqual(workerReport, {
			witness_available: true,
			anomalies_detected: true,
			missing_from_pds_devices: ['worker-missing-dev'],
			divergent_device_keys: ['worker-divergent-dev'],
			recorded_anomalies: ['WorkerDetectedEquivocation']
		});
		assert.equal(browserFetchCalls, 0, 'upgraded worker export must bypass browser fetch fallback');
		assert.deepEqual(upgraded.wasmWitnessCalls, [
			{ targetDid: DID, endpointOverride: 'https://witness.example.test' }
		]);

		unlistenUpgraded();
	});

	it('ignores delayed platform-change callbacks from replaced or terminated workers and guards stale registration completion', async () => {
		const workers: MockWorkerHarness[] = [];
		const worker1Registration: {
			resolve: ((result: { supported: boolean; attached: boolean }) => void) | null;
		} = { resolve: null };

		const makeHarnessFactory = (options: { deferRegistration?: boolean; supported?: boolean }) => {
			return () => {
				const harness: MockWorkerHarness = {
					index: workers.length,
					terminated: false,
					observer: null,
					observerRegistrations: 0,
					witnessEndpoints: [],
					witnessCalls: []
				};
				workers.push(harness);

				const api: Partial<WorkerApi> = {
					oauthRestoreSession: async () => ({
						did: DID,
						handle: 'alice.example.test',
						pds: 'https://pds.example.test',
						grantedScopes: SCOPES
					}),
					openUnifiedClient: async (params) => ({
						accountDid: params.accountDid,
						accountDidHash: await accountDidHashHex(params.accountDid)
					}),
					setPlatformChangeObserver: async (handler) => {
						harness.observer = handler;
						if (handler) harness.observerRegistrations += 1;
						if (options.deferRegistration && handler) {
							return new Promise((resolve) => {
								worker1Registration.resolve = resolve;
							});
						}
						const supported = options.supported ?? true;
						return { supported, attached: supported && Boolean(handler) };
					},
					getMessages: (async () => []) as unknown as WorkerApi['getMessages']
				};

				return {
					worker: api as unknown as Remote<WorkerApi>,
					rawWorker: {
						terminate() {
							harness.terminated = true;
						}
					}
				};
			};
		};

		const received: PlatformSecurityEventPayload[] = [];
		const unlisten = await listenForEvent<PlatformSecurityEventPayload>(
			'mls://platform-change',
			(event) => {
				received.push(event);
				securityAlerts.applyPlatformChangeEvent(event);
			}
		);

		// 1. Start opening worker 1 whose observer registration stays in-flight.
		__setWorkerFactoryForTests(makeHarnessFactory({ deferRegistration: true }));
		const pendingWorker1Open = getMessages(CONVO_ID);
		while (!worker1Registration.resolve) {
			await new Promise((resolve) => setTimeout(resolve, 0));
		}
		assert.equal(workers.length, 1);
		assert.ok(workers[0]?.observer, 'worker 1 received observer callback');

		// 2. Replace worker 1 with worker 2 (unsupported pinned fallback) BEFORE worker 1 resolves.
		__setWorkerFactoryForTests(makeHarnessFactory({ supported: false }));
		assert.equal(workers[0]?.terminated, true, 'worker 1 must be terminated on replacement');
		await getMessages(CONVO_ID);
		assert.equal(getPlatformChangeObservationStatus(), 'unsupported');

		// 3. Now let worker 1's stale registration resolve as supported; it must NOT clobber worker 2's status.
		worker1Registration.resolve({ supported: true, attached: true });
		await pendingWorker1Open.catch(() => {});
		assert.equal(
			getPlatformChangeObservationStatus(),
			'unsupported',
			'stale registration from replaced worker must not overwrite current worker observer status'
		);

		// Delayed callback from terminated worker 1 must produce no event or alert.
		workers[0]!.observer!({
			PeerDeviceAdded: {
				conversation_id: CONVO_ID,
				peer_did: PEER_DID,
				device_id: 'stale-worker-1-device'
			}
		});
		assert.equal(received.length, 0);
		assert.equal(get(securityAlerts).noticesByConversation.get(CONVO_ID)?.length ?? 0, 0);

		// 4. Replace worker 2 with worker 3 (supported) and then worker 4 (supported).
		__setWorkerFactoryForTests(makeHarnessFactory({ supported: true }));
		await getMessages(CONVO_ID);
		assert.equal(getPlatformChangeObservationStatus(), 'attached');
		const worker3 = workers[2]!;
		assert.ok(worker3.observer);

		__setWorkerFactoryForTests(makeHarnessFactory({ supported: true }));
		assert.equal(worker3.terminated, true, 'worker 3 must be terminated on replacement');
		await getMessages(CONVO_ID);
		assert.equal(getPlatformChangeObservationStatus(), 'attached');
		const worker4 = workers[3]!;
		assert.ok(worker4.observer);

		// Delayed callback from terminated worker 3 must produce no notice.
		worker3.observer!({
			PeerDeviceAdded: {
				conversation_id: CONVO_ID,
				peer_did: PEER_DID,
				device_id: 'stale-worker-3-device'
			}
		});
		assert.equal(received.length, 0);
		assert.equal(get(securityAlerts).noticesByConversation.get(CONVO_ID)?.length ?? 0, 0);

		// Current worker 4 callback produces exactly one notice.
		worker4.observer!({
			PeerDeviceAdded: {
				conversation_id: CONVO_ID,
				peer_did: PEER_DID,
				device_id: 'current-worker-4-device'
			}
		});
		assert.equal(received.length, 1);
		assert.equal(get(securityAlerts).noticesByConversation.get(CONVO_ID)?.length, 1);

		// Terminating worker 4 drops any subsequent callback from worker 4.
		__setWorkerFactoryForTests(null);
		assert.equal(worker4.terminated, true);
		worker4.observer!({
			PeerDeviceAdded: {
				conversation_id: CONVO_ID,
				peer_did: PEER_DID,
				device_id: 'after-termination-device'
			}
		});
		assert.equal(received.length, 1);

		unlisten();
	});

	it('reuses full and partial snapshots in securityAlerts.refreshDevicesAndWitness without redundant worker calls', async () => {
		let currentDeviceCalls = 0;
		let listDevicesCalls = 0;
		let witnessCalls = 0;

		const anomalyReport: WitnessCrossCheckReportView = {
			witness_available: true,
			anomalies_detected: true,
			missing_from_pds_devices: ['missing-dev-1'],
			divergent_device_keys: [],
			recorded_anomalies: ['ChatDeviceSplitViewEquivocation']
		};

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				setWitnessEndpoint: async () => true,
				currentDeviceId: async () => {
					currentDeviceCalls += 1;
					return 'dev-current';
				},
				listRegisteredDevices: async () => {
					listDevicesCalls += 1;
					return [
						{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
						{ device_id: 'dev-ghost', device_name: 'Unknown', status: 'pds_only' }
					];
				},
				crossCheckWitness: async () => {
					witnessCalls += 1;
					return anomalyReport;
				}
			};
			return {
				worker: api as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			};
		});

		await setWitnessEndpoint(DID, 'https://witness.example.test/');
		wipeBrowserDeviceId(await accountDidHashHex(DID));

		// 1. Full snapshot makes zero worker RPCs while updating alertDevices and witnessReport.
		await securityAlerts.refreshDevicesAndWitness(DID, {
			currentDeviceId: 'dev-current',
			devices: [
				{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
				{ device_id: 'dev-pending', device_name: 'New Phone', status: 'pending_approval' }
			],
			witnessReport: anomalyReport
		});

		assert.equal(currentDeviceCalls, 0);
		assert.equal(listDevicesCalls, 0);
		assert.equal(witnessCalls, 0);
		const fullSnap = get(securityAlerts);
		assert.equal(fullSnap.accountDid, DID);
		assert.deepEqual(
			fullSnap.alertDevices.map((d) => d.deviceId),
			['dev-pending']
		);
		assert.deepEqual(fullSnap.witnessReport, anomalyReport);

		// 2. Partial snapshot from DevicesSettingsTab ({ currentDeviceId, devices }) skips device RPCs
		//    but still triggers crossCheckWitness.
		await securityAlerts.refreshDevicesAndWitness(DID, {
			currentDeviceId: 'dev-current',
			devices: [
				{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
				{ device_id: 'dev-unrecognized', device_name: 'Mystery', status: 'pds_only' }
			]
		});

		assert.equal(currentDeviceCalls, 0);
		assert.equal(listDevicesCalls, 0);
		assert.equal(witnessCalls, 1);
		const partialSnap = get(securityAlerts);
		assert.deepEqual(
			partialSnap.alertDevices.map((d) => d.deviceId),
			['dev-unrecognized']
		);
		assert.deepEqual(partialSnap.witnessReport, anomalyReport);

		// 3. Witness-only snapshot ({ witnessReport }) skips crossCheckWitness and fetches device RPCs.
		await securityAlerts.refreshDevicesAndWitness(DID, {
			witnessReport: {
				witness_available: true,
				anomalies_detected: false,
				missing_from_pds_devices: [],
				divergent_device_keys: [],
				recorded_anomalies: []
			}
		});

		assert.equal(currentDeviceCalls, 1);
		assert.equal(listDevicesCalls, 1);
		assert.equal(witnessCalls, 1);
		const witnessOnlySnap = get(securityAlerts);
		assert.deepEqual(
			witnessOnlySnap.alertDevices.map((d) => d.deviceId),
			['dev-ghost']
		);
		assert.equal(witnessOnlySnap.witnessReport, null);
	});

	it('coalesces concurrent securityAlerts.refreshDevicesAndWitness calls per DID and isolates RPC rejections', async () => {
		const OTHER_DID = 'did:plc:wasmsecurity0002';

		const callCounts = {
			currentDeviceId: 0,
			listRegisteredDevices: 0,
			crossCheckWitness: 0
		};
		let failListDevices = false;
		let failWitness = false;
		let releaseDeviceGate!: () => void;
		let deviceGateEntered!: () => void;
		const deviceGateEnteredPromise = new Promise<void>((resolve) => {
			deviceGateEntered = resolve;
		});
		const deviceGate = new Promise<void>((resolve) => {
			releaseDeviceGate = resolve;
		});
		let blockFirstListCall = true;

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				setWitnessEndpoint: async () => true,
				currentDeviceId: async () => {
					callCounts.currentDeviceId += 1;
					return 'dev-current';
				},
				listRegisteredDevices: async () => {
					callCounts.listRegisteredDevices += 1;
					if (blockFirstListCall) {
						blockFirstListCall = false;
						deviceGateEntered();
						await deviceGate;
					}
					if (failListDevices) throw new Error('devices offline');
					return [
						{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
						{ device_id: 'dev-alert', device_name: 'Ghost', status: 'pds_only' }
					];
				},
				crossCheckWitness: async () => {
					callCounts.crossCheckWitness += 1;
					if (failWitness) throw new Error('witness offline');
					return {
						witness_available: true,
						anomalies_detected: true,
						missing_from_pds_devices: ['missing-1'],
						divergent_device_keys: [],
						recorded_anomalies: ['SplitView']
					};
				}
			};
			return {
				worker: api as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			};
		});

		await setWitnessEndpoint(DID, 'https://witness.example.test/');
		wipeBrowserDeviceId(await accountDidHashHex(DID));

		// Concurrent calls for the same DID share a single in-flight promise.
		const p1 = securityAlerts.refreshDevicesAndWitness(DID);
		const p2 = securityAlerts.refreshDevicesAndWitness(`  ${DID}  `);
		assert.equal(
			p1,
			p2,
			'concurrent calls for the same DID must return the same in-flight promise'
		);

		// A concurrent call for a distinct DID does not share the in-flight promise.
		const pOther = securityAlerts.refreshDevicesAndWitness(OTHER_DID, {
			currentDeviceId: 'other-dev',
			devices: [],
			witnessReport: null
		});
		assert.notEqual(p1, pOther, 'distinct DIDs must not share an in-flight refresh promise');

		await deviceGateEnteredPromise;
		releaseDeviceGate();
		await Promise.all([p1, p2, pOther]);
		assert.equal(callCounts.currentDeviceId, 1);
		assert.equal(callCounts.listRegisteredDevices, 1);
		assert.equal(callCounts.crossCheckWitness, 1);

		// After completion, a new refresh starts fresh; individual RPC rejections fall back safely.
		failListDevices = true;
		await securityAlerts.refreshDevicesAndWitness(DID);

		assert.equal(callCounts.currentDeviceId, 2);
		assert.equal(callCounts.listRegisteredDevices, 2);
		const afterDeviceFail = get(securityAlerts);
		assert.deepEqual(afterDeviceFail.alertDevices, []);
		assert.equal(afterDeviceFail.witnessReport?.anomalies_detected, true);

		failListDevices = false;
		failWitness = true;
		await securityAlerts.refreshDevicesAndWitness(DID);

		const afterWitnessFail = get(securityAlerts);
		assert.deepEqual(
			afterWitnessFail.alertDevices.map((d) => d.deviceId),
			['dev-alert']
		);
		assert.equal(afterWitnessFail.witnessReport, null);
	});

	it('preserves newer overlapping snapshots, coalesces partial reads without duplicates, guards late completions, and respects reset()', async () => {
		const OTHER_DID = 'did:plc:wasmsecurity0003';
		const anomalyReport: WitnessCrossCheckReportView = {
			witness_available: true,
			anomalies_detected: true,
			missing_from_pds_devices: ['missing-overlap-1'],
			divergent_device_keys: [],
			recorded_anomalies: ['ChatDeviceSplitViewEquivocation']
		};
		const cleanReport: WitnessCrossCheckReportView = {
			witness_available: true,
			anomalies_detected: false,
			missing_from_pds_devices: [],
			divergent_device_keys: [],
			recorded_anomalies: []
		};

		function createDeferred<T>() {
			let resolve!: (value: T) => void;
			const promise = new Promise<T>((res) => {
				resolve = res;
			});
			return { promise, resolve };
		}

		const callCounts = {
			currentDeviceId: 0,
			listRegisteredDevices: 0,
			crossCheckWitness: 0
		};

		let nextDevicesGate: ReturnType<
			typeof createDeferred<Array<{ device_id: string; device_name: string; status: string }>>
		> | null = null;
		let nextWitnessGate: ReturnType<typeof createDeferred<WitnessCrossCheckReportView>> | null =
			null;
		let onCurrentDeviceEntered: (() => void) | null = null;
		let onDevicesEntered: (() => void) | null = null;
		let onWitnessEntered: (() => void) | null = null;

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				setWitnessEndpoint: async () => true,
				currentDeviceId: async () => {
					callCounts.currentDeviceId += 1;
					onCurrentDeviceEntered?.();
					onCurrentDeviceEntered = null;
					return 'dev-current';
				},
				listRegisteredDevices: async () => {
					callCounts.listRegisteredDevices += 1;
					if (nextDevicesGate) {
						const gate = nextDevicesGate;
						nextDevicesGate = null;
						onDevicesEntered?.();
						onDevicesEntered = null;
						return gate.promise;
					}
					return [{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' }];
				},
				crossCheckWitness: async () => {
					callCounts.crossCheckWitness += 1;
					if (nextWitnessGate) {
						const gate = nextWitnessGate;
						nextWitnessGate = null;
						onWitnessEntered?.();
						onWitnessEntered = null;
						return gate.promise;
					}
					return cleanReport;
				}
			};
			return {
				worker: api as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			};
		});

		await setWitnessEndpoint(DID, 'https://witness.example.test/');
		wipeBrowserDeviceId(await accountDidHashHex(DID));

		// 1. Overlapping full snapshots for the same DID: the newer snapshot must win
		//    and zero worker RPCs should be invoked.
		const pEmpty = securityAlerts.refreshDevicesAndWitness(DID, {
			currentDeviceId: 'dev-current',
			devices: [],
			witnessReport: null
		});
		const pNewer = securityAlerts.refreshDevicesAndWitness(DID, {
			currentDeviceId: 'dev-current',
			devices: [
				{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
				{ device_id: 'dev-pds-only', device_name: 'Unknown PDS', status: 'pds_only' }
			],
			witnessReport: anomalyReport
		});
		assert.notEqual(
			pEmpty,
			pNewer,
			'a newer snapshot must not be dropped by reusing an earlier snapshot promise'
		);

		await Promise.all([pEmpty, pNewer]);
		assert.equal(callCounts.currentDeviceId, 0);
		assert.equal(callCounts.listRegisteredDevices, 0);
		assert.equal(callCounts.crossCheckWitness, 0);
		const afterFullOverlap = get(securityAlerts);
		assert.equal(afterFullOverlap.accountDid, DID);
		assert.deepEqual(
			afterFullOverlap.alertDevices.map((d) => d.deviceId),
			['dev-pds-only']
		);
		assert.deepEqual(afterFullOverlap.witnessReport, anomalyReport);

		// 2. In-flight read overlapped by a duplicate read-only call and a partial snapshot:
		//    - duplicate read-only call shares the in-flight promise
		//    - partial snapshot ({ currentDeviceId, devices }) preserves newer devices and
		//      coalesces onto the in-flight witness RPC without firing duplicate requests
		//    - late completion of the older device read must not overwrite the newer devices
		const devicesGate =
			createDeferred<Array<{ device_id: string; device_name: string; status: string }>>();
		const witnessGate = createDeferred<WitnessCrossCheckReportView>();
		const currentDeviceEntered = createDeferred<void>();
		const devicesEntered = createDeferred<void>();
		const witnessEntered = createDeferred<void>();
		nextDevicesGate = devicesGate;
		nextWitnessGate = witnessGate;
		onCurrentDeviceEntered = () => currentDeviceEntered.resolve();
		onDevicesEntered = () => devicesEntered.resolve();
		onWitnessEntered = () => witnessEntered.resolve();

		const pRead1 = securityAlerts.refreshDevicesAndWitness(DID);
		const pRead2 = securityAlerts.refreshDevicesAndWitness(` ${DID} `);
		assert.equal(pRead1, pRead2, 'duplicate read-only calls must coalesce to one promise');

		await Promise.all([
			currentDeviceEntered.promise,
			devicesEntered.promise,
			witnessEntered.promise
		]);

		const pPartialDevices = securityAlerts.refreshDevicesAndWitness(DID, {
			currentDeviceId: 'dev-current',
			devices: [
				{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
				{ device_id: 'dev-partial-pds', device_name: 'Partial PDS', status: 'pds_only' }
			]
		});
		assert.notEqual(pPartialDevices, pRead1);

		// Distinct account refresh stays isolated while DID is in-flight.
		const pOtherDid = securityAlerts.refreshDevicesAndWitness(OTHER_DID, {
			currentDeviceId: 'other-current',
			devices: [],
			witnessReport: null
		});
		assert.notEqual(pOtherDid, pPartialDevices);
		await pOtherDid;

		// Release witness first so the partial snapshot settles before the stale device read.
		witnessGate.resolve(anomalyReport);
		await pPartialDevices;

		assert.equal(callCounts.currentDeviceId, 1);
		assert.equal(callCounts.listRegisteredDevices, 1);
		assert.equal(callCounts.crossCheckWitness, 1);
		const afterPartial = get(securityAlerts);
		assert.equal(afterPartial.accountDid, DID);
		assert.deepEqual(
			afterPartial.alertDevices.map((d) => d.deviceId),
			['dev-partial-pds']
		);
		assert.deepEqual(afterPartial.witnessReport, anomalyReport);

		// Now resolve the older stale device read with an empty list; it must not clobber the store.
		devicesGate.resolve([]);
		await Promise.all([pRead1, pRead2]);
		const afterLateDevices = get(securityAlerts);
		assert.deepEqual(
			afterLateDevices.alertDevices.map((d) => d.deviceId),
			['dev-partial-pds']
		);
		assert.deepEqual(afterLateDevices.witnessReport, anomalyReport);

		// 3. Complementary partial snapshots overlapping:
		//    { currentDeviceId, devices } followed by { witnessReport } preserves both fields
		//    without extra RPCs and ignores the late witness RPC completion.
		const staleWitnessGate = createDeferred<WitnessCrossCheckReportView>();
		const staleWitnessEntered = createDeferred<void>();
		nextWitnessGate = staleWitnessGate;
		onWitnessEntered = () => staleWitnessEntered.resolve();

		const pPartial1 = securityAlerts.refreshDevicesAndWitness(DID, {
			currentDeviceId: 'dev-current',
			devices: [
				{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
				{ device_id: 'dev-complementary', device_name: 'Complementary', status: 'pds_only' }
			]
		});
		await staleWitnessEntered.promise;

		const pPartial2 = securityAlerts.refreshDevicesAndWitness(DID, {
			witnessReport: anomalyReport
		});
		await pPartial2;

		assert.equal(callCounts.currentDeviceId, 1);
		assert.equal(callCounts.listRegisteredDevices, 1);
		assert.equal(callCounts.crossCheckWitness, 2);
		const afterComplementary = get(securityAlerts);
		assert.deepEqual(
			afterComplementary.alertDevices.map((d) => d.deviceId),
			['dev-complementary']
		);
		assert.deepEqual(afterComplementary.witnessReport, anomalyReport);

		staleWitnessGate.resolve(cleanReport);
		await pPartial1;
		const afterLateWitness = get(securityAlerts);
		assert.deepEqual(
			afterLateWitness.alertDevices.map((d) => d.deviceId),
			['dev-complementary']
		);
		assert.deepEqual(afterLateWitness.witnessReport, anomalyReport);

		// 4. reset() during an in-flight read drops the late completion cleanly and
		//    does not leak pre-reset state into subsequent reads.
		const resetDevicesGate =
			createDeferred<Array<{ device_id: string; device_name: string; status: string }>>();
		const resetDevicesEntered = createDeferred<void>();
		nextDevicesGate = resetDevicesGate;
		onDevicesEntered = () => resetDevicesEntered.resolve();

		const pBeforeReset = securityAlerts.refreshDevicesAndWitness(DID);
		await resetDevicesEntered.promise;

		securityAlerts.reset();
		const immediatelyAfterReset = get(securityAlerts);
		assert.equal(immediatelyAfterReset.accountDid, null);
		assert.deepEqual(immediatelyAfterReset.alertDevices, []);
		assert.equal(immediatelyAfterReset.witnessReport, null);

		resetDevicesGate.resolve([
			{ device_id: 'dev-current', device_name: 'This Mac', status: 'active' },
			{ device_id: 'dev-stale-after-reset', device_name: 'Stale', status: 'pds_only' }
		]);
		await pBeforeReset;

		const afterLateResetCompletion = get(securityAlerts);
		assert.equal(afterLateResetCompletion.accountDid, null);
		assert.deepEqual(afterLateResetCompletion.alertDevices, []);
		assert.equal(afterLateResetCompletion.witnessReport, null);
		assert.equal(afterLateResetCompletion.lastCheckedAt, null);
	});
});
