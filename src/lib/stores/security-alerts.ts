import { writable } from 'svelte/store';
import {
	getSecurityAlertDevices,
	normalizeLabyrinthDeviceList,
	type LabyrinthDeviceEntryView,
	type LabyrinthDeviceLifecycleState
} from '#lib/labyrinth-ui.ts';
import {
	crossCheckWitness,
	getCurrentLabyrinthDeviceId,
	listRegisteredLabyrinthDevices,
	type LabyrinthDeviceMetadataView,
	type WitnessCrossCheckReportView
} from '#lib/wasm.ts';

export interface SecurityAlertsRefreshSnapshot {
	currentDeviceId?: string | null;
	devices?: readonly LabyrinthDeviceMetadataView[];
	witnessReport?: WitnessCrossCheckReportView | null;
}

export type PeerSecurityNoticeKind =
	'peer_device_added' | 'peer_key_changed' | 'unexpected_own_leaf' | 'witness_anomaly';

export interface PeerSecurityNotice {
	id: string;
	kind: PeerSecurityNoticeKind;
	conversationId?: string;
	peerDid?: string;
	deviceId?: string;
	message: string;
	timestamp: string;
	needsRepin?: boolean;
}

export interface PlatformSecurityEventPayload {
	UnrecognizedOwnDeviceDetected?: { device_id: string; status: string };
	UnexpectedOwnLeafAdded?: { conversation_id: string; device_id: string };
	PeerDeviceAdded?: { conversation_id: string; peer_did: string; device_id: string };
	PeerIdentityKeyChanged?: { peer_did: string };
}

export interface SecurityAlertsState {
	accountDid: string | null;
	/** Non-current devices that are unrecognized, `pds_only`, or `pending_approval`. */
	alertDevices: LabyrinthDeviceEntryView[];
	/** Latest witness cross-check report when anomalies were detected (`P0 S4` / `Y-6`). */
	witnessReport: WitnessCrossCheckReportView | null;
	/** Non-blocking inline notices keyed by conversation ID. */
	noticesByConversation: Map<string, PeerSecurityNotice[]>;
	/** Peer DIDs whose `#atproto` signing key or Partridge chain changed (non-blocking repin). */
	peerKeyChangedDids: Set<string>;
	lastCheckedAt: string | null;
}

function createInitialState(): SecurityAlertsState {
	return {
		accountDid: null,
		alertDevices: [],
		witnessReport: null,
		noticesByConversation: new Map(),
		peerKeyChangedDids: new Set(),
		lastCheckedAt: null
	};
}

let noticeSeq = 0;
function nextNoticeId(prefix: string): string {
	noticeSeq += 1;
	return `${prefix}:${Date.now()}:${noticeSeq}`;
}

interface InFlightDidState {
	generation: number;
	latestPromise: Promise<void> | null;
	suppliedSnapshot: SecurityAlertsRefreshSnapshot;
	inFlightCurrentDeviceId: Promise<string | null> | null;
	inFlightDevices: Promise<readonly LabyrinthDeviceMetadataView[]> | null;
	inFlightWitnessReport: Promise<WitnessCrossCheckReportView | null> | null;
}

