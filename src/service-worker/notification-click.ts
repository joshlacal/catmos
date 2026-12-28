export const NOTIFICATION_CLICK_MESSAGE_TYPE = 'catmos:notification-click';

export interface NotificationClickWindowClient {
	url: string;
	focused?: boolean;
	visibilityState?: string;
	focus?(): Promise<NotificationClickWindowClient | void>;
	postMessage(message: unknown): void;
}

export interface NotificationClickClients {
	matchAll(options?: {
		type?: 'window' | 'worker' | 'sharedworker' | 'all';
		includeUncontrolled?: boolean;
	}): Promise<readonly NotificationClickWindowClient[]>;
	openWindow?(url: string | URL): Promise<NotificationClickWindowClient | null>;
}

export interface NotificationClickEventLike {
	notification: {
		data?: unknown;
		close(): void;
	};
}

function extractConvoId(data: unknown): string | null {
	if (!data || typeof data !== 'object') return null;
	const raw = (data as { convoId?: unknown }).convoId;
	if (typeof raw !== 'string') return null;
	const trimmed = raw.trim();
	return trimmed.length > 0 ? trimmed : null;
}

export async function handleNotificationClick(
	event: NotificationClickEventLike,
	clients: NotificationClickClients,
	origin: string,
	scope: string
): Promise<void> {
	event.notification.close();
	const convoId = extractConvoId(event.notification.data);

	const clientList = await clients.matchAll({ type: 'window', includeUncontrolled: true });
	const sameOriginClients = clientList.filter((client) => {
		try {
			return new URL(client.url).origin === origin;
		} catch {
			return false;
		}
	});

	const targetClient =
		sameOriginClients.find((client) => client.focused) ??
		sameOriginClients.find((client) => client.visibilityState === 'visible') ??
		sameOriginClients[0];

	if (targetClient) {
		const focusedClient =
			typeof targetClient.focus === 'function'
				? await targetClient.focus().catch(() => targetClient)
				: targetClient;
		if (convoId) {
			(focusedClient ?? targetClient).postMessage({
				type: NOTIFICATION_CLICK_MESSAGE_TYPE,
				convoId
			});
		}
		return;
	}

	if (typeof clients.openWindow === 'function') {
		const targetUrl = new URL('/', scope);
		if (convoId) {
			targetUrl.searchParams.set('convo', convoId);
		}
		const opened = await clients.openWindow(targetUrl.href).catch(() => null);
		if (opened && convoId) {
			opened.postMessage({
				type: NOTIFICATION_CLICK_MESSAGE_TYPE,
				convoId
			});
		}
	}
}
