import type { HandleClientError } from '@sveltejs/kit/hooks';

// Keep the original error and stack in the console, and surface an unknown
// error's message to +error.svelte. Without this hook an unexpected client
// error only shows SvelteKit's bare "500 Internal Error".
export const handleError: HandleClientError = ({ kind, error, event }) => {
	console.error('[catmos] unhandled client error', { kind, route: event.route.id, error });
	if (kind === 'unknown' && error instanceof Error && error.message) {
		return { message: error.message };
	}
};