function createSecurityAlertsStore() {
	const { subscribe, set, update } = writable<SecurityAlertsState>(createInitialState());
	const inFlightByDid = new Map<string, InFlightDidState>();
	let resetEpoch = 0;

	function appendConversationNotice(
		state: SecurityAlertsState,
		conversationId: string,
		notice: PeerSecurityNotice
	): Map<string, PeerSecurityNotice[]> {
		const next = new Map(state.noticesByConversation);
		const existing = next.get(conversationId) ?? [];
		// Avoid duplicating identical recent notices for the same device/peer.
		const duplicate = existing.some(
			(item) =>
				item.kind === notice.kind &&
				item.peerDid === notice.peerDid &&
				item.deviceId === notice.deviceId
		);
		if (duplicate) return state.noticesByConversation;
		next.set(conversationId, [...existing.slice(-19), notice]);
		return next;
	}

	return {
		subscribe,

		refreshDevicesAndWitness(did: string, snapshot?: SecurityAlertsRefreshSnapshot): Promise<void> {
			const cleanDid = did.trim();
			if (!cleanDid) return Promise.resolve();

			const hasCurrentDeviceId = snapshot !== undefined && snapshot.currentDeviceId !== undefined;
			const hasDevices = snapshot !== undefined && snapshot.devices !== undefined;
			const hasWitnessReport = snapshot !== undefined && snapshot.witnessReport !== undefined;
			const hasAnySnapshotField = hasCurrentDeviceId || hasDevices || hasWitnessReport;

			let entry = inFlightByDid.get(cleanDid);
			if (entry && !hasAnySnapshotField && entry.latestPromise) {
				return entry.latestPromise;
			}

			if (!entry) {
				entry = {
					generation: 0,
					latestPromise: null,
					suppliedSnapshot: {},
					inFlightCurrentDeviceId: null,
					inFlightDevices: null,
					inFlightWitnessReport: null
				};
				inFlightByDid.set(cleanDid, entry);
			}

			const currentEntry = entry;
			const epoch = resetEpoch;
			currentEntry.generation += 1;
			const myGeneration = currentEntry.generation;

			if (hasCurrentDeviceId) {
				currentEntry.suppliedSnapshot.currentDeviceId = snapshot.currentDeviceId;
			}
			if (hasDevices) {
				currentEntry.suppliedSnapshot.devices = snapshot.devices;
			}
			if (hasWitnessReport) {
				currentEntry.suppliedSnapshot.witnessReport = snapshot.witnessReport;
			}

			const currentIdPromise =
				currentEntry.suppliedSnapshot.currentDeviceId !== undefined
					? Promise.resolve(currentEntry.suppliedSnapshot.currentDeviceId ?? null)
					: (currentEntry.inFlightCurrentDeviceId ??= getCurrentLabyrinthDeviceId(cleanDid).catch(
							() => null
						));

			const devicesPromise =
				currentEntry.suppliedSnapshot.devices !== undefined
					? Promise.resolve(currentEntry.suppliedSnapshot.devices)
					: (currentEntry.inFlightDevices ??= listRegisteredLabyrinthDevices(cleanDid).catch(
							() => []
						));

			const witnessPromise =
				currentEntry.suppliedSnapshot.witnessReport !== undefined
					? Promise.resolve(currentEntry.suppliedSnapshot.witnessReport ?? null)
					: (currentEntry.inFlightWitnessReport ??= crossCheckWitness(cleanDid).catch(() => null));

			const promise: Promise<void> = (async () => {
				try {
					const [currentId, rawDevices, witnessReport] = await Promise.all([
						currentIdPromise,
						devicesPromise,
						witnessPromise
					]);
					if (
						epoch !== resetEpoch ||
						inFlightByDid.get(cleanDid) !== currentEntry ||
						currentEntry.generation !== myGeneration
					) {
						return;
					}
					const normalized = normalizeLabyrinthDeviceList({ devices: rawDevices }, currentId);
					const alertDevices = getSecurityAlertDevices(normalized);
					update((state) => ({
						...state,
						accountDid: cleanDid,
						alertDevices,
						witnessReport:
							witnessReport && witnessReport.witness_available && witnessReport.anomalies_detected
								? witnessReport
								: null,
						lastCheckedAt: new Date().toISOString()
					}));
				} catch {
					// Keep last known alerts if refresh fails offline.
				} finally {
					if (
						epoch === resetEpoch &&
						inFlightByDid.get(cleanDid) === currentEntry &&
						currentEntry.generation === myGeneration
					) {
						inFlightByDid.delete(cleanDid);
					}
				}
			})();

			currentEntry.latestPromise = promise;
			return promise;
		},

		applyPlatformChangeEvent(
			event: PlatformSecurityEventPayload | string | null | undefined,
			activeDid?: string | null
		): void {
			if (!event || typeof event !== 'object') return;
			const now = new Date().toISOString();

			if (event.UnrecognizedOwnDeviceDetected) {
				const { device_id: deviceId, status } = event.UnrecognizedOwnDeviceDetected;
				const normalizedStatus: LabyrinthDeviceLifecycleState =
					status === 'pds_only'
						? 'pds_only'
						: status === 'ds_unavailable'
							? 'ds_unavailable'
							: status === 'pending_approval'
								? 'pending_approval'
								: 'active';
				update((state) => {
					const exists = state.alertDevices.some(
						(d) => d.deviceId.toLowerCase() === deviceId.toLowerCase()
					);
					const alertDevices = exists
						? state.alertDevices
						: [
								{
									deviceId,
									deviceName:
										normalizedStatus === 'pds_only'
											? 'Unrecognized PDS device'
											: 'Unrecognized device',
									isCurrent: false,
									status: normalizedStatus,
									unrecognized: true,
									verificationTier: null,
									lastActiveAt: now,
									dormantAt: null
								},
								...state.alertDevices
							];
					return { ...state, alertDevices };
				});
				if (activeDid) {
					void this.refreshDevicesAndWitness(activeDid);
				}
			}

			if (event.UnexpectedOwnLeafAdded) {
				const { conversation_id: conversationId, device_id: deviceId } =
					event.UnexpectedOwnLeafAdded;
				update((state) => {
					const notice: PeerSecurityNotice = {
						id: nextNoticeId('own-leaf'),
						kind: 'unexpected_own_leaf',
						conversationId,
						deviceId,
						message: `An unrecognized device on your account (${deviceId.slice(0, 8)}…) joined this conversation. Review and revoke it if you don't recognize it.`,
						timestamp: now
					};
					const exists = state.alertDevices.some(
						(d) => d.deviceId.toLowerCase() === deviceId.toLowerCase()
					);
					const alertDevices = exists
						? state.alertDevices
						: [
								{
									deviceId,
									deviceName: 'Unrecognized device in chat',
									isCurrent: false,
									status: 'active' as const,
									unrecognized: true,
									verificationTier: null,
									lastActiveAt: now,
									dormantAt: null
								},
								...state.alertDevices
							];
					return {
						...state,
						alertDevices,
						noticesByConversation: appendConversationNotice(state, conversationId, notice)
					};
				});
				if (activeDid) {
					void this.refreshDevicesAndWitness(activeDid);
				}
			}

			if (event.PeerDeviceAdded) {
				const {
					conversation_id: conversationId,
					peer_did: peerDid,
					device_id: deviceId
				} = event.PeerDeviceAdded;
				update((state) => ({
					...state,
					noticesByConversation: appendConversationNotice(state, conversationId, {
						id: nextNoticeId('peer-device'),
						kind: 'peer_device_added',
						conversationId,
						peerDid,
						deviceId,
						message: 'added a new device.',
						timestamp: now
					})
				}));
			}

			if (event.PeerIdentityKeyChanged) {
				const { peer_did: peerDid } = event.PeerIdentityKeyChanged;
				update((state) => {
					const nextPeers = new Set(state.peerKeyChangedDids);
					nextPeers.add(peerDid);
					return {
						...state,
						peerKeyChangedDids: nextPeers
					};
				});
			}
		},

		recordDeviceRemoved(deviceId: string): void {
			const lower = deviceId.trim().toLowerCase();
			update((state) => ({
				...state,
				alertDevices: state.alertDevices.filter((d) => d.deviceId.toLowerCase() !== lower)
			}));
		},

		clearPeerRepin(peerDid: string): void {
			const clean = peerDid.trim();
			update((state) => {
				if (!state.peerKeyChangedDids.has(clean)) return state;
				const next = new Set(state.peerKeyChangedDids);
				next.delete(clean);
				return { ...state, peerKeyChangedDids: next };
			});
		},

		dismissPeerNotice(conversationId: string, noticeId: string): void {
			update((state) => {
				const existing = state.noticesByConversation.get(conversationId);
				if (!existing) return state;
				const filtered = existing.filter((n) => n.id !== noticeId);
				const next = new Map(state.noticesByConversation);
				if (filtered.length > 0) next.set(conversationId, filtered);
				else next.delete(conversationId);
				return { ...state, noticesByConversation: next };
			});
		},

		/** Set alerts directly (used by tests and demo harness). */
		setSnapshot(partial: Partial<SecurityAlertsState>): void {
			update((state) => ({ ...state, ...partial }));
		},

		reset(): void {
			resetEpoch += 1;
			inFlightByDid.clear();
			set(createInitialState());
		}
	};
}

export const securityAlerts = createSecurityAlertsStore();
