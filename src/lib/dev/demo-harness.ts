/**
 * Zero-prod-leak DEV demo harness for Catmos.
 *
 * Dynamically imported by `+layout.svelte` strictly inside `if (import.meta.env.DEV)`
 * so Rollup removes 100% of demo harness & fixture code from production bundles.
 *
 * Supported URL query parameters (in DEV):
 * - `?theme=light|dim|black|system`
 * - `?accent=catbird|twilight|lavender|sunrise|aurora|dusk|midnight`
 * - `?contrast=more|system`
 * - `?density=comfortable|compact`
 * - `?demo=<scenario>`:
 *   `inbox`, `dm`, `empty`, `auth`, `auth-error`, `oauth-waiting`,
 *   `quarantine`, `members`, `inspector`, `dm-inspector`, `search`,
 *   `new-group`, `settings`, `tab-blocked`, `init-error`,
 *   `reconnecting`, `offline`, `reauth`
 */

import { registerDevTransport } from '$lib/wasm';
import { auth } from '$lib/stores/auth';
import { conversations } from '$lib/stores/conversations';
import { messages } from '$lib/stores/messages';
import { profiles } from '$lib/stores/profiles';
import { quarantine } from '$lib/stores/quarantine';
import { connection } from '$lib/stores/connection';
import { drafts } from '$lib/stores/drafts';
import {
	setScheme,
	setAccent,
	setContrast,
	setDensity,
	isPinned,
	isMuted,
	togglePin,
	toggleMute,
	type ThemeScheme,
	type AccentPalette,
	type ContrastMode,
	type DensityMode
} from '$lib/stores/preferences';
import {
	openCommandPalette,
	openNewConversation,
	openSettings,
	resetUi,
	setShowInspector
} from '$lib/stores/ui';
import {
	createDemoDataset,
	createDemoTransport,
	DEMO_CONVO_IDS,
	DEMO_MUTED_IDS,
	DEMO_PINNED_IDS,
	DEMO_SAVED_DRAFT
} from './fixtures';

export interface DemoBootResult {
	active: boolean;
	scenario?: string;
	overrideTabLock?: 'blocked';
	overrideInitError?: string;
}

const VALID_THEMES = new Set<ThemeScheme>(['system', 'light', 'dim', 'black']);
const VALID_ACCENTS = new Set<AccentPalette>([
	'catbird',
	'twilight',
	'lavender',
	'sunrise',
	'aurora',
	'dusk',
	'midnight'
]);
const VALID_CONTRASTS = new Set<ContrastMode>(['system', 'more']);
const VALID_DENSITIES = new Set<DensityMode>(['comfortable', 'compact']);

function applyUrlAppearanceOverrides(params: URLSearchParams): void {
	const theme = params.get('theme') as ThemeScheme | null;
	if (theme && VALID_THEMES.has(theme)) {
		setScheme(theme);
	}
	const accent = params.get('accent') as AccentPalette | null;
	if (accent && VALID_ACCENTS.has(accent)) {
		setAccent(accent);
	}
	const contrast = params.get('contrast') as ContrastMode | null;
	if (contrast && VALID_CONTRASTS.has(contrast)) {
		setContrast(contrast);
	}
	const density = params.get('density') as DensityMode | null;
	if (density && VALID_DENSITIES.has(density)) {
		setDensity(density);
	}
}

async function seedAuthenticatedWorkspace(options: {
	empty?: boolean;
	selectedConvoId?: string | null;
	quarantineEng?: boolean;
	connectionMode?: 'connected' | 'reconnecting' | 'offline' | 'reauth';
}): Promise<void> {
	const dataset = createDemoDataset({
		empty: options.empty,
		quarantineEng: options.quarantineEng
	});
	const transport = createDemoTransport(dataset, {
		connectionMode: options.connectionMode ?? 'connected'
	});

	registerDevTransport(transport);
	auth.resetSession();
	resetUi();

	// Authenticate as Alice and populate profile cache
	auth.setUser(dataset.user);
	for (const profile of dataset.profiles.values()) {
		profiles.setProfile(profile);
	}

	if (!options.empty) {
		// Seed deterministic pins, mutes, and saved draft
		for (const id of DEMO_PINNED_IDS) {
			if (!isPinned(id)) togglePin(id);
		}
		for (const id of DEMO_MUTED_IDS) {
			if (!isMuted(id)) toggleMute(id);
		}
		drafts.setDraft(DEMO_SAVED_DRAFT.convoId, DEMO_SAVED_DRAFT.text);

		await conversations.load();
		for (const convo of dataset.conversations) {
			await messages.load(convo.id);
		}

		const targetId =
			options.selectedConvoId === undefined ? DEMO_CONVO_IDS.eng : options.selectedConvoId;
		conversations.select(targetId);

		if (options.quarantineEng) {
			await quarantine.refresh(DEMO_CONVO_IDS.eng);
		}
	} else {
		await conversations.load();
		conversations.select(null);
	}

	// Configure connection banner state cleanly without timers fighting screenshots
	const mode = options.connectionMode ?? 'connected';
	if (mode === 'connected') {
		connection.setConnected();
	} else if (mode === 'reconnecting') {
		connection.onReconnect(async () => {
			throw new Error('Reconnecting to encrypted sync...');
		});
		connection.setDisconnected('Reconnecting to encrypted sync...');
	} else if (mode === 'offline') {
		connection.onReconnect(null);
		if (typeof window !== 'undefined') {
			window.dispatchEvent(new Event('offline'));
		}
	} else if (mode === 'reauth') {
		connection.onReconnect(null);
		connection.setDisconnected(
			'catmos-recovery:reauthenticate:Your Bluesky session expired. Sign in again to resume encrypted sync.'
		);
	}
}

