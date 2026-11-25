import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import AuthScreen from '$lib/components/AuthScreen.svelte';
import UserSearch from '$lib/components/UserSearch.svelte';
import Composer from '$lib/components/Composer.svelte';
import MessageBubble from '$lib/components/MessageBubble.svelte';
import QuarantineBanner from '$lib/components/QuarantineBanner.svelte';
import { auth, resetSession } from '$lib/stores/auth';
import { messages } from '$lib/stores/messages';
import { registerDevTransport, type Message, type QuarantineState } from '$lib/wasm';

function ensureDialogPolyfill() {
	if (typeof HTMLDialogElement === 'undefined') return;
	if (!HTMLDialogElement.prototype.showModal) {
		HTMLDialogElement.prototype.showModal = function showModal(this: HTMLDialogElement) {
			this.setAttribute('open', '');
		};
	}
	if (!HTMLDialogElement.prototype.close) {
		HTMLDialogElement.prototype.close = function close(
			this: HTMLDialogElement,
			returnValue?: string
		) {
			if (returnValue !== undefined) {
				this.returnValue = returnValue;
			}
			this.removeAttribute('open');
			this.dispatchEvent(new Event('close'));
		};
	}
}

describe('Svelte 5 component regression tests', () => {
	beforeEach(() => {
		ensureDialogPolyfill();
		localStorage.clear();
		sessionStorage.clear();
		registerDevTransport(null);
		resetSession();
	});

	afterEach(() => {
		cleanup();
		registerDevTransport(null);
		resetSession();
		vi.restoreAllMocks();
	});

	describe('AuthScreen', () => {
		it('renders an accessible label, rejects whitespace and email without calling startLogin, and trims valid handles', async () => {
			const startLoginSpy = vi.fn(async () => {});
			registerDevTransport({ startLogin: startLoginSpy });

			render(AuthScreen);

			const input = screen.getByLabelText('Bluesky handle or DID') as HTMLInputElement;
			expect(input).toHaveAttribute('id', 'login-handle');
			const submitBtn = screen.getByRole('button', { name: 'Sign in with Bluesky' });

			// Reject whitespace-only input inline
			await fireEvent.input(input, { target: { value: '   ' } });
			await fireEvent.click(submitBtn);
			expect(startLoginSpy).not.toHaveBeenCalled();
			expect(screen.getByRole('alert')).toHaveTextContent(/handle or did/i);
			expect(input).toHaveAttribute('aria-invalid', 'true');

			// Reject email addresses inline
			await fireEvent.input(input, { target: { value: 'alice@example.com' } });
			await fireEvent.click(submitBtn);
			expect(startLoginSpy).not.toHaveBeenCalled();
			expect(screen.getByRole('alert')).toHaveTextContent(/not an email/i);

			// Trim and strip leading @ on a valid handle
			await fireEvent.input(input, { target: { value: '  @Alice.Bsky.Social  ' } });
			await fireEvent.click(submitBtn);
			await waitFor(() => {
				expect(startLoginSpy).toHaveBeenCalledTimes(1);
			});
			expect(startLoginSpy).toHaveBeenCalledWith('alice.bsky.social');
		});
	});

	describe('UserSearch', () => {
		it('renders remove-chip buttons with type="button" so clicking them does not submit an enclosing form', async () => {
			const form = document.createElement('form');
			const onSubmit = vi.fn((e: Event) => e.preventDefault());
			form.addEventListener('submit', onSubmit);
			document.body.appendChild(form);

			render(UserSearch, {
				target: form,
				props: {
					selected: [
						{
							did: 'did:plc:maya0002',
							handle: 'maya.catbird.blue',
							displayName: 'Maya Lin'
						}
					]
				}
			});

			const removeBtn = screen.getByRole('button', { name: 'Remove Maya Lin' });
			expect(removeBtn).toHaveAttribute('type', 'button');

			await fireEvent.click(removeBtn);
			expect(onSubmit).not.toHaveBeenCalled();
			expect(screen.queryByRole('button', { name: 'Remove Maya Lin' })).toBeNull();

			form.remove();
		});
	});

	describe('Composer', () => {
		it('blocks submit and drag-and-drop when disabled (quarantine lock)', async () => {
			const sendMessageSpy = vi.fn(async () => {
				throw new Error('Should not send while disabled');
			});
			const sendImageSpy = vi.fn(async () => {
				throw new Error('Should not send image while disabled');
			});
			registerDevTransport({ sendMessage: sendMessageSpy, sendImage: sendImageSpy });

			const { container } = render(Composer, {
				props: {
					conversationId: 'convo-quarantined',
					disabled: true,
					disabledReason: 'This conversation is paused until its encryption session is reset.',
					onCancelReply: vi.fn()
				}
			});

			const textarea = screen.getByLabelText('Message') as HTMLTextAreaElement;
			const sendBtn = screen.getByRole('button', { name: 'Send message' });
			expect(textarea).toBeDisabled();
			expect(sendBtn).toBeDisabled();

			// Attempt direct form submission
			const form = container.querySelector('form')!;
			await fireEvent.submit(form);
			expect(sendMessageSpy).not.toHaveBeenCalled();

			// Attempt drag-and-drop of an image while disabled
			const dropTarget = screen.getByRole('region', { name: 'Message composer' });
			const imageFile = new File([new Uint8Array([1, 2, 3])], 'test.png', {
				type: 'image/png'
			});
			await fireEvent.drop(dropTarget, {
				dataTransfer: {
					files: [imageFile],
					items: [{ kind: 'file', type: 'image/png', getAsFile: () => imageFile }]
				}
			});

			expect(screen.queryByRole('region', { name: 'Staged image attachment' })).toBeNull();
			expect(sendImageSpy).not.toHaveBeenCalled();
		});

		it('ignores Enter during IME composition (isComposing or keyCode 229) and submits on normal Enter', async () => {
			auth.setUser({ did: 'did:plc:alice0001', handle: 'alice.bsky.social' });
			const sendMessageSpy = vi.fn(async (convoId: string, content: string): Promise<Message> => ({
				id: 'srv-1',
				conversationId: convoId,
				senderDid: 'did:plc:alice0001',
				senderHandle: 'alice.bsky.social',
				content,
				timestamp: new Date().toISOString(),
				sequenceNumber: 1,
				status: 'sent',
				messageType: 'text'
			}));
			registerDevTransport({ sendMessage: sendMessageSpy, sendTyping: async () => {} });

			render(Composer, {
				props: {
					conversationId: 'convo-ime',
					disabled: false,
					onCancelReply: vi.fn()
				}
			});

			const textarea = screen.getByLabelText('Message') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: 'こんにちは' } });

			// IME composing Enter must NOT submit
			await fireEvent.keyDown(textarea, { key: 'Enter', isComposing: true });
			expect(sendMessageSpy).not.toHaveBeenCalled();

			// Safari WebKit bug: keyCode 229 after compositionend must NOT submit
			await fireEvent.keyDown(textarea, { key: 'Enter', keyCode: 229, isComposing: false });
			expect(sendMessageSpy).not.toHaveBeenCalled();

			// Normal Enter submits cleanly
			await fireEvent.keyDown(textarea, { key: 'Enter', isComposing: false, shiftKey: false });
			await waitFor(() => {
				expect(sendMessageSpy).toHaveBeenCalledTimes(1);
			});
			expect(sendMessageSpy).toHaveBeenCalledWith('convo-ime', 'こんにちは');
		});
	});

	describe('MessageBubble', () => {
		it('renders own optimistic sending messages on the own side and exposes Retry/Remove on failed messages', async () => {
			const myDid = 'did:plc:alice0001';
			auth.setUser({ did: myDid, handle: 'alice.bsky.social' });

			const sendingMsg: Message = {
				id: 'temp-opt-1',
				conversationId: 'convo-1',
				senderDid: myDid,
				senderHandle: 'alice.bsky.social',
				content: 'Optimistic message in flight',
				timestamp: '2026-11-25T10:00:00.000Z',
				status: 'sending',
				messageType: 'text'
			};

			const { container, unmount } = render(MessageBubble, {
				props: { message: sendingMsg, clusterPosition: 'single', isGroup: true }
			});

			const article = container.querySelector('article.message-row');
			const bubble = container.querySelector('.bubble');
			expect(article).toHaveClass('own');
			expect(bubble).toHaveClass('own');
			expect(screen.getByText('Sending')).toBeInTheDocument();
			unmount();

			// Failed optimistic message renders Retry & Remove actions and invokes store mutations
			const sendMessageSpy = vi.fn(async (convoId: string, content: string): Promise<Message> => ({
				id: 'srv-retried',
				conversationId: convoId,
				senderDid: myDid,
				senderHandle: 'alice.bsky.social',
				content,
				timestamp: '2026-11-25T10:01:00.000Z',
				sequenceNumber: 2,
				status: 'sent',
				messageType: 'text'
			}));
			registerDevTransport({
				sendMessage: async () => {
					throw new Error('Temporary send failure');
				}
			});

			await messages.send('convo-1', 'Failed message body');
			const failedMsg = (get(messages).byConversation.get('convo-1') ?? [])[0];
			expect(failedMsg.status).toBe('failed');
			expect(failedMsg.senderDid).toBe(myDid);

			render(MessageBubble, {
				props: { message: failedMsg, clusterPosition: 'single', isGroup: false }
			});

			expect(screen.getByRole('alert')).toHaveTextContent('Not sent');
			const retryBtn = screen.getByRole('button', { name: 'Retry' });
			const removeBtn = screen.getByRole('button', { name: 'Remove' });
			expect(retryBtn).toBeInTheDocument();
			expect(removeBtn).toBeInTheDocument();

			// Clicking Retry re-sends through transport
			registerDevTransport({ sendMessage: sendMessageSpy });
			await fireEvent.click(retryBtn);
			await waitFor(() => {
				expect(sendMessageSpy).toHaveBeenCalledWith('convo-1', 'Failed message body');
			});

			// Seed a second failed message to verify Remove deletes it from the store
			registerDevTransport({
				sendMessage: async () => {
					throw new Error('Still offline');
				}
			});
			await messages.send('convo-1', 'Discard me');
			const failedToDelete = (get(messages).byConversation.get('convo-1') ?? []).find(
				(m) => m.status === 'failed'
			)!;
			cleanup();

			render(MessageBubble, {
				props: { message: failedToDelete, clusterPosition: 'single', isGroup: false }
			});

			await fireEvent.click(screen.getByRole('button', { name: 'Remove' }));
			expect(
				(get(messages).byConversation.get('convo-1') ?? []).some(
					(m) => m.id === failedToDelete.id
				)
			).toBe(false);
		});
	});

	describe('QuarantineBanner', () => {
		it('renders plain-English copy with zero em-dashes, technical details disclosure, and reset confirmation dialog', async () => {
			const confirmResetSpy = vi.fn(async () => {});
			const onResetComplete = vi.fn();
			registerDevTransport({
				confirmManualReset: confirmResetSpy,
				getProfiles: async () => []
			});

			const qState: QuarantineState = {
				reasonTag: 'repeated_framing_failures',
				sinceMs: Date.now() - 5 * 60 * 1000,
				suspectedDids: []
			};

			const { container } = render(QuarantineBanner, {
				props: {
					conversationId: 'convo-q',
					state: qState,
					onResetComplete
				}
			});

			// Plain-English banner text with zero em-dashes or spaced en-dashes
			expect(screen.getByText('Conversation paused')).toBeInTheDocument();
			expect(container.textContent ?? '').not.toMatch(/—| – /);

			// Technical details disclosure is present with reason tag & copy
			const details = container.querySelector('details');
			expect(details).not.toBeNull();
			expect(screen.getByText('Technical details')).toBeInTheDocument();
			expect(screen.getByText('repeated_framing_failures')).toBeInTheDocument();

			// Triggering Reset opens the native confirmation dialog with Cancel autofocused
			const triggerBtn = screen.getByRole('button', { name: 'Reset conversation' });
			await fireEvent.click(triggerBtn);

			const dialog = container.querySelector('dialog') as HTMLDialogElement;
			expect(dialog).toHaveAttribute('open');
			expect(screen.getByRole('heading', { name: 'Reset this conversation?' })).toBeInTheDocument();

			const cancelBtn = screen.getByRole('button', { name: 'Cancel' });
			expect(cancelBtn).toHaveAttribute('autofocus');

			// Confirming invokes confirmManualReset and onResetComplete
			const confirmButtons = screen.getAllByRole('button', { name: 'Reset conversation' });
			const dialogConfirmBtn = confirmButtons[confirmButtons.length - 1];
			await fireEvent.click(dialogConfirmBtn);

			await waitFor(() => {
				expect(confirmResetSpy).toHaveBeenCalledWith('convo-q');
			});
			expect(onResetComplete).toHaveBeenCalledTimes(1);
		});
	});
});
