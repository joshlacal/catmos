import type { Message } from './tauri.ts';
import { tryNormalizeAccountDid } from './did.ts';
import { formatDayDivider } from './utils/time.ts';

export type ClusterPosition = 'single' | 'first' | 'middle' | 'last';

export interface RenderedMessageRow {
	message: Message;
	clusterPosition: ClusterPosition;
	startsNewGroup: boolean;
	showDayDivider: boolean;
	dayLabel: string;
	showUnreadDivider: boolean;
	deferRendering: boolean;
}

const CLUSTER_GAP_MS = 5 * 60 * 1000;
const MAX_CLUSTER_SIZE = 5;
const DEFAULT_ABOVE_THE_FOLD = 25;

interface ParsedTimeMeta {
	ms: number;
	dayKey: number;
	valid: boolean;
}

const timeMetaCache = new Map<string, ParsedTimeMeta>();
const senderDidCache = new Map<string, string>();

function getTimeMeta(iso: string | undefined | null): ParsedTimeMeta {
	if (!iso) return { ms: NaN, dayKey: -1, valid: false };
	const cached = timeMetaCache.get(iso);
	if (cached) return cached;
	const d = new Date(iso);
	const ms = d.getTime();
	const meta: ParsedTimeMeta = Number.isNaN(ms)
		? { ms: NaN, dayKey: -1, valid: false }
		: {
				ms,
				dayKey: d.getFullYear() * 10000 + (d.getMonth() + 1) * 100 + d.getDate(),
				valid: true
			};
	if (timeMetaCache.size >= 4096) timeMetaCache.clear();
	timeMetaCache.set(iso, meta);
	return meta;
}

function getNormalizedSender(rawDid: string | undefined | null): string {
	if (!rawDid) return '';
	const cached = senderDidCache.get(rawDid);
	if (cached !== undefined) return cached;
	const norm = tryNormalizeAccountDid(rawDid);
	if (senderDidCache.size >= 2048) senderDidCache.clear();
	senderDidCache.set(rawDid, norm);
	return norm;
}

function isSystemMsg(msg: Message): boolean {
	return msg.messageType === 'system' || msg.messageType === 'event';
}

export function computeRenderedRows(
	list: Message[],
	unreadDividerMessageId: string | null = null,
	aboveTheFoldCount = DEFAULT_ABOVE_THE_FOLD
): RenderedMessageRow[] {
	const total = list.length;
	if (total === 0) return [];

	const metas = new Array<ParsedTimeMeta>(total);
	const senders = new Array<string>(total);
	for (let i = 0; i < total; i += 1) {
		const msg = list[i];
		metas[i] = getTimeMeta(msg.timestamp);
		senders[i] = isSystemMsg(msg) ? '' : getNormalizedSender(msg.senderDid);
	}

	const positionByIndex = new Array<ClusterPosition>(total).fill('single');
	const groupStartByIndex = new Array<boolean>(total).fill(false);

	let clusterStart = 0;
	let clusterLen = 1;

	const finalizeCluster = (start: number, len: number) => {
		groupStartByIndex[start] = true;
		if (len > 1) {
			positionByIndex[start] = 'first';
			const end = start + len - 1;
			for (let k = start + 1; k < end; k += 1) {
				positionByIndex[k] = 'middle';
			}
			positionByIndex[end] = 'last';
		}
	};

	for (let i = 1; i < total; i += 1) {
		const prevIdx = i - 1;
		const prevMsg = list[prevIdx];
		const msg = list[i];
		const prevMeta = metas[prevIdx];
		const curMeta = metas[i];
		const canCluster =
			clusterLen < MAX_CLUSTER_SIZE &&
			senders[prevIdx] !== '' &&
			senders[prevIdx] === senders[i] &&
			!isSystemMsg(prevMsg) &&
			!isSystemMsg(msg) &&
			prevMeta.valid &&
			curMeta.valid &&
			prevMeta.dayKey === curMeta.dayKey &&
			msg.id !== unreadDividerMessageId &&
			Math.abs(curMeta.ms - prevMeta.ms) <= CLUSTER_GAP_MS;

		if (canCluster) {
			clusterLen += 1;
		} else {
			finalizeCluster(clusterStart, clusterLen);
			clusterStart = i;
			clusterLen = 1;
		}
	}
	finalizeCluster(clusterStart, clusterLen);

	const deferCutoff = total - aboveTheFoldCount;
	const out = new Array<RenderedMessageRow>(total);
	for (let i = 0; i < total; i += 1) {
		const msg = list[i];
		const curMeta = metas[i];
		const showDayDivider =
			i === 0 || !curMeta.valid || !metas[i - 1].valid || metas[i - 1].dayKey !== curMeta.dayKey;
		out[i] = {
			message: msg,
			clusterPosition: positionByIndex[i],
			startsNewGroup: i > 0 && groupStartByIndex[i],
			showDayDivider,
			dayLabel: showDayDivider ? formatDayDivider(msg.timestamp) : '',
			showUnreadDivider: unreadDividerMessageId === msg.id,
			deferRendering: i < deferCutoff
		};
	}
	return out;
}