export async function maybeBootDemoHarness(): Promise<DemoBootResult> {
	if (!import.meta.env.DEV || typeof window === 'undefined') {
		return { active: false };
	}

	const params = new URLSearchParams(window.location.search);
	applyUrlAppearanceOverrides(params);

	const rawScenario = params.get('demo')?.trim().toLowerCase();
	if (!rawScenario) {
		return { active: false };
	}

	const scenario = rawScenario === '1' || rawScenario === 'true' ? 'inbox' : rawScenario;

	switch (scenario) {
		case 'tab-blocked': {
			auth.resetSession();
			resetUi();
			return { active: true, scenario, overrideTabLock: 'blocked' };
		}

		case 'init-error': {
			auth.resetSession();
			resetUi();
			return {
				active: true,
				scenario,
				overrideInitError:
					'Encrypted local storage could not be initialized on this browser profile.'
			};
		}

		case 'auth': {
			const dataset = createDemoDataset();
			registerDevTransport(createDemoTransport(dataset));
			auth.resetSession();
			resetUi();
			return { active: true, scenario };
		}

		case 'auth-error': {
			const dataset = createDemoDataset();
			registerDevTransport(
				createDemoTransport(dataset, {
					authError: 'Your previous Bluesky session expired. Sign in again to continue.'
				})
			);
			auth.resetSession();
			resetUi();
			await auth.tryRestore().catch(() => {});
			return { active: true, scenario };
		}

		case 'oauth-waiting': {
			const dataset = createDemoDataset();
			registerDevTransport(createDemoTransport(dataset, { oauthWaiting: true }));
			auth.resetSession();
			resetUi();
			void auth.startLogin('alice.bsky.social');
			return { active: true, scenario };
		}

		case 'empty': {
			await seedAuthenticatedWorkspace({ empty: true, selectedConvoId: null });
			return { active: true, scenario };
		}

		case 'dm': {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.maya });
			return { active: true, scenario };
		}

		case 'quarantine': {
			await seedAuthenticatedWorkspace({
				selectedConvoId: DEMO_CONVO_IDS.eng,
				quarantineEng: true
			});
			return { active: true, scenario };
		}

		case 'members':
		case 'inspector': {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.eng });
			setShowInspector(true);
			return { active: true, scenario };
		}

		case 'dm-inspector': {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.maya });
			setShowInspector(true);
			return { active: true, scenario };
		}

		case 'search': {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.eng });
			openCommandPalette();
			return { active: true, scenario };
		}

		case 'new-group': {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.eng });
			openNewConversation();
			return { active: true, scenario };
		}

		case 'settings': {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.eng });
			openSettings('appearance');
			return { active: true, scenario };
		}

		case 'reconnecting': {
			await seedAuthenticatedWorkspace({
				selectedConvoId: DEMO_CONVO_IDS.eng,
				connectionMode: 'reconnecting'
			});
			return { active: true, scenario };
		}

		case 'offline': {
			await seedAuthenticatedWorkspace({
				selectedConvoId: DEMO_CONVO_IDS.eng,
				connectionMode: 'offline'
			});
			return { active: true, scenario };
		}

		case 'reauth': {
			await seedAuthenticatedWorkspace({
				selectedConvoId: DEMO_CONVO_IDS.eng,
				connectionMode: 'reauth'
			});
			return { active: true, scenario };
		}

		case 'inbox':
		default: {
			await seedAuthenticatedWorkspace({ selectedConvoId: DEMO_CONVO_IDS.eng });
			return { active: true, scenario: 'inbox' };
		}
	}
}
