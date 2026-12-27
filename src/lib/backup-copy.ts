/** Shared plain-language copy for backup and device approval. */

export const SYNC_NOW_LABEL = 'Sync now';

/** Shown when this device is signed in but another device has not approved it yet. */
export const DEVICE_AWAITING_APPROVAL_COPY =
	`This device is waiting for approval. Open Catbird Chat on a device you already use, go to Settings → Account & security → Backup and devices → Your devices, find this device, and tap Approve. Then tap ${SYNC_NOW_LABEL} here.`;

/** Shown after a recovery code unlocks the backup but approval is still outstanding. */
export const RESTORED_BUT_AWAITING_APPROVAL_COPY =
	`Your backup is unlocked, but this device still needs approval. Open Catbird Chat on a device you already use, go to Settings → Account & security → Backup and devices → Your devices, find this device, and tap Approve. Then tap ${SYNC_NOW_LABEL}.`;

/** Shown beside protection buttons that are unavailable until the device is restored or approved. */
export const PROTECTION_UNAVAILABLE_COPY =
	'Restore your history or approve this device first. Creating a new recovery code or passkey now could replace the ones you already saved.';

/** Confirmation before replacing an existing recovery code. */
export const REPLACE_RECOVERY_CODE_CONFIRM =
	'Create a new recovery code? Your current recovery code will stop working. Make sure you save the new one.';

/** Shown when the browser has not agreed to keep this site's data. */
export const STORAGE_NOT_PERSISTENT_COPY =
	'This browser may clear Catbird Chat data if your device runs low on space. Add a passkey or save a recovery code below so you can get your history back.';
