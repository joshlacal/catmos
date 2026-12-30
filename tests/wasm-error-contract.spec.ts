import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { MessageChannel } from 'node:worker_threads';
import { expose, wrap, type Endpoint, type Remote } from 'comlink';
import { get } from 'svelte/store';

import { plainBackupMessage } from '../src/lib/backup-actions.ts';
import {
	chatErrorCode,
	describeChatError,
	describeCreateConversationError,
	describeInviteLinkError
} from '../src/lib/chat-errors.ts';
import {
	containsRawTechnicalDetails,
	presentBackupError,
	presentConnectionError,
	presentError,
	presentOnboardingError
} from '../src/lib/error-presenter.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { recoveryNotice } from '../src/lib/recovery.ts';
import {
	containsScopeString,
	isScopeRefusal,
	SCOPE_REFUSAL_MESSAGE
} from '../src/lib/scope-refusal.ts';
import { connection } from '../src/lib/stores/connection.ts';
import { resetChatEnrollment } from '../src/lib/stores/enrollment.ts';
import {
	extractWasmErrorPayload,
	isWasmErrorPayload,
	registerWasmErrorTransferHandler,
	WasmStructuredError,
	type WasmErrorPayload
} from '../src/lib/wasm-error.ts';
import { isWasmTrap, WASM_TRAP_MESSAGE } from '../src/lib/wasm-recovery.ts';
import {
	__setRecoveryPresenceTimeoutMsForTests,
	__setWorkerFactoryForTests,
	enrollmentFailure,
	ensureChatEnrolled,
	getLabyrinthRecoveryPresence,
	logout,
	persistBrowserAuth
} from '../src/lib/wasm.ts';
import {
	accountDidHashHex,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function nodePortToComlinkEndpoint(port: import('node:worker_threads').MessagePort): Endpoint {
	const listeners = new WeakMap<EventListenerOrEventListenerObject, (data: unknown) => void>();
	return {
		postMessage(message: unknown, transfer?: Transferable[]) {
			port.postMessage(
				message,
				transfer as unknown as readonly import('node:worker_threads').TransferListItem[] | undefined
			);
		},
		addEventListener(type: string, listener: EventListenerOrEventListenerObject) {
			if (type !== 'message') return;
			const wrapped = (data: unknown) => {
				const event = { data } as MessageEvent;
				if (typeof listener === 'function') {
					listener(event);
				} else {
					listener.handleEvent(event);
				}
			};
			listeners.set(listener, wrapped);
			port.on('message', wrapped);
		},
		removeEventListener(type: string, listener: EventListenerOrEventListenerObject) {
			if (type !== 'message') return;
			const wrapped = listeners.get(listener);
			if (wrapped) {
				port.off('message', wrapped);
				listeners.delete(listener);
			}
		},
		start() {
			port.start();
		}
	};
}

function assertNoTechnicalLeak(message: string): void {
	assert.ok(message.trim().length > 0, 'message must not be empty');
	assert.equal(containsScopeString(message), false, `leaked OAuth scope string in: ${message}`);
	assert.doesNotMatch(
		message,
		/SQLITE_|sqlite3|opfs-sahpool|multipleciphers|sahpool|returned HTTP|\/xrpc\/|\{"error"|MLSError|WasmSqliteError|blue\.catbird\./i,
		`leaked raw diagnostic text in: ${message}`
	);
}

describe('Structured WASM error contract across Comlink', () => {
	it('preserves all WasmErrorPayload fields across a Comlink MessageChannel boundary', async () => {
		registerWasmErrorTransferHandler();

		const opfsPayload: WasmErrorPayload = {
			code: 'DuplicateWorkerOwnership',
			category: 'storage',
			recoveryAction: 'close-duplicate-tabs',
			retryable: true,
			httpStatus: null,
			diagnostic: 'SQLite error (5): Protected OPFS storage lock is held by another Worker'
		};
		const protocolPayload: WasmErrorPayload = {
			code: 'RelationshipPolicyUnavailable',
			category: 'network',
			recoveryAction: 'retry',
			retryable: true,
			httpStatus: 503,
			diagnostic:
				'Internal error: POST blue.catbird.chat.createConversation returned HTTP 503: {"error":"RelationshipPolicyUnavailable"}'
		};

		const workerApi = {
			async throwPlainPayload() {
				throw opfsPayload;
			},
			async throwStructuredError() {
				throw new WasmStructuredError(protocolPayload);
			},
			async throwNestedStructuredError() {
				const inner = new WasmStructuredError(protocolPayload);
				const middle = new Error('worker wrapper', { cause: inner });
				throw new Error('outer wrapper', { cause: middle });
			},
			async throwWasmTrap() {
				throw new WebAssembly.RuntimeError('unreachable');
			}
		};

		const channel = new MessageChannel();
		try {
			const workerEp = nodePortToComlinkEndpoint(channel.port1);
			const clientEp = nodePortToComlinkEndpoint(channel.port2);
			expose(workerApi, workerEp);
			const remote = wrap<typeof workerApi>(clientEp);

			await assert.rejects(
				() => remote.throwPlainPayload(),
				(err: unknown) => {
					assert.ok(err instanceof WasmStructuredError);
					const extracted = extractWasmErrorPayload(err);
					assert.deepEqual(extracted, opfsPayload);
					assert.equal(err.code, 'DuplicateWorkerOwnership');
					assert.equal(err.category, 'storage');
					assert.equal(err.recoveryAction, 'close-duplicate-tabs');
					assert.equal(err.retryable, true);
					assert.equal(err.httpStatus, null);
					assert.equal(err.diagnostic, opfsPayload.diagnostic);
					assert.equal(err.message, 'DuplicateWorkerOwnership');
					return true;
				}
			);

			await assert.rejects(
				() => remote.throwStructuredError(),
				(err: unknown) => {
					assert.ok(err instanceof WasmStructuredError);
					const extracted = extractWasmErrorPayload(err);
					assert.deepEqual(extracted, protocolPayload);
					assert.equal(err.httpStatus, 503);
					return true;
				}
			);

			await assert.rejects(
				() => remote.throwNestedStructuredError(),
				(err: unknown) => {
					assert.ok(err instanceof WasmStructuredError);
					const extracted = extractWasmErrorPayload(err);
					assert.deepEqual(extracted, protocolPayload);
					assert.equal(err.code, 'RelationshipPolicyUnavailable');
					assert.equal(err.httpStatus, 503);
					return true;
				}
			);

			// WebAssembly.RuntimeError must remain recognizable by isWasmTrap.
			await assert.rejects(
				() => remote.throwWasmTrap(),
				(err: unknown) => {
					assert.equal(isWasmTrap(err), true);
					assert.equal(extractWasmErrorPayload(err), null);
					return true;
				}
			);
		} finally {
			channel.port1.close();
			channel.port2.close();
		}
	});

	it('handles circular cause chains safely and extracts legitimately nested typed payloads', () => {
		const errA = new Error('SQLite error (5): wrapper A') as Error & { cause?: unknown };
		const errB = new Error('SQLite error (5): wrapper B', { cause: errA }) as Error & {
			cause?: unknown;
		};
		errA.cause = errB;

		const selfRef = new Error('self-referential wrapper') as Error & { cause?: unknown };
		selfRef.cause = selfRef;

		assert.equal(extractWasmErrorPayload(errA), null);
		assert.equal(extractWasmErrorPayload(selfRef), null);

		const origErr = console.error;
		const origWarn = console.warn;
		console.error = () => {};
		console.warn = () => {};
		try {
			const presentedCycle = presentError(errA, { context: 'general' });
			assertNoTechnicalLeak(presentedCycle.message);
			assert.doesNotMatch(presentedCycle.message, /wrapper A|wrapper B/i);

			const presentedOpaqueCycle = presentError(
				(() => {
					const a = new Error('unrecognized opaque cycle A') as Error & { cause?: unknown };
					const b = new Error('unrecognized opaque cycle B', { cause: a }) as Error & {
						cause?: unknown;
					};
					a.cause = b;
					return a;
				})(),
				{ context: 'general' }
			);
			assert.equal(presentedOpaqueCycle.code, null);
			assert.equal(presentedOpaqueCycle.message, 'Something went wrong. Try again.');
			assertNoTechnicalLeak(presentedOpaqueCycle.message);
		} finally {
			console.error = origErr;
			console.warn = origWarn;
		}

		const nestedPayload: WasmErrorPayload = {
			code: 'OpfsLockContention',
			category: 'storage',
			recoveryAction: 'close-duplicate-tabs',
			retryable: true,
			httpStatus: null,
			diagnostic: 'SQLite error (5): multipleciphers-opfs-sahpool-mc busy'
		};
		const wrappedTyped = new Error('outer wrapper', {
			cause: new Error('inner wrapper', { cause: nestedPayload })
		});

		assert.deepEqual(extractWasmErrorPayload(wrappedTyped), nestedPayload);
		const presentedNested = presentError(wrappedTyped, {
			context: 'onboarding',
			logDiagnostics: false
		});
		assert.equal(presentedNested.code, 'OpfsLockContention');
		assert.equal(presentedNested.recoveryAction, 'close-duplicate-tabs');
		assert.match(presentedNested.message, /other.*tabs/i);
		assertNoTechnicalLeak(presentedNested.message);
	});

	it('rejects malformed objects in isWasmErrorPayload', () => {
		assert.equal(isWasmErrorPayload(null), false);
		assert.equal(isWasmErrorPayload('error'), false);
		assert.equal(isWasmErrorPayload({ code: '', category: 'storage' }), false);
		assert.equal(
			isWasmErrorPayload({
				code: 'Foo',
				category: 'unknown-cat',
				recoveryAction: 'retry',
				retryable: true,
				httpStatus: null,
				diagnostic: 'diag'
			}),
			false
		);
	});
});

describe('Centralized error presenter safety and fallbacks', () => {
	it('maps all 4 distinct OPFS/Web Locks codes and SQLite errors to plain-language guidance', () => {
		const cases: Array<{
			code: string;
			recoveryAction: WasmErrorPayload['recoveryAction'];
			match: RegExp;
		}> = [
			{
				code: 'WebLocksUnavailable',
				recoveryAction: 'check-storage',
				match: /browser storage|privacy settings/i
			},
			{
				code: 'DuplicateWorkerOwnership',
				recoveryAction: 'close-duplicate-tabs',
				match: /duplicate.*tabs/i
			},
			{
				code: 'OpfsLockContention',
				recoveryAction: 'close-duplicate-tabs',
				match: /other.*tabs/i
			},
			{
				code: 'OpfsPoolInitFailed',
				recoveryAction: 'check-storage',
				match: /browser storage/i
			},
			{
				code: 'SqliteError',
				recoveryAction: 'check-storage',
				match: /duplicate tabs|browser storage/i
			}
		];

		for (const c of cases) {
			const err = new WasmStructuredError({
				code: c.code,
				category: 'storage',
				recoveryAction: c.recoveryAction,
				retryable: c.code !== 'WebLocksUnavailable',
				httpStatus: null,
				diagnostic: `SQLite error (5): multipleciphers-opfs-sahpool-mc failed for ${c.code}`
			});
			const presented = presentOnboardingError(err);
			assert.equal(presented.code, c.code);
			assert.match(presented.message, c.match);
			assertNoTechnicalLeak(presented.message);
		}
	});

	it('never leaks raw diagnostic text for unknown or malformed errors', () => {
		const malformedInputs: unknown[] = [
			undefined,
			null,
			42,
			{},
			{ weird: 'object' },
			new Error('SQLite error (14): unable to open multipleciphers-opfs-sahpool-mc'),
			new Error(
				'POST /xrpc/blue.catbird.chat.sendMessage returned HTTP 400: {"error":"BrandNewServerCode","detail":"secret stack"}'
			),
			new Error('unrecognized low-level rust panic detail 0xdeadbeef'),
			new WasmStructuredError({
				code: 'UnmappedFutureCode',
				category: 'internal',
				recoveryAction: 'none',
				retryable: false,
				httpStatus: null,
				diagnostic: 'SQLITE_CORRUPT: btree page 0x1234 in multipleciphers-opfs-sahpool-mc'
			})
		];

		const origErr = console.error;
		const origWarn = console.warn;
		console.error = () => {};
		console.warn = () => {};
		try {
			for (const input of malformedInputs) {
				const general = presentError(input, { context: 'general' });
				assertNoTechnicalLeak(general.message);
				assert.doesNotMatch(general.message, /0xdeadbeef|0x1234|BrandNewServerCode|secret stack/i);

				const backup = presentBackupError(input);
				assertNoTechnicalLeak(backup.message);
				assert.doesNotMatch(backup.message, /0xdeadbeef|0x1234|BrandNewServerCode|secret stack/i);

				const onboarding = presentOnboardingError(input);
				assertNoTechnicalLeak(onboarding.message);
				assert.doesNotMatch(
					onboarding.message,
					/0xdeadbeef|0x1234|BrandNewServerCode|secret stack/i
				);

				const conn = presentConnectionError(input);
				assertNoTechnicalLeak(conn.message);
				assert.doesNotMatch(conn.message, /0xdeadbeef|0x1234|BrandNewServerCode|secret stack/i);
			}
		} finally {
			console.error = origErr;
			console.warn = origWarn;
		}
	});

	it('detects WASM traps and returns WASM_TRAP_MESSAGE', () => {
		const trap = new WebAssembly.RuntimeError('unreachable');
		const presented = presentOnboardingError(trap);
		assert.equal(presented.code, 'WasmTrap');
		assert.equal(presented.retryable, true);
		assert.equal(presented.message, WASM_TRAP_MESSAGE);
	});

	it('returns plain fallback strings for prototype-key codes in both structured and legacy errors across all four presenters', () => {
		const prototypeCodes = ['constructor', 'toString', 'valueOf', 'hasOwnProperty'];
		const presenters: Array<{
			name: string;
			expectedFallback: string;
			present: (err: unknown) => ReturnType<typeof presentError>;
		}> = [
			{
				name: 'presentError (general)',
				expectedFallback: 'Something went wrong. Try again.',
				present: (err) => presentError(err, { context: 'general' })
			},
			{
				name: 'presentError (invite-link override table)',
				expectedFallback: 'Could not complete this invite link action.',
				present: (err) => presentError(err, { context: 'invite-link' })
			},
			{
				name: 'presentOnboardingError',
				expectedFallback:
					'We could not finish setting up Catbird Chat. Check your connection and try again.',
				present: (err) => presentOnboardingError(err)
			},
			{
				name: 'presentBackupError',
				expectedFallback:
					'Something went wrong with your encrypted backup. Check your connection and try again.',
				present: (err) => presentBackupError(err)
			},
			{
				name: 'presentConnectionError',
				expectedFallback: 'Connection interrupted. Try reconnecting.',
				present: (err) => presentConnectionError(err)
			}
		];

		for (const code of prototypeCodes) {
			const structured = new WasmStructuredError({
				code,
				category: 'internal',
				recoveryAction: 'none',
				retryable: false,
				httpStatus: null,
				diagnostic: `SYNTHETIC_DIAGNOSTIC_${code}_SECRET_BODY`
			});
			const legacyHttp = new Error(
				`POST /xrpc/blue.catbird.chat.sendMessage returned HTTP 400: {"error":"${code}","message":"SECRET_HTTP_BODY_${code}"}`
			);

			for (const presenter of presenters) {
				for (const err of [structured, legacyHttp]) {
					const presented = presenter.present(err);
					assert.equal(
						typeof presented.message,
						'string',
						`${presenter.name} must return a string message for code ${code}`
					);
					assert.equal(
						presented.message,
						presenter.expectedFallback,
						`${presenter.name} must return the plain fallback for unknown code ${code}`
					);
					assertNoTechnicalLeak(presented.message);
					assert.doesNotMatch(presented.message, /SYNTHETIC_DIAGNOSTIC|SECRET_HTTP_BODY/);
				}
			}
		}
	});

	it('keeps raw diagnostics, HTTP bodies, and raw error objects out of default production console logging while preserving explicit development diagnostics', () => {
		const syntheticDiagnostic =
			'SYNTHETIC_WASM_DIAGNOSTIC_TOKEN_9f8e7d POST /xrpc/blue.catbird.chat.sendMessage returned HTTP 500: {"secret":"http-body-leak"}';
		const syntheticHttpBody =
			'POST /xrpc/blue.catbird.chat.createConversation returned HTTP 400: {"error":"UnmappedBrandNewCode","body":"SYNTHETIC_HTTP_BODY_LEAK"}';
		const rawOpaqueError = new Error(
			'SYNTHETIC_RAW_ERROR_OBJECT_LEAK_12345 unexpected panic 0xdeadbeef'
		);
		const mappedLegacyStorageError = new Error(
			'SQLite error (5): SYNTHETIC_LEGACY_DIAGNOSTIC opfs-sahpool busy'
		);

		const samples: unknown[] = [
			new WasmStructuredError({
				code: 'OpfsLockContention',
				category: 'storage',
				recoveryAction: 'close-duplicate-tabs',
				retryable: true,
				httpStatus: null,
				diagnostic: syntheticDiagnostic
			}),
			new WasmStructuredError({
				code: 'UnmappedFutureCode',
				category: 'internal',
				recoveryAction: 'none',
				retryable: false,
				httpStatus: null,
				diagnostic: syntheticDiagnostic
			}),
			new WasmStructuredError({
				code: 'constructor',
				category: 'internal',
				recoveryAction: 'none',
				retryable: false,
				httpStatus: null,
				diagnostic: syntheticDiagnostic
			}),
			new Error(syntheticHttpBody),
			rawOpaqueError,
			mappedLegacyStorageError
		];

		const origWarn = console.warn;
		const origError = console.error;
		const warnCalls: unknown[][] = [];
		const errorCalls: unknown[][] = [];
		console.warn = (...args: unknown[]) => {
			warnCalls.push(args);
		};
		console.error = (...args: unknown[]) => {
			errorCalls.push(args);
		};

		try {
			// 6 samples x 4 presenters = 24 default production calls must not write diagnostics, HTTP bodies, or raw error objects.
			for (const sample of samples) {
				assertNoTechnicalLeak(presentError(sample).message);
				assertNoTechnicalLeak(presentOnboardingError(sample).message);
				assertNoTechnicalLeak(presentBackupError(sample).message);
				assertNoTechnicalLeak(presentConnectionError(sample).message);
			}

			assert.equal(
				warnCalls.length,
				0,
				`Expected 0 console.warn calls in default production logging, got ${warnCalls.length}`
			);
			assert.equal(
				errorCalls.length,
				0,
				`Expected 0 console.error calls in default production logging, got ${errorCalls.length}`
			);

			// Explicit development diagnostics (`logDiagnostics: true`) remain available across all four presenters.
			presentError(samples[0], { context: 'general', logDiagnostics: true });
			presentOnboardingError(samples[0], { logDiagnostics: true });
			presentBackupError(samples[0], undefined, { logDiagnostics: true });
			presentConnectionError(samples[0], { logDiagnostics: true });
			presentError(mappedLegacyStorageError, { context: 'general', logDiagnostics: true });
			presentError(rawOpaqueError, { context: 'general', logDiagnostics: true });

			assert.equal(warnCalls.length, 5);
			for (const call of warnCalls.slice(0, 4)) {
				assert.equal(call[0], '[catmos] Structured WASM error:');
				assert.equal((call[1] as { diagnostic?: string }).diagnostic, syntheticDiagnostic);
			}
			assert.equal(warnCalls[4][0], '[catmos] Mapped runtime error:');
			assert.equal(
				(warnCalls[4][1] as { diagnostic?: string }).diagnostic,
				mappedLegacyStorageError.message
			);
			assert.equal(errorCalls.length, 1);
			assert.equal(errorCalls[0][0], '[catmos] Unexpected runtime error:');
			assert.equal((errorCalls[0][1] as { error?: unknown }).error, rawOpaqueError);
		} finally {
			console.warn = origWarn;
			console.error = origError;
		}
	});
});

describe('Typed recoveryAction, chat-errors, enrollment, and UI surfaces', () => {
	it('reads recoveryAction directly from WasmErrorPayload and ignores retired catmos-recovery prefix', () => {
		const reauth = recoveryNotice(
			new WasmStructuredError({
				code: 'Unauthorized',
				category: 'auth',
				recoveryAction: 'reauthenticate',
				retryable: false,
				httpStatus: 401,
				diagnostic: 'HTTP 401 {"error":"ExpiredToken"}'
			})
		);
		assert.equal(reauth.category, 'reauthenticate');
		assertNoTechnicalLeak(reauth.message);

		const rebind = recoveryNotice(
			new WasmStructuredError({
				code: 'DeviceBindingError',
				category: 'auth',
				recoveryAction: 'rebind',
				retryable: false,
				httpStatus: 403,
				diagnostic: 'DPoP thumbprint mismatch for signer'
			})
		);
		assert.equal(rebind.category, 'rebind');
		assertNoTechnicalLeak(rebind.message);

		const accessEnded = recoveryNotice(
			new WasmStructuredError({
				code: 'RemovedFromConversation',
				category: 'protocol',
				recoveryAction: 'access-ended',
				retryable: false,
				httpStatus: 403,
				diagnostic:
					'POST /xrpc/blue.catbird.chat.sendMessage returned HTTP 403: {"error":"RemovedFromConversation"}'
			})
		);
		assert.equal(accessEnded.category, 'access-ended');
		assertNoTechnicalLeak(accessEnded.message);

		// Retired prefix is no longer parsed; falls back safely.
		const origErr = console.error;
		console.error = () => {};
		try {
			const legacyPrefix = recoveryNotice('catmos-recovery:reauthenticate:raw internal token');
			assert.equal(legacyPrefix.category, 'retry');
			assert.doesNotMatch(legacyPrefix.message, /catmos-recovery|raw internal token/);
		} finally {
			console.error = origErr;
		}
	});

	it('updates connection store with typed recoveryAction and safe message', () => {
		connection.reset();
		connection.setDisconnected(
			new WasmStructuredError({
				code: 'EpochMismatch',
				category: 'protocol',
				recoveryAction: 'rejoin',
				retryable: true,
				httpStatus: 409,
				diagnostic: 'Epoch mismatch: local=4, remote=9'
			})
		);
		const snap = get(connection);
		assert.equal(snap.state, 'error');
		assert.equal(snap.category, 'rejoin');
		assert.ok(snap.lastError);
		assertNoTechnicalLeak(snap.lastError);
		assert.doesNotMatch(snap.lastError, /local=4|remote=9/);
		connection.reset();
	});

	it('reads protocol codes directly from WasmErrorPayload.code in chat-errors.ts', () => {
		const inviteErr = new WasmStructuredError({
			code: 'InviteLinkRevoked',
			category: 'protocol',
			recoveryAction: 'none',
			retryable: false,
			httpStatus: 410,
			diagnostic: 'opaque internal text without code name'
		});
		assert.equal(chatErrorCode(inviteErr), 'InviteLinkRevoked');
		const inviteDesc = describeInviteLinkError(inviteErr);
		assert.equal(inviteDesc.code, 'InviteLinkRevoked');
		assert.match(inviteDesc.message, /revoked by a group admin/i);
		assertNoTechnicalLeak(inviteDesc.message);

		const createErr = new WasmStructuredError({
			code: 'NotFollowedByRecipient',
			category: 'protocol',
			recoveryAction: 'none',
			retryable: false,
			httpStatus: 403,
			diagnostic: 'opaque internal text'
		});
		const createDesc = describeCreateConversationError(createErr, 'direct');
		assert.equal(createDesc.code, 'NotFollowedByRecipient');
		assert.match(createDesc.message, /^This person only accepts/);
		assertNoTechnicalLeak(createDesc.message);

		const chatDesc = describeChatError(
			new WasmStructuredError({
				code: 'OpfsPoolInitFailed',
				category: 'storage',
				recoveryAction: 'check-storage',
				retryable: true,
				httpStatus: null,
				diagnostic: 'sahpool::install failed'
			})
		);
		assert.equal(chatDesc.code, 'OpfsPoolInitFailed');
		assertNoTechnicalLeak(chatDesc.message);
	});

	it('classifies typed InsufficientPermissions as blocked_scopes in enrollmentFailure and isScopeRefusal', () => {
		const scopeErr = new WasmStructuredError({
			code: 'InsufficientPermissions',
			category: 'auth',
			recoveryAction: 'reauthenticate',
			retryable: false,
			httpStatus: 403,
			diagnostic: 'Insufficient permissions: space:blue.catbird.partridge.mailbox?action=create'
		});
		assert.equal(isScopeRefusal(scopeErr), true);
		const result = enrollmentFailure('did:plc:abcdefghijklmnopqrstuvwx', scopeErr);
		assert.equal(result.state, 'blocked_scopes');
		assert.equal(result.message, SCOPE_REFUSAL_MESSAGE);
		assertNoTechnicalLeak(result.message ?? '');
	});

	it('routes OPFS errors through enrollmentFailure and plainBackupMessage with safe copy', () => {
		const opfsErr = new WasmStructuredError({
			code: 'OpfsLockContention',
			category: 'storage',
			recoveryAction: 'close-duplicate-tabs',
			retryable: true,
			httpStatus: null,
			diagnostic: 'SQLite error (5): Protected OPFS storage lock was released during acquisition'
		});
		const enrolled = enrollmentFailure('did:plc:abcdefghijklmnopqrstuvwx', opfsErr);
		assert.equal(enrolled.state, 'error');
		assert.ok(enrolled.message);
		assert.match(enrolled.message, /tabs/i);
		assertNoTechnicalLeak(enrolled.message);

		const backupMsg = plainBackupMessage(opfsErr);
		assert.match(backupMsg, /tabs/i);
		assertNoTechnicalLeak(backupMsg);
	});

	it('audits UI components for centralized error presentation and zero raw errorBanner assignments', () => {
		const backupTab = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/settings/BackupSettingsTab.svelte'),
			'utf8'
		);
		const backupRoute = fs.readFileSync(
			path.join(SRC_ROOT, 'routes/settings/backup/+page.svelte'),
			'utf8'
		);
		const blockedCard = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/welcome/BlockedCard.svelte'),
			'utf8'
		);
		const connectionStatus = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/ConnectionStatus.svelte'),
			'utf8'
		);
		const recoverySrc = fs.readFileSync(path.join(SRC_ROOT, 'lib/recovery.ts'), 'utf8');

		for (const src of [backupTab, backupRoute]) {
			assert.doesNotMatch(src, /errorBanner\s*=\s*String\(/);
			assert.doesNotMatch(src, /errorBanner\s*=\s*\w+\.message/);
			assert.doesNotMatch(src, /errorBanner\s*=\s*err\s+instanceof\s+Error/);
		}
		assert.ok(blockedCard.includes('presentOnboardingError'));
		assert.ok(connectionStatus.includes('presentConnectionError'));
		assert.equal(
			connectionStatus.includes('humanizeWasmError'),
			false,
			'ConnectionStatus.svelte must not reference removed humanizeWasmError'
		);
		assert.match(
			connectionStatus,
			/\$connection\.category === 'reauthenticate' && \$auth\.error\?\.trim\(\)[\s\S]*?presentConnectionError\(\$auth\.error\.trim\(\)/,
			'ConnectionStatus.svelte must format $auth.error with presentConnectionError'
		);
		assert.match(
			connectionStatus,
			/presentConnectionError\(raw,\s*\{\s*allowSafePlainMessage:\s*true\s*\}\)/,
			'ConnectionStatus.svelte must format $connection.lastError with presentConnectionError'
		);
		assert.ok(!recoverySrc.includes('catmos-recovery:'));
		assert.equal(containsRawTechnicalDetails('SQLite error (5): database is locked'), true);
		assert.equal(containsRawTechnicalDetails('Close duplicate tabs and try again.'), false);
	});

	it('preserves safe auth-error messages while sanitizing traps and raw errors in ConnectionStatus detail presentation', () => {
		const accountMismatch =
			'Signed in with a different Bluesky account. Sign in with the same account to resume, or sign out in Settings to switch accounts.';
		assert.equal(
			presentConnectionError(accountMismatch, { allowSafePlainMessage: true }).message,
			accountMismatch
		);
		assert.equal(
			presentConnectionError('OAuth authentication failed', { allowSafePlainMessage: true })
				.message,
			'OAuth authentication failed'
		);
		assert.equal(
			presentConnectionError('RuntimeError: unreachable', { allowSafePlainMessage: true }).message,
			WASM_TRAP_MESSAGE
		);

		const origErr = console.error;
		const origWarn = console.warn;
		console.error = () => {};
		console.warn = () => {};
		try {
			const rawTech = presentConnectionError(
				'POST /xrpc/com.atproto.server.refreshSession returned HTTP 500 {"error":"InternalError"}',
				{ allowSafePlainMessage: true }
			);
			assertNoTechnicalLeak(rawTech.message);
			assert.doesNotMatch(rawTech.message, /\/xrpc\/|HTTP 500|InternalError/);

			const rawSqlite = presentConnectionError('SQLite error (5): database is locked', {
				allowSafePlainMessage: true
			});
			assertNoTechnicalLeak(rawSqlite.message);
		} finally {
			console.error = origErr;
			console.warn = origWarn;
		}
	});
});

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

describe('Recovery presence worker and browser API fallback with structured errors', () => {
	const DID = 'did:plc:recoverypresenceerr01';
	const OWN_DEVICE = '22222222-2222-4222-8222-222222222222';
	const FULL = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];
	const BASE_STATUS = {
		backup_enabled: true,
		archive_established: false,
		mailbox_space_uri: `at:space://${DID}/blue.catbird.partridge.mailbox/self`,
		epoch_seq: 0,
		has_recovery_code: false,
		has_passkey_prf: false,
		current_device_id: OWN_DEVICE,
		active_device_ids: [OWN_DEVICE]
	};

	async function mountRealWorkerOverComlink(
		mode: 'missing' | 'failing',
		failingPayload?: WasmErrorPayload
	): Promise<{
		remote: Remote<WorkerApi>;
		cleanup: () => void;
	}> {
		registerWasmErrorTransferHandler();
		let workerApi!: WorkerApi;
		const didHash = await accountDidHashHex(DID);

		class MissingPresenceWasmMlsClient {
			accountDid() {
				return DID;
			}
			accountDidHash() {
				return didHash;
			}
			setAuthToken() {}
			currentDeviceId() {
				return OWN_DEVICE;
			}
			localStateWasReset() {
				return false;
			}
			async enrollDevice() {
				return BASE_STATUS;
			}
			labyrinthStatus() {
				return BASE_STATUS;
			}
			isDeviceRecordPending() {
				return false;
			}
			isDevicePendingApproval() {
				return false;
			}
			async listDevices() {
				return [
					{
						device_id: OWN_DEVICE,
						status: 'active',
						pending_approval: false,
						is_current_device: true
					}
				];
			}
			async sync() {
				return { synced: 0 };
			}
			async replenishKeyPackages() {
				return 0;
			}
			async retireCurrentDevice() {}
			listConversations() {
				return [];
			}
			listDirectRequests() {
				return [];
			}
			close() {}
			static async openAsync() {
				return new MissingPresenceWasmMlsClient();
			}
		}

		class FailingPresenceWasmMlsClient extends MissingPresenceWasmMlsClient {
			async labyrinthRecoveryPresence(): Promise<unknown> {
				throw failingPayload;
			}
			static override async openAsync() {
				return new FailingPresenceWasmMlsClient();
			}
		}

		const bindingsKey = `__catmosRecoveryPresenceErr_${mode}_${Date.now()}`;
		Object.assign(globalThis, {
			[bindingsKey]: {
				capture: (api: WorkerApi) => {
					workerApi = api;
				},
				WasmMlsClient:
					mode === 'missing' ? MissingPresenceWasmMlsClient : FailingPresenceWasmMlsClient
			}
		});

		const modules: Record<string, string> = {
			comlink: `export const expose = globalThis[${JSON.stringify(bindingsKey)}].capture;`,
			'catbird-mls-web': `
				export default async function init() {}
				export function catbird_mls_chat_data_generation() { return '2026-12-pq0010'; }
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
			await import(`../src/lib/mls-worker.ts?recoveryPresenceErr=${mode}&t=${Date.now()}`);
		} finally {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, bindingsKey);
		}

		const exposedApi: WorkerApi = {
			...workerApi,
			oauthPdsExchange: async () => ({
				status: 400,
				contentType: 'application/json',
				headers: [['content-type', 'application/json']],
				body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
			})
		};

		const channel = new MessageChannel();
		expose(exposedApi, nodePortToComlinkEndpoint(channel.port1));
		const remote = wrap<WorkerApi>(nodePortToComlinkEndpoint(channel.port2));
		return {
			remote,
			cleanup: () => {
				channel.port1.close();
				channel.port2.close();
			}
		};
	}

	async function withBrowserEnv(run: () => Promise<void>): Promise<void> {
		const origLocalStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
		const origSessionStorage = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage');
		const origWarn = console.warn;
		const origError = console.error;
		Object.defineProperty(globalThis, 'localStorage', {
			value: new MemoryStorage(),
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: new MemoryStorage(),
			configurable: true,
			writable: true
		});
		console.warn = () => {};
		console.error = () => {};
		resetKeyStoreMemoryFallbackForTests();
		resetChatEnrollment();
		__setRecoveryPresenceTimeoutMsForTests(null);
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.test',
			pds: 'https://pds.test',
			grantedScopes: FULL
		});
		try {
			await run();
		} finally {
			console.warn = origWarn;
			console.error = origError;
			__setRecoveryPresenceTimeoutMsForTests(null);
			await logout().catch(() => {});
			__setWorkerFactoryForTests(null);
			resetChatEnrollment();
			if (origLocalStorage) {
				Object.defineProperty(globalThis, 'localStorage', origLocalStorage);
			} else {
				Reflect.deleteProperty(globalThis, 'localStorage');
			}
			if (origSessionStorage) {
				Object.defineProperty(globalThis, 'sessionStorage', origSessionStorage);
			} else {
				Reflect.deleteProperty(globalThis, 'sessionStorage');
			}
		}
	}

	it('returns null and fails open when the optional labyrinthRecoveryPresence export is missing', async () => {
		await withBrowserEnv(async () => {
			const { remote, cleanup } = await mountRealWorkerOverComlink('missing');
			try {
				__setWorkerFactoryForTests(() => ({
					worker: remote,
					rawWorker: { terminate() {} }
				}));

				const enrollment = await ensureChatEnrolled(DID, FULL);
				assert.equal(enrollment.state, 'active');
				assert.equal(enrollment.firstDevice, true);
				assert.equal(enrollment.recoveryPresence, undefined);

				const presence = await getLabyrinthRecoveryPresence(DID);
				assert.equal(presence, null);
			} finally {
				await logout().catch(() => {});
				__setWorkerFactoryForTests(null);
				cleanup();
			}
		});
	});

	it('preserves structured WasmErrorPayload across Comlink and fails open when exported labyrinthRecoveryPresence throws', async () => {
		const presencePayload: WasmErrorPayload = {
			code: 'RelationshipPolicyUnavailable',
			category: 'network',
			recoveryAction: 'retry',
			retryable: true,
			httpStatus: 503,
			diagnostic:
				'Internal error: GET /xrpc/blue.catbird.mlsChat.getRecoveryPresence returned HTTP 503: {"error":"RelationshipPolicyUnavailable"}'
		};

		await withBrowserEnv(async () => {
			const { remote, cleanup } = await mountRealWorkerOverComlink('failing', presencePayload);
			try {
				__setWorkerFactoryForTests(() => ({
					worker: remote,
					rawWorker: { terminate() {} }
				}));

				// Enrollment catches the failing recovery presence probe and fails open to device-list classification.
				const enrollment = await ensureChatEnrolled(DID, FULL);
				assert.equal(enrollment.state, 'active');
				assert.equal(enrollment.firstDevice, true);
				assert.equal(enrollment.recoveryPresence, undefined);

				// Direct browser API call preserves the structured WasmErrorPayload across Comlink without leaking raw diagnostics in presentation.
				await assert.rejects(
					() => getLabyrinthRecoveryPresence(DID),
					(err: unknown) => {
						assert.ok(err instanceof WasmStructuredError);
						assert.deepEqual(extractWasmErrorPayload(err), presencePayload);
						assert.equal(err.code, 'RelationshipPolicyUnavailable');
						assert.equal(err.httpStatus, 503);
						const presented = presentOnboardingError(err);
						assertNoTechnicalLeak(presented.message);
						assert.doesNotMatch(presented.message, /\/xrpc\/|HTTP 503/);
						return true;
					}
				);
			} finally {
				await logout().catch(() => {});
				__setWorkerFactoryForTests(null);
				cleanup();
			}
		});
	});
});
