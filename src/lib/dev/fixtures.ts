/**
 * Deterministic offline-safe fixtures for Catmos DEV preview & verification.
 *
 * Uses zero external network URLs (all avatars and images are inline SVG data
 * URLs; the voice note is a synthesized PCM WAV buffer) and zero em-dashes.
 * Imported ONLY behind `if (import.meta.env.DEV)` so Rollup eliminates 100%
 * of this file from production builds.
 */

import type {
	AuthState,
	Conversation,
	DevTransport,
	GroupMember,
	GroupMetadataView,
	Message,
	OptInStatus,
	ProfileView,
	QuarantineState,
	SearchHit,
	SearchResult
} from '$lib/wasm';
import { emitDevEvent } from '$lib/wasm';

// ---------------------------------------------------------------------------
// Inline SVG data URLs (zero external network fetches)
// ---------------------------------------------------------------------------

function svgDataUrl(svg: string): string {
	return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg.trim())}`;
}

function makeAvatarSvg(initials: string, bgStart: string, bgEnd: string): string {
	return svgDataUrl(`
		<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96" width="96" height="96">
			<defs>
				<linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%">
					<stop offset="0%" stop-color="${bgStart}" />
					<stop offset="100%" stop-color="${bgEnd}" />
				</linearGradient>
			</defs>
			<rect width="96" height="96" rx="48" fill="url(#g)" />
			<text x="48" y="56" text-anchor="middle" fill="#FFFFFF" font-family="system-ui, -apple-system, sans-serif" font-size="34" font-weight="700">${initials}</text>
		</svg>
	`);
}

function makeGroupAvatarSvg(label: string, bgStart: string, bgEnd: string): string {
	return svgDataUrl(`
		<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96" width="96" height="96">
			<defs>
				<linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%">
					<stop offset="0%" stop-color="${bgStart}" />
					<stop offset="100%" stop-color="${bgEnd}" />
				</linearGradient>
			</defs>
			<rect width="96" height="96" rx="24" fill="url(#g)" />
			<text x="48" y="56" text-anchor="middle" fill="#FFFFFF" font-family="system-ui, -apple-system, sans-serif" font-size="30" font-weight="700">${label}</text>
		</svg>
	`);
}

export const DEMO_DIAGRAM_IMAGE_URL = svgDataUrl(`
	<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360" width="640" height="360">
		<rect width="640" height="360" rx="18" fill="#16181F" />
		<rect x="24" y="24" width="592" height="312" rx="14" fill="#1D1F26" stroke="#313542" stroke-width="2" />
		<text x="48" y="64" fill="#E6E6EC" font-family="system-ui, sans-serif" font-size="20" font-weight="700">MLS Epoch Sync Pipeline</text>
		<text x="48" y="88" fill="#A8A8B0" font-family="system-ui, sans-serif" font-size="13">Device verification and encrypted metadata commit flow</text>
		<rect x="48" y="128" width="152" height="84" rx="12" fill="#005EFF" />
		<text x="124" y="164" text-anchor="middle" fill="#FFFFFF" font-family="system-ui, sans-serif" font-size="15" font-weight="700">Client Device</text>
		<text x="124" y="186" text-anchor="middle" fill="#DCE8FF" font-family="system-ui, sans-serif" font-size="12">OpenMLS + OPFS</text>
		<path d="M206 170 L246 170" stroke="#5192FF" stroke-width="3" stroke-linecap="round" />
		<polygon points="246,164 258,170 246,176" fill="#5192FF" />
		<rect x="262" y="128" width="152" height="84" rx="12" fill="#2A2D36" stroke="#5192FF" stroke-width="2" />
		<text x="338" y="164" text-anchor="middle" fill="#E6E6EC" font-family="system-ui, sans-serif" font-size="15" font-weight="700">Sequencer</text>
		<text x="338" y="186" text-anchor="middle" fill="#A8A8B0" font-family="system-ui, sans-serif" font-size="12">Ordered epoch log</text>
		<path d="M420 170 L460 170" stroke="#34C759" stroke-width="3" stroke-linecap="round" />
		<polygon points="460,164 472,170 460,176" fill="#34C759" />
		<rect x="476" y="128" width="116" height="84" rx="12" fill="#183A26" stroke="#34C759" stroke-width="2" />
		<text x="534" y="164" text-anchor="middle" fill="#E6E6EC" font-family="system-ui, sans-serif" font-size="15" font-weight="700">Peers</text>
		<text x="534" y="186" text-anchor="middle" fill="#8AE4A5" font-family="system-ui, sans-serif" font-size="12">Verified state</text>
		<rect x="48" y="246" width="544" height="58" rx="10" fill="#23252D" />
		<circle cx="74" cy="275" r="8" fill="#34C759" />
		<text x="94" y="280" fill="#E6E6EC" font-family="system-ui, sans-serif" font-size="13" font-weight="600">All 4 active devices converged on epoch 42 with zero framing errors</text>
	</svg>
