/**
 * Typed runtime capability manifest for Catbird Chat (`catmos`).
 *
 * Components should query semantic capability flags instead of checking raw
 * `isTauri` platform flags so desktop-only controls stay hidden on web until
 * the browser WASM runtime implements them.
 */

export interface RuntimeCapabilities {
	/** Promote or demote group member roles (`promoteMember` / `demoteMember`). */
	roleManagement: boolean;
	/** Initiate a manual MLS group encryption session reset (`resetGroup`). */
	encryptionReset: boolean;
	/** Confirm a manual reset on a quarantined conversation (`confirmManualReset`). */
	manualQuarantineReset: boolean;
	/** Manage group invite links and join requests. */
	inviteLinks: boolean;
	/** Send an image attachment with an attached reply reference. */
	imageReplies: boolean;
	/** Edit own messages (`editMessage` / `WasmMlsClient.sendEdit`). */
	messageEdit: boolean;
	/** Delete own messages for all members (`deleteMessageForEveryone` / `WasmMlsClient.sendTombstone`). */
	deleteForEveryone: boolean;
	/** Delete a message from local device storage only (`deleteMessageLocally`). */
	localDelete: boolean;
	/** Persist acknowledgement that a newly created or rotated recovery code was saved. */
	recoveryAttentionAcknowledgement: boolean;
}

export interface RuntimeCapabilityContext {
	/** True when running inside the Tauri native desktop shell. */
	isTauri: boolean;
	/**
	 * Active worker object (Comlink proxy or mock/demo worker), if instantiated.
	 * When `null` or `undefined` in browser mode, standard worker exports
	 * (`inviteLinks`) are assumed available once the worker spawns.
	 */
	worker?: unknown;
	/**
	 * Explicit indicator for whether the underlying browser WASM `WasmMlsClient`
	 * implements `promoteMember` and `demoteMember`. Defaults to `false` so role
	 * controls remain unavailable unless the loaded WASM build (or demo harness)
	 * actually supports role transitions.
	 */
	hasRoleManagementExport?: boolean;
	/**
	 * Explicit indicator for whether the active browser WASM client supports
	 * image replies (`WasmMlsClient.prototype.sendMediaAttachmentMessage.length >= 11`).
	 * Defaults to `false`.
	 */
	hasImageRepliesSupport?: boolean;
	/**
	 * Explicit indicator for whether the underlying browser WASM `WasmMlsClient`
	 * implements `sendEdit`. Defaults to `false` so editing stays disabled against
	 * pinned WASM builds that lack the typed edit interface.
	 */
	hasMessageEditSupport?: boolean;
	/**
	 * Explicit indicator for whether the underlying browser WASM `WasmMlsClient`
	 * implements `sendTombstone`. Defaults to `false` so "Delete for everyone"
	 * stays disabled against pinned WASM builds that lack the typed tombstone interface.
	 */
	hasDeleteForEveryoneSupport?: boolean;
	/**
	 * Explicit indicator for whether the underlying browser WASM `WasmMlsClient`
	 * implements `deleteLocalMessage`. Defaults to `false` so "Delete for me"
	 * stays disabled until the active runtime supports persisting local deletes.
	 */
	hasLocalDeleteSupport?: boolean;
	/**
	 * Explicit indicator for whether the active browser WASM client (or demo
	 * harness) implements `acknowledgeRecoveryAttention()`. Defaults to `false`
	 * so confirmation controls stay hidden unless the active runtime can persist
	 * the acknowledgement.
	 */
	hasRecoveryAttentionAcknowledgementSupport?: boolean;
}

const REQUIRED_INVITE_WORKER_METHODS = ['listInviteLinks', 'listJoinRequests'] as const;
const REQUIRED_ROLE_WORKER_METHODS = ['promoteMember', 'demoteMember'] as const;
const REQUIRED_MESSAGE_EDIT_WORKER_METHODS = ['editMessage'] as const;
const REQUIRED_DELETE_FOR_EVERYONE_WORKER_METHODS = ['deleteMessageForEveryone'] as const;
const REQUIRED_LOCAL_DELETE_WORKER_METHODS = ['deleteMessageLocally'] as const;
const REQUIRED_RECOVERY_ACK_WORKER_METHODS = ['acknowledgeRecoveryAttention'] as const;

/**
 * Safely check whether a worker object exposes a callable method by name.
 * Works for both plain/mock worker objects and Comlink `Remote` proxies.
 */
export function hasWorkerMethod(worker: unknown, method: string): boolean {
	if (!worker || (typeof worker !== 'object' && typeof worker !== 'function')) {
		return false;
	}
	try {
		return typeof (worker as Record<string, unknown>)[method] === 'function';
	} catch {
		return false;
	}
}

/**
 * Resolve semantic runtime capabilities from environment and active worker exports.
 */
export function resolveRuntimeCapabilities(ctx: RuntimeCapabilityContext): RuntimeCapabilities {
	if (ctx.isTauri) {
		return {
			roleManagement: true,
			encryptionReset: false,
			manualQuarantineReset: false,
			inviteLinks: true,
			imageReplies: true,
			messageEdit: true,
			deleteForEveryone: true,
			localDelete: true,
			// Desktop Tauri builds do not expose a recovery-attention acknowledgement command yet.
			recoveryAttentionAcknowledgement: false
		};
	}

	const roleManagement =
		Boolean(ctx.hasRoleManagementExport) &&
		(ctx.worker
			? REQUIRED_ROLE_WORKER_METHODS.every((method) => hasWorkerMethod(ctx.worker, method))
			: true);

	const inviteLinks = ctx.worker
		? REQUIRED_INVITE_WORKER_METHODS.every((method) => hasWorkerMethod(ctx.worker, method))
		: true;

	const imageReplies = Boolean(ctx.hasImageRepliesSupport);
	const recoveryAttentionAcknowledgement =
		Boolean(ctx.hasRecoveryAttentionAcknowledgementSupport) &&
		(ctx.worker
			? REQUIRED_RECOVERY_ACK_WORKER_METHODS.every((method) => hasWorkerMethod(ctx.worker, method))
			: true);

	const messageEdit =
		Boolean(ctx.hasMessageEditSupport) &&
		(ctx.worker
			? REQUIRED_MESSAGE_EDIT_WORKER_METHODS.every((method) => hasWorkerMethod(ctx.worker, method))
			: true);

	const deleteForEveryone =
		Boolean(ctx.hasDeleteForEveryoneSupport) &&
		(ctx.worker
			? REQUIRED_DELETE_FOR_EVERYONE_WORKER_METHODS.every((method) =>
					hasWorkerMethod(ctx.worker, method)
				)
			: true);

	const localDelete =
		Boolean(ctx.hasLocalDeleteSupport) &&
		(ctx.worker
			? REQUIRED_LOCAL_DELETE_WORKER_METHODS.every((method) => hasWorkerMethod(ctx.worker, method))
			: true);

	return {
		roleManagement,
		encryptionReset: false,
		manualQuarantineReset: false,
		inviteLinks,
		imageReplies,
		messageEdit,
		deleteForEveryone,
		localDelete,
		recoveryAttentionAcknowledgement
	};
}
