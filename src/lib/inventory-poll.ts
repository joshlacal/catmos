// Five periodic snapshots per 15-minute retention window leave room for discovery on demand.
const inventoryIntervalMs = 3 * 60 * 1000;

type InventoryClient = {
	sync(): Promise<number>;
	syncForPoll?(): Promise<number>;
	syncJoinedConversations?(): Promise<number>;
};

type PollState = {
	nextDiscovery: number;
	discovery?: Promise<number>;
	joined?: Promise<number>;
};

export function createInventoryPoll(now = () => performance.now()) {
	const clients = new WeakMap<InventoryClient, PollState>();
	return (client: InventoryClient, periodic: boolean): Promise<number> => {
		const state = clients.get(client) ?? { nextDiscovery: 0 };
		clients.set(client, state);
		if (state.discovery) return state.discovery;
		if (periodic && now() < state.nextDiscovery && client.syncJoinedConversations) {
			state.joined ??= client.syncJoinedConversations().finally(() => {
				state.joined = undefined;
			});
			return state.joined;
		}
		state.nextDiscovery = 0;
		// A user-requested discovery must run after any already-started room pass.
		const discover = () => (client.syncForPoll ? client.syncForPoll() : client.sync());
		const full = state.joined ? state.joined.then(discover, discover) : discover();
		state.discovery = full
			.then(
				(count) => {
					state.nextDiscovery = now() + inventoryIntervalMs;
					return count;
				},
				(error: unknown) => {
					if (
						typeof error === 'object' &&
						error !== null &&
						'inventoryRead' in error &&
						error.inventoryRead === true
					) {
						state.nextDiscovery = now() + inventoryIntervalMs;
					}
					throw error;
				}
			)
			.finally(() => {
				state.discovery = undefined;
			});
		return state.discovery;
	};
}