`);

/**
 * Synthesize a real playable 16-bit PCM WAV clip (gentle two-note harmonic chime)
 * so `<VoicePlayer>` plays audio natively in Chromium without external files.
 */
export function synthesizeDemoWavBytes(durationMs = 2400, sampleRate = 8000): Uint8Array {
	const numSamples = Math.max(1, Math.floor((sampleRate * durationMs) / 1000));
	const dataSize = numSamples * 2;
	const buffer = new ArrayBuffer(44 + dataSize);
	const view = new DataView(buffer);

	const writeAscii = (offset: number, text: string) => {
		for (let i = 0; i < text.length; i += 1) {
			view.setUint8(offset + i, text.charCodeAt(i));
		}
	};

	writeAscii(0, 'RIFF');
	view.setUint32(4, 36 + dataSize, true);
	writeAscii(8, 'WAVE');
	writeAscii(12, 'fmt ');
	view.setUint32(16, 16, true); // PCM chunk size
	view.setUint16(20, 1, true); // PCM format
	view.setUint16(22, 1, true); // Mono
	view.setUint32(24, sampleRate, true);
	view.setUint32(28, sampleRate * 2, true); // Byte rate
	view.setUint16(32, 2, true); // Block align
	view.setUint16(34, 16, true); // Bits per sample
	writeAscii(36, 'data');
	view.setUint32(40, dataSize, true);

	for (let i = 0; i < numSamples; i += 1) {
		const t = i / sampleRate;
		const progress = i / numSamples;
		const envelope = Math.sin(Math.PI * Math.min(1, progress)) * 0.25;
		const freq = progress < 0.5 ? 440 : 554.37;
		const sample = Math.sin(2 * Math.PI * freq * t) * envelope;
		view.setInt16(44 + i * 2, Math.round(sample * 32767), true);
	}

	return new Uint8Array(buffer);
}

// ---------------------------------------------------------------------------
// Actors & Profiles
// ---------------------------------------------------------------------------

export const DEMO_CURRENT_USER: AuthState = {
	did: 'did:plc:alice0001',
	handle: 'alice.bsky.social',
	displayName: 'Alice Mercer',
	avatar: makeAvatarSvg('AM', '#005EFF', '#5192FF')
};

export const DEMO_PROFILES: ProfileView[] = [
	{
		did: 'did:plc:alice0001',
		handle: 'alice.bsky.social',
		displayName: 'Alice Mercer',
		avatar: DEMO_CURRENT_USER.avatar
	},
	{
		did: 'did:plc:maya0002',
		handle: 'maya.catbird.blue',
		displayName: 'Maya Lin',
		avatar: makeAvatarSvg('ML', '#7B4FB5', '#C5A8E5')
	},
	{
		did: 'did:plc:marcus0003',
		handle: 'marcus.dev',
		displayName: 'Marcus Vance',
		avatar: makeAvatarSvg('MV', '#117A78', '#30B0AE')
	},
	{
		did: 'did:plc:priya0004',
		handle: 'priya.bsky.social',
		displayName: 'Priya Patel',
		avatar: makeAvatarSvg('PP', '#B03A6B', '#D66091')
	},
	{
		did: 'did:plc:devon0005',
		handle: 'devon.studio',
		displayName: 'Devon Brooks',
		avatar: makeAvatarSvg('DB', '#B84A14', '#FF955E')
	},
	{
		did: 'did:plc:soren0006',
		handle: 'soren.security',
		displayName: 'Soren Lindqvist',
		avatar: makeAvatarSvg('SL', '#3154A5', '#7490C9')
	},
	{
		did: 'did:plc:tessa0007',
		handle: 'tessa.bsky.social',
		displayName: 'Tessa Okafor',
		avatar: makeAvatarSvg('TO', '#4A48C4', '#9A98EA')
	}
];

export const DEMO_OPT_IN_MAP: Record<string, boolean> = {
	'did:plc:alice0001': true,
	'did:plc:maya0002': true,
	'did:plc:marcus0003': true,
	'did:plc:priya0004': true,
	'did:plc:devon0005': true,
	'did:plc:soren0006': true,
	'did:plc:tessa0007': false
};

// ---------------------------------------------------------------------------
// Timestamp helpers (anchored cleanly around "today" & "yesterday")
// ---------------------------------------------------------------------------

function makeDayTimestamp(daysAgo: number, hours: number, minutes: number): string {
	const d = new Date();
	d.setHours(hours, minutes, 0, 0);
	d.setDate(d.getDate() - daysAgo);
	return d.toISOString();
}

export const DEMO_CONVO_IDS = {
	eng: 'convo-eng',
	design: 'convo-design',
	maya: 'convo-maya',
	marcus: 'convo-marcus',
	releases: 'convo-releases',
	priya: 'convo-priya'
} as const;

export const DEMO_SAVED_DRAFT = {
	convoId: DEMO_CONVO_IDS.marcus,
	text: 'Can we check the key package rotation threshold before Friday?'
};

export const DEMO_PINNED_IDS = [DEMO_CONVO_IDS.eng];
export const DEMO_MUTED_IDS = [DEMO_CONVO_IDS.releases];

export const DEMO_QUARANTINE_STATE: QuarantineState = {
	reasonTag: 'peer_bad_commit',
	sinceMs: Date.now() - 18 * 60 * 1000,
	suspectedDids: ['did:plc:devon0005']
};

export interface DemoFixtureDataset {
	user: AuthState;
	profiles: Map<string, ProfileView>;
	conversations: Conversation[];
	messagesByConvo: Map<string, Message[]>;
	olderMessagesByConvo: Map<string, Message[]>;
	membersByConvo: Map<string, GroupMember[]>;
	metadataByConvo: Map<string, GroupMetadataView>;
	quarantineByConvo: Map<string, QuarantineState>;
	blobs: Map<string, Uint8Array>;
	imageUrls: Map<string, string>;
}

export function createDemoDataset(options?: {
	empty?: boolean;
	quarantineEng?: boolean;
}): DemoFixtureDataset {
	const profilesMap = new Map<string, ProfileView>();
	for (const p of DEMO_PROFILES) {
		profilesMap.set(p.did, { ...p });
	}

	const blobs = new Map<string, Uint8Array>();
	const voiceBytes = synthesizeDemoWavBytes(2400, 8000);
	blobs.set('demo-voice-blob-1', voiceBytes);

	const imageUrls = new Map<string, string>();
	imageUrls.set('demo-img-pipeline', DEMO_DIAGRAM_IMAGE_URL);

	if (options?.empty) {
		return {
			user: { ...DEMO_CURRENT_USER },
			profiles: profilesMap,
			conversations: [],
			messagesByConvo: new Map(),
			olderMessagesByConvo: new Map(),
			membersByConvo: new Map(),
			metadataByConvo: new Map(),
			quarantineByConvo: new Map(),
			blobs,
			imageUrls
		};
	}

	const y1015 = makeDayTimestamp(1, 10, 15);
	const y1016 = makeDayTimestamp(1, 10, 16);
	const y1018 = makeDayTimestamp(1, 10, 18);
	const y1430 = makeDayTimestamp(1, 14, 30);
	const t0905 = makeDayTimestamp(0, 9, 5);
	const t0906 = makeDayTimestamp(0, 9, 6);
	const t0908 = makeDayTimestamp(0, 9, 8);
	const t0912 = makeDayTimestamp(0, 9, 12);
	const t0914 = makeDayTimestamp(0, 9, 14);
	const t0916 = makeDayTimestamp(0, 9, 16);
	const t0919 = makeDayTimestamp(0, 9, 19);
	const t0920 = makeDayTimestamp(0, 9, 20);
	const t0840 = makeDayTimestamp(0, 8, 40);
	const t0815 = makeDayTimestamp(0, 8, 15);
	const d2 = makeDayTimestamp(2, 16, 45);
	const d4 = makeDayTimestamp(4, 11, 20);

	const conversations: Conversation[] = [
		{
			id: DEMO_CONVO_IDS.eng,
			groupId: 'a94f82c10e3b77d419f20c8b55d1a3e7',
			displayName: 'Core Engineering',
			description: 'MLS protocol sync, release readiness, and client architecture',
			members: [
				'did:plc:alice0001',
				'did:plc:maya0002',
				'did:plc:marcus0003',
				'did:plc:devon0005',
				'did:plc:soren0006'
			],
			conversationKind: 'group',
			memberViews: [
				{ did: 'did:plc:alice0001', role: 'admin' },
				{ did: 'did:plc:maya0002', role: 'admin' },
				{ did: 'did:plc:marcus0003', role: 'member' },
				{ did: 'did:plc:devon0005', role: 'member' },
				{ did: 'did:plc:soren0006', role: 'member' }
			],
			lastMessage: 'Updated the epoch diagram for the web worker handoff.',
			lastMessageAt: t0919,
			unreadCount: 2,
			isGroup: true,
			avatarDataUrl: makeGroupAvatarSvg('CE', '#005EFF', '#3154A5')
		},
		{
			id: DEMO_CONVO_IDS.maya,
			groupId: 'b12e44d90c7a88e134f56b92aa10cd33',
			displayName: 'Maya Lin',
			members: ['did:plc:alice0001', 'did:plc:maya0002'],
			conversationKind: 'direct',
			memberViews: [
				{ did: 'did:plc:alice0001', role: 'member' },
				{ did: 'did:plc:maya0002', role: 'member' }
			],
			lastMessage: 'Looks super crisp on Dim and True Black.',
			lastMessageAt: t0912,
			unreadCount: 1,
			isGroup: false
		},
		{
			id: DEMO_CONVO_IDS.design,
			groupId: 'c44a9910e2b15f7c8901d234ef567890',
			displayName: 'Design Review',
			description: 'Catbird token parity across iOS, desktop, and web',
			members: ['did:plc:alice0001', 'did:plc:maya0002', 'did:plc:priya0004', 'did:plc:devon0005'],
			conversationKind: 'group',
			memberViews: [
				{ did: 'did:plc:alice0001', role: 'admin' },
				{ did: 'did:plc:maya0002', role: 'member' },
				{ did: 'did:plc:priya0004', role: 'member' },
				{ did: 'did:plc:devon0005', role: 'member' }
			],
			lastMessage: 'All seven accent palettes clear WCAG AA contrast now.',
			lastMessageAt: t0840,
			unreadCount: 0,
			isGroup: true,
			avatarDataUrl: makeGroupAvatarSvg('DR', '#7B4FB5', '#B03A6B')
		},
		{
			id: DEMO_CONVO_IDS.marcus,
			groupId: 'd88f0021c5a47e9b3102f445aa678901',
			displayName: 'Marcus Vance',
			members: ['did:plc:alice0001', 'did:plc:marcus0003'],
			conversationKind: 'direct',
			memberViews: [
				{ did: 'did:plc:alice0001', role: 'member' },
				{ did: 'did:plc:marcus0003', role: 'member' }
			],
			lastMessage: 'I will merge the SQLCipher checkpoint patch tonight.',
			lastMessageAt: t0815,
			unreadCount: 0,
			isGroup: false
		},
		{
			id: DEMO_CONVO_IDS.releases,
			groupId: 'e19c3340a7d28b5e6601a778bc901234',
			displayName: 'Releases',
			description: 'Automated build and TestFlight release alerts',
			members: ['did:plc:alice0001', 'did:plc:soren0006', 'did:plc:marcus0003'],
			conversationKind: 'group',
			memberViews: [
				{ did: 'did:plc:alice0001', role: 'admin' },
				{ did: 'did:plc:soren0006', role: 'admin' },
				{ did: 'did:plc:marcus0003', role: 'member' }
			],
			lastMessage: 'Catmos desktop 0.9.4 notarized and signed.',
			lastMessageAt: d2,
			unreadCount: 0,
			isGroup: true,
			avatarDataUrl: makeGroupAvatarSvg('RL', '#117A78', '#30B0AE')
		},
		{
			id: DEMO_CONVO_IDS.priya,
			groupId: 'f72b1189d4e30c6a9902b889cd012345',
			displayName: 'Priya Patel',
			members: ['did:plc:alice0001', 'did:plc:priya0004'],
			conversationKind: 'direct',
			memberViews: [
				{ did: 'did:plc:alice0001', role: 'member' },
				{ did: 'did:plc:priya0004', role: 'member' }
			],
			lastMessage: 'Thanks for walking through the accessibility checklist.',
			lastMessageAt: d4,
			unreadCount: 0,
			isGroup: false
		}
	];

	const engOlder: Message[] = [
		{
			id: 'msg-eng-001',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:soren0006',
			senderHandle: 'soren.security',
			content: 'Kicking off the epoch verification notes for this week.',
			timestamp: makeDayTimestamp(2, 11, 10),
			sequenceNumber: 1,
			status: 'read',
			messageType: 'text'
		},
		{
			id: 'msg-eng-002',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:alice0001',
			senderHandle: 'alice.bsky.social',
			content: 'Sounds good. Let us verify browser OPFS recovery first.',
			timestamp: makeDayTimestamp(2, 11, 14),
			sequenceNumber: 2,
			status: 'read',
			messageType: 'text'
		}
	];

	const engMessages: Message[] = [
		// Yesterday cluster (first / middle / last from Maya)
		{
			id: 'msg-eng-101',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:maya0002',
			senderHandle: 'maya.catbird.blue',
			content: 'Finished auditing the browser storage boundaries across tabs.',
			timestamp: y1015,
			sequenceNumber: 10,
			status: 'read',
			messageType: 'text'
		},
		{
			id: 'msg-eng-102',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:maya0002',
			senderHandle: 'maya.catbird.blue',
			content: 'Tab eviction now tears down the displaced worker before a second tab opens OPFS.',
			timestamp: y1016,
			sequenceNumber: 11,
			status: 'read',
			messageType: 'text'
		},
		{
			id: 'msg-eng-103',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:maya0002',
			senderHandle: 'maya.catbird.blue',
			content: 'That eliminates the split-brain commit risk completely.',
			timestamp: y1018,
			sequenceNumber: 12,
			status: 'read',
			messageType: 'text',
			reactions: {
				'🎉': ['did:plc:alice0001', 'did:plc:marcus0003', 'did:plc:soren0006'],
				'🔒': ['did:plc:devon0005']
			}
		},
		{
			id: 'msg-eng-104',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:alice0001',
			senderHandle: 'alice.bsky.social',
			content: 'Huge win. I also cleaned up the service worker so OAuth callbacks bypass Cache Storage.',
			timestamp: y1430,
			sequenceNumber: 13,
			status: 'read',
			messageType: 'text',
			reactions: {
				'👍': ['did:plc:maya0002', 'did:plc:soren0006']
			}
		},
		// Today messages: own cluster + reply + voice note + image + unread incoming + failed optimistic
		{
			id: 'msg-eng-201',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:alice0001',
			senderHandle: 'alice.bsky.social',
			content: 'Morning everyone. Ready for the pre-release sweep?',
			timestamp: t0905,
			sequenceNumber: 14,
			status: 'read',
			messageType: 'text'
		},
		{
			id: 'msg-eng-202',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:alice0001',
			senderHandle: 'alice.bsky.social',
			content: 'We have desktop, web, and mobile builds lined up on the same epoch.',
			timestamp: t0906,
			sequenceNumber: 15,
			status: 'delivered',
			messageType: 'text'
		},
		{
			id: 'msg-eng-203',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:marcus0003',
			senderHandle: 'marcus.dev',
			content: JSON.stringify({
				text: 'Confirmed on desktop too. Zero key package drift across three restarts.',
				reply: {
					messageId: 'msg-eng-104',
					senderDid: 'did:plc:alice0001',
					preview: 'Huge win. I also cleaned up the service worker so OAuth callbacks bypass Cache Storage.'
				}
			}),
			timestamp: t0908,
			sequenceNumber: 16,
			status: 'delivered',
			messageType: 'text',
			reactions: {
				'🚀': ['did:plc:alice0001', 'did:plc:maya0002']
			}
		},
		{
			id: 'msg-eng-204',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:soren0006',
			senderHandle: 'soren.security',
			content: '',
			timestamp: t0914,
			sequenceNumber: 17,
			status: 'delivered',
			messageType: 'voice',
			audioAttachment: {
				blobId: 'demo-voice-blob-1',
				key: new Uint8Array(32),
				iv: new Uint8Array(12),
				sha256: 'demo-voice-sha256',
				contentType: 'audio/wav',
				size: voiceBytes.byteLength,
				durationMs: 2400,
				waveform: [
					0.18, 0.34, 0.58, 0.82, 0.66, 0.44, 0.72, 0.91, 0.78, 0.55,
					0.39, 0.68, 0.85, 0.73, 0.49, 0.31, 0.54, 0.62, 0.41, 0.22
				],
				transcript:
					'Quick update on the MLS group reset check. The new key schedule merged cleanly on iOS and desktop.'
			}
		},
		{
			id: 'msg-eng-205',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:maya0002',
			senderHandle: 'maya.catbird.blue',
			content: 'Updated the epoch diagram for the web worker handoff.',
			timestamp: t0916,
			sequenceNumber: 18,
			status: 'delivered',
			messageType: 'image',
			image: {
				blobId: 'demo-img-pipeline',
				keyB64: 'ZGVtbw==',
				ivB64: 'ZGVtbw==',
				sha256: 'demo-img-sha256',
				contentType: 'image/svg+xml',
				size: DEMO_DIAGRAM_IMAGE_URL.length,
				width: 640,
				height: 360,
				altText: 'Diagram showing Client Device using OpenMLS and OPFS syncing through Sequencer to verified Peers on epoch 42.',
				localUrl: DEMO_DIAGRAM_IMAGE_URL
			}
		},
		{
			id: 'msg-eng-206',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: 'did:plc:devon0005',
			senderHandle: 'devon.studio',
			content: 'Everything in that flow matches the mobile inspector spec. Ready to sign off.',
			timestamp: t0919,
			sequenceNumber: 19,
			status: 'delivered',
			messageType: 'text'
		},
		// Failed optimistic message (own side, for testing Retry / Remove affordances)
		{
			id: 'temp-failed-demo-1',
			conversationId: DEMO_CONVO_IDS.eng,
			senderDid: DEMO_CURRENT_USER.did,
			senderHandle: DEMO_CURRENT_USER.handle,
			content: 'Uploading the final smoke-test checklist now.',
			timestamp: t0920,
			status: 'failed',
			error: 'Network timed out while sending encrypted payload.',
			messageType: 'text'
		}
	];

	const mayaMessages: Message[] = [
		{
			id: 'msg-maya-1',
			conversationId: DEMO_CONVO_IDS.maya,
			senderDid: 'did:plc:alice0001',
			senderHandle: 'alice.bsky.social',
			content: 'Have you had a chance to look at the updated Catmos theme tokens?',
			timestamp: makeDayTimestamp(0, 9, 4),
			sequenceNumber: 1,
			status: 'read',
			messageType: 'text'
		},
		{
			id: 'msg-maya-2',
			conversationId: DEMO_CONVO_IDS.maya,
			senderDid: 'did:plc:maya0002',
			senderHandle: 'maya.catbird.blue',
			content: 'Looks super crisp on Dim and True Black.',
			timestamp: t0912,
			sequenceNumber: 2,
			status: 'delivered',
			messageType: 'text',
			reactions: {
				'✨': ['did:plc:alice0001']
			}
		}
	];

	const designMessages: Message[] = [
		{
			id: 'msg-design-1',
			conversationId: DEMO_CONVO_IDS.design,
			senderDid: 'did:plc:priya0004',
			senderHandle: 'priya.bsky.social',
			content: 'All seven accent palettes clear WCAG AA contrast now.',
			timestamp: t0840,
			sequenceNumber: 1,
			status: 'read',
			messageType: 'text'
		}
	];

	const marcusMessages: Message[] = [
		{
			id: 'msg-marcus-1',
			conversationId: DEMO_CONVO_IDS.marcus,
			senderDid: 'did:plc:marcus0003',
			senderHandle: 'marcus.dev',
			content: 'I will merge the SQLCipher checkpoint patch tonight.',
			timestamp: t0815,
			sequenceNumber: 1,
			status: 'read',
			messageType: 'text'
		}
	];

	const releasesMessages: Message[] = [
		{
			id: 'msg-rel-1',
			conversationId: DEMO_CONVO_IDS.releases,
			senderDid: 'did:plc:soren0006',
			senderHandle: 'soren.security',
			content: 'Catmos desktop 0.9.4 notarized and signed.',
			timestamp: d2,
			sequenceNumber: 1,
			status: 'read',
			messageType: 'text'
		}
	];

	const priyaMessages: Message[] = [
		{
			id: 'msg-priya-1',
			conversationId: DEMO_CONVO_IDS.priya,
			senderDid: 'did:plc:priya0004',
			senderHandle: 'priya.bsky.social',
			content: 'Thanks for walking through the accessibility checklist.',
			timestamp: d4,
			sequenceNumber: 1,
			status: 'read',
			messageType: 'text'
		}
	];

	const messagesByConvo = new Map<string, Message[]>([
		[DEMO_CONVO_IDS.eng, engMessages],
		[DEMO_CONVO_IDS.maya, mayaMessages],
		[DEMO_CONVO_IDS.design, designMessages],
		[DEMO_CONVO_IDS.marcus, marcusMessages],
		[DEMO_CONVO_IDS.releases, releasesMessages],
		[DEMO_CONVO_IDS.priya, priyaMessages]
	]);

	const olderMessagesByConvo = new Map<string, Message[]>([[DEMO_CONVO_IDS.eng, engOlder]]);

	const toMembers = (convo: Conversation): GroupMember[] =>
		(convo.memberViews ?? convo.members.map((did) => ({ did, role: 'member' }))).map((mv) => {
			const profile = profilesMap.get(mv.did);
			return {
				did: mv.did,
				handle: profile?.handle ?? mv.did,
				displayName: profile?.displayName,
				role: mv.role === 'admin' ? 'admin' : 'member'
			};
		});

	const membersByConvo = new Map<string, GroupMember[]>();
	const metadataByConvo = new Map<string, GroupMetadataView>();
	for (const convo of conversations) {
		membersByConvo.set(convo.id, toMembers(convo));
		if (convo.isGroup) {
			metadataByConvo.set(convo.id, {
				name: convo.displayName,
				description: convo.description
			});
		}
	}

	const quarantineByConvo = new Map<string, QuarantineState>();
	if (options?.quarantineEng) {
		quarantineByConvo.set(DEMO_CONVO_IDS.eng, {
			...DEMO_QUARANTINE_STATE,
			sinceMs: Date.now() - 18 * 60 * 1000
		});
	}

	return {
		user: { ...DEMO_CURRENT_USER },
		profiles: profilesMap,
		conversations,
		messagesByConvo,
		olderMessagesByConvo,
		membersByConvo,
		metadataByConvo,
		quarantineByConvo,
		blobs,
		imageUrls
	};
}

// ---------------------------------------------------------------------------
// Interactive in-memory DevTransport factory
// ---------------------------------------------------------------------------

function extractPlainText(raw: string): string {
	if (!raw) return '';
	const trimmed = raw.trim();
	if (trimmed.startsWith('{')) {
		try {
			const parsed = JSON.parse(trimmed) as { text?: unknown };
			if (typeof parsed.text === 'string') return parsed.text;
		} catch {
			// Plain text
		}
	}
	return trimmed;
}

export interface DemoTransportOptions {
	connectionMode?: 'connected' | 'reconnecting' | 'offline' | 'reauth';
	authError?: string;
	oauthWaiting?: boolean;
}

export function createDemoTransport(
	dataset: DemoFixtureDataset,
	options: DemoTransportOptions = {}
): DevTransport {
	let nextSeq = 100;
	let nextId = 1;
	const blockedDids = new Set<string>();
	const olderLoaded = new Set<string>();

	const nextMessageId = (prefix = 'demo-msg') => `${prefix}-${Date.now()}-${nextId++}`;

	const appendStoredMessage = (convoId: string, msg: Message) => {
		const list = dataset.messagesByConvo.get(convoId) ?? [];
		dataset.messagesByConvo.set(convoId, [...list, msg]);
		const convo = dataset.conversations.find((c) => c.id === convoId);
		if (convo) {
			convo.lastMessage =
				extractPlainText(msg.content) ||
				(msg.messageType === 'image'
					? 'Photo'
					: msg.messageType === 'voice'
						? 'Voice message'
						: convo.lastMessage);
			convo.lastMessageAt = msg.timestamp;
		}
	};

	const transport: DevTransport = {
		initWasm: async () => {},
		setAuth: async () => {},
		clearAuth: async () => {},
		replenishKeyPackages: async () => {},
		runDeferredRecovery: async () => ({ touched: 0 }),
		stopBackgroundTasks: async () => {},
		resetCleanStorage: async () => {},
		subscribeAllEvents: async () => {},
		unsubscribeAllEvents: async () => {},

		startLogin: async (identifier: string) => {
			if (options.oauthWaiting) {
				// Keep pending so oauth-waiting UI remains interactive until Cancel is clicked
				return new Promise<void>(() => {});
			}
			const cleanHandle = identifier.replace(/^@/, '') || dataset.user.handle;
			dataset.user = { ...dataset.user, handle: cleanHandle };
		},

		completeLogin: async () => ({ ...dataset.user }),

		tryRestoreSession: async () => {
			if (options.authError) {
				throw new Error(options.authError);
			}
			return { ...dataset.user };
		},

		logout: async () => {},

		getConversations: async () => dataset.conversations.map((c) => ({ ...c })),

		createGroup: async (name: string, memberDids: string[], description?: string) => {
			const uniqueMembers = Array.from(new Set([dataset.user.did, ...memberDids]));
			const isGroup = uniqueMembers.length > 2 || Boolean(name.trim());
			const id = `convo-demo-${nextId++}`;
			const peerDid = uniqueMembers.find((d) => d !== dataset.user.did);
			const peerProfile = peerDid ? dataset.profiles.get(peerDid) : undefined;
			const displayName =
				name.trim() || peerProfile?.displayName || peerProfile?.handle || 'New conversation';

			const created: Conversation = {
				id,
				groupId: `demo-group-${nextId}`,
				displayName,
				description: description?.trim() || undefined,
				members: uniqueMembers,
				conversationKind: isGroup ? 'group' : 'direct',
				memberViews: uniqueMembers.map((did) => ({
					did,
					role: did === dataset.user.did ? 'admin' : 'member'
				})),
				lastMessage: undefined,
				lastMessageAt: new Date().toISOString(),
				unreadCount: 0,
				isGroup
			};

			dataset.conversations = [created, ...dataset.conversations];
			dataset.messagesByConvo.set(id, []);
			dataset.membersByConvo.set(
				id,
				uniqueMembers.map((did) => {
					const p = dataset.profiles.get(did);
					return {
						did,
						handle: p?.handle ?? did,
						displayName: p?.displayName,
						role: did === dataset.user.did ? 'admin' : 'member'
					};
				})
			);
			if (isGroup) {
				dataset.metadataByConvo.set(id, {
					name: created.displayName,
					description: created.description
				});
			}
			return { ...created };
		},

		leaveConversation: async (conversationId: string) => {
			dataset.conversations = dataset.conversations.filter((c) => c.id !== conversationId);
			dataset.messagesByConvo.delete(conversationId);
			dataset.membersByConvo.delete(conversationId);
			dataset.quarantineByConvo.delete(conversationId);
		},

		subscribeConversation: async (_convoId, _onMessage, _onEvent, onStatus) => {
			if (options.connectionMode === 'reconnecting') {
				throw new Error('Reconnecting to encrypted sync...');
			}
			if (options.connectionMode === 'reauth') {
				throw new Error(
					'catmos-recovery:reauthenticate:Your Bluesky session expired. Sign in again to resume encrypted sync.'
				);
			}
			if (options.connectionMode === 'offline') {
				return;
			}
			onStatus?.({ type: 'connected' });
		},

		unsubscribeConversation: async () => {},

		getMessages: async (conversationId: string, before?: string) => {
			if (before) {
				if (olderLoaded.has(conversationId)) return [];
				olderLoaded.add(conversationId);
				return (dataset.olderMessagesByConvo.get(conversationId) ?? []).map((m) => ({ ...m }));
			}
			return (dataset.messagesByConvo.get(conversationId) ?? []).map((m) => ({ ...m }));
		},

		fetchNewMessages: async () => [],

		sendMessage: async (conversationId: string, content: string) => {
			const msg: Message = {
				id: nextMessageId('msg'),
				conversationId,
				senderDid: dataset.user.did,
				senderHandle: dataset.user.handle,
				content,
				timestamp: new Date().toISOString(),
				sequenceNumber: ++nextSeq,
				status: 'sent',
				messageType: 'text'
			};
			appendStoredMessage(conversationId, msg);
			return { ...msg };
		},

		sendImage: async (
			conversationId: string,
			content: string,
			data: Uint8Array,
			contentType: string,
			width: number,
			height: number,
			altText?: string
		) => {
			const blobId = nextMessageId('img-blob');
			const blob = new Blob([data as BlobPart], { type: contentType });
			const localUrl =
				typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function'
					? URL.createObjectURL(blob)
					: DEMO_DIAGRAM_IMAGE_URL;
			dataset.imageUrls.set(blobId, localUrl);

			const msg: Message = {
				id: nextMessageId('msg-img'),
				conversationId,
				senderDid: dataset.user.did,
				senderHandle: dataset.user.handle,
				content,
				timestamp: new Date().toISOString(),
				sequenceNumber: ++nextSeq,
				status: 'sent',
				messageType: 'image',
				image: {
					blobId,
					keyB64: 'ZGVtbw==',
					ivB64: 'ZGVtbw==',
					sha256: blobId,
					contentType,
					size: data.byteLength,
					width,
					height,
					altText,
					localUrl
				}
			};
			appendStoredMessage(conversationId, msg);
			return { ...msg };
		},

		getImageAttachment: async (image) => {
			if (image.localUrl) return image.localUrl;
			return dataset.imageUrls.get(image.blobId) ?? DEMO_DIAGRAM_IMAGE_URL;
		},

		isVoiceSupported: async () => true,

		sendVoice: async (
			conversationId: string,
			audioData: Uint8Array,
			contentType: string,
			durationMs: number,
			waveform: number[],
			transcript?: string
		) => {
			const blobId = nextMessageId('voice-blob');
			dataset.blobs.set(blobId, audioData);
			const msg: Message = {
				id: nextMessageId('msg-voice'),
				conversationId,
				senderDid: dataset.user.did,
				senderHandle: dataset.user.handle,
				content: '',
				timestamp: new Date().toISOString(),
				sequenceNumber: ++nextSeq,
				status: 'sent',
				messageType: 'voice',
				audioAttachment: {
					blobId,
					key: new Uint8Array(32),
					iv: new Uint8Array(12),
					sha256: blobId,
					contentType,
					size: audioData.byteLength,
					durationMs,
					waveform,
					transcript
				}
			};
			appendStoredMessage(conversationId, msg);
			return { ...msg };
		},

		fetchAndDecryptBlob: async (blobId: string) => {
			const bytes = dataset.blobs.get(blobId);
			if (!bytes) {
				return synthesizeDemoWavBytes(1800, 8000);
			}
			return bytes;
		},

		sendReaction: async (conversationId, messageId, emoji, action) => {
			const list = dataset.messagesByConvo.get(conversationId) ?? [];
			for (const msg of list) {
				if (msg.id !== messageId) continue;
				const reactions = { ...(msg.reactions ?? {}) };
				const users = [...(reactions[emoji] ?? [])];
				if (action === 'add') {
					if (!users.includes(dataset.user.did)) users.push(dataset.user.did);
				} else {
					const idx = users.indexOf(dataset.user.did);
					if (idx >= 0) users.splice(idx, 1);
				}
				if (users.length > 0) reactions[emoji] = users;
				else delete reactions[emoji];
				msg.reactions = reactions;
			}
			emitDevEvent('mls-reaction-event', {
				conversationId,
				messageId,
				senderDid: dataset.user.did,
				emoji,
				action
			});
		},

		sendTyping: async () => {},
		updateCursor: async () => {},

		getGroupMembers: async (conversationId: string) =>
			(dataset.membersByConvo.get(conversationId) ?? []).map((m) => ({ ...m })),

		addGroupMembers: async (conversationId: string, memberDids: string[]) => {
			const existing = dataset.membersByConvo.get(conversationId) ?? [];
			const existingDids = new Set(existing.map((m) => m.did));
			for (const did of memberDids) {
				if (existingDids.has(did)) continue;
				const p = dataset.profiles.get(did);
				existing.push({
					did,
					handle: p?.handle ?? did,
					displayName: p?.displayName,
					role: 'member'
				});
			}
			dataset.membersByConvo.set(conversationId, existing);
			const convo = dataset.conversations.find((c) => c.id === conversationId);
			if (convo) {
				convo.members = existing.map((m) => m.did);
				convo.memberViews = existing.map((m) => ({ did: m.did, role: m.role }));
			}
		},

		promoteMember: async (conversationId: string, targetDid: string) => {
			const list = dataset.membersByConvo.get(conversationId) ?? [];
			dataset.membersByConvo.set(
				conversationId,
				list.map((m) => (m.did === targetDid ? { ...m, role: 'admin' } : m))
			);
		},

		demoteMember: async (conversationId: string, targetDid: string) => {
			const list = dataset.membersByConvo.get(conversationId) ?? [];
			dataset.membersByConvo.set(
				conversationId,
				list.map((m) => (m.did === targetDid ? { ...m, role: 'member' } : m))
			);
		},

		removeGroupMember: async (conversationId: string, targetDid: string) => {
			const list = (dataset.membersByConvo.get(conversationId) ?? []).filter(
				(m) => m.did !== targetDid
			);
			dataset.membersByConvo.set(conversationId, list);
			const convo = dataset.conversations.find((c) => c.id === conversationId);
			if (convo) {
				convo.members = list.map((m) => m.did);
				convo.memberViews = list.map((m) => ({ did: m.did, role: m.role }));
			}
		},

		getProfiles: async (dids: string[]) =>
			dids
				.map((did) => dataset.profiles.get(did))
				.filter((p): p is ProfileView => Boolean(p))
				.map((p) => ({ ...p })),

		searchUsers: async (query: string): Promise<SearchResult[]> => {
			const q = query.trim().toLowerCase();
			if (!q) return [];
			return Array.from(dataset.profiles.values())
				.filter(
					(p) =>
						p.did !== dataset.user.did &&
						(p.handle.toLowerCase().includes(q) ||
							(p.displayName ?? '').toLowerCase().includes(q) ||
							p.did.toLowerCase().includes(q))
				)
				.map((p) => ({ ...p }));
		},

		checkOptInStatus: async (dids: string[]): Promise<OptInStatus[]> =>
			dids.map((did) => ({
				did,
				optedIn: DEMO_OPT_IN_MAP[did] ?? true
			})),

		searchMessages: async (query: string): Promise<SearchHit[]> => {
			const q = query.trim().toLowerCase();
			if (!q) return [];
			const hits: SearchHit[] = [];
			for (const convo of dataset.conversations) {
				const msgs = dataset.messagesByConvo.get(convo.id) ?? [];
				for (const msg of msgs) {
					const plain = extractPlainText(msg.content);
					if (plain.toLowerCase().includes(q)) {
						hits.push({
							messageId: msg.id,
							conversationId: convo.id,
							conversationName: convo.displayName,
							senderDid: msg.senderDid,
							content: plain,
							timestamp: msg.timestamp
						});
					}
				}
			}
			return hits.sort((a, b) => Date.parse(b.timestamp) - Date.parse(a.timestamp));
		},

		getGroupMetadata: async (conversationId: string) =>
			dataset.metadataByConvo.get(conversationId) ?? null,

		updateGroupMetadata: async (conversationId: string, name?: string, description?: string) => {
			const existing = dataset.metadataByConvo.get(conversationId) ?? {};
			const updated: GroupMetadataView = {
				...existing,
				name: name !== undefined ? name : existing.name,
				description: description !== undefined ? description : existing.description
			};
			dataset.metadataByConvo.set(conversationId, updated);
			const convo = dataset.conversations.find((c) => c.id === conversationId);
			if (convo) {
				if (name !== undefined && name.trim()) convo.displayName = name.trim();
				if (description !== undefined) convo.description = description.trim() || undefined;
			}
		},

		bootstrapGroupMetadata: async () => null,
		republishMetadataAfterReset: async () => null,

		resetGroup: async (conversationId: string) => {
			dataset.quarantineByConvo.delete(conversationId);
			const newGroupId = `reset-${Date.now().toString(16)}`;
			const convo = dataset.conversations.find((c) => c.id === conversationId);
			if (convo) convo.groupId = newGroupId;
			emitDevEvent('mls://quarantine-cleared', {
				convoId: conversationId,
				viaTag: 'user_confirmed_reset'
			});
			emitDevEvent('mls:group-reset', {
				convoId: conversationId,
				newGroupId,
				resetGeneration: 2,
				resetBy: dataset.user.did
			});
			return { convoId: conversationId, newGroupId, resetGeneration: 2 };
		},

		reportSpam: async () => {},

		createBlock: async (targetDid: string) => {
			blockedDids.add(targetDid);
		},

		listOwnBlocks: async () => new Set(blockedDids),

		getQuarantineState: async (conversationId: string) =>
			dataset.quarantineByConvo.get(conversationId) ?? null,

		confirmManualReset: async (conversationId: string) => {
			dataset.quarantineByConvo.delete(conversationId);
			emitDevEvent('mls://quarantine-cleared', {
				convoId: conversationId,
				viaTag: 'user_confirmed_reset'
			});
		}
	};

	return transport;
}
