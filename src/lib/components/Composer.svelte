<script lang="ts">
	import { onDestroy, tick } from 'svelte';
	import type { AudioAttachment, Message, PreparedImageUpload } from '#lib/wasm.ts';
	import * as api from '#lib/wasm.ts';
	import { stripDidFragment } from '#lib/did.ts';
	import { MAX_EDIT_REPLACEMENT_BYTES, utf8ByteLength } from '#lib/chat-payload.ts';
	import { mediaCache } from '#lib/media-cache.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { conversations, extractProjectedMessageText } from '#lib/stores/conversations.ts';
	import { messages } from '#lib/stores/messages.ts';
	import { drafts } from '#lib/stores/drafts.ts';
	import { profiles } from '#lib/stores/profiles.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import { focusAfterTick } from '#lib/utils/focus.ts';
	import {
		applyMentionSelection,
		buildLocalMentionCandidates,
		extractActiveMentionQuery,
		filterAndRankMentionCandidates,
		nextMentionIndex,
		type ActiveMentionQuery,
		type MentionCandidate
	} from '#lib/utils/mentions.ts';
	import Avatar from './Avatar.svelte';
	import EditPreview from './EditPreview.svelte';
	import Icon from './Icon.svelte';
	import ReplyPreview from './ReplyPreview.svelte';
	import VoicePlayer from './VoicePlayer.svelte';
	import VoiceRecorder, {
		MAX_VOICE_DURATION_MS,
		type RecordedVoicePayload
	} from './VoiceRecorder.svelte';

	const TYPING_IDLE_MS = 3000;
	const MAX_BLOB_BYTES = 10 * 1024 * 1024;
	const ACCEPTED_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];

	interface PendingImage {
		file: File;
		previewUrl: string;
		altText: string;
	}

	interface PendingVoice {
		data: Uint8Array;
		contentType: string;
		durationMs: number;
		waveform: number[];
		previewUrl: string;
		audio: AudioAttachment;
	}

	let {
		conversationId,
		replyTo = null,
		editingMessage = null,
		disabled = false,
		offline = false,
		disabledReason = null,
		onCancelReply,
		onCancelEdit
	}: {
		conversationId: string;
		replyTo?: Message | null;
		editingMessage?: Message | null;
		disabled?: boolean;
		offline?: boolean;
		disabledReason?: string | null;
		onCancelReply: () => void;
		onCancelEdit?: () => void;
	} = $props();

	let text = $state('');
	let pendingImage = $state<PendingImage | null>(null);
	let pendingVoice = $state<PendingVoice | null>(null);
	let isRecordingVoice = $state(false);
	let sending = $state(false);
	let uploadError = $state<string | null>(null);
	let isDragOver = $state(false);
	let dragCounter = 0;

	let formEl: HTMLFormElement | undefined = $state();
	let inputEl: HTMLTextAreaElement | undefined = $state();
	let voiceTriggerEl: HTMLButtonElement | undefined = $state();
	let pendingVoiceSendBtn: HTMLButtonElement | undefined = $state();
	let fileInputEl: HTMLInputElement | undefined = $state();
	let mentionListEl: HTMLDivElement | undefined = $state();

	let cursorPos = $state(0);
	let hasRangeSelection = $state(false);
	let isInputFocused = $state(false);
	let dismissedMentionStart = $state<number | null>(null);
	let mentionActiveIndex = $state(0);

	let isTyping = false;
	let idleTimer: ReturnType<typeof setTimeout> | null = null;
	let prevConvoId: string | null = null;
	let prevAccount: string | undefined;
	let imageAttempt: symbol | null = null;
	let composerSession = Symbol();
	let prevReplyId: string | null = null;
	let prevEditId: string | null = null;
	let stashedDraft: string | null = null;
	let lastMentionQueryKey = '';
	const ownedObjectUrls = new Set<string>();

	const MENTION_LISTBOX_ID = 'composer-mention-listbox';

	function mentionOptionId(index: number): string {
		return `composer-mention-option-${index}`;
	}

	const isEditing = $derived(Boolean(editingMessage));
	const editByteLength = $derived(isEditing ? utf8ByteLength(text.trim()) : 0);
	const editTooLong = $derived(isEditing && editByteLength > MAX_EDIT_REPLACEMENT_BYTES);
	// Older browser WASM builds only accept a plain caption on image messages.
	// Gate combined photo + reply sends on `capabilities.imageReplies`.
	const needsChoice = $derived(
		!isEditing && Boolean(replyTo && pendingImage && !api.getRuntimeCapabilities().imageReplies)
	);
	const choiceHint = $derived(needsChoice ? 'composer-photo-choice' : undefined);
	const offlineHint = $derived(offline && !disabled ? 'composer-offline-hint' : undefined);
	const disabledHint = $derived(disabled && disabledReason ? 'composer-disabled-hint' : undefined);
	const inputDescribedBy = $derived(
		[choiceHint, offlineHint, disabledHint].filter(Boolean).join(' ') || undefined
	);
	const sendBlocked = $derived(disabled || offline);
	const canSend = $derived(
		!sendBlocked &&
			!sending &&
			!needsChoice &&
			(isEditing
				? text.trim().length > 0 && !editTooLong
				: text.trim().length > 0 || pendingImage !== null || pendingVoice !== null)
	);

	// Strictly local mention candidates from the active encrypted group roster (zero network calls)
	let activeConversation = $derived(
		$conversations.items.find((item) => item.id === conversationId) ?? null
	);

	let fallbackHandlesByDid = $derived.by(() => {
		const map = new Map<string, string>();
		const convoMessages = $messages.byConversation.get(conversationId);
		if (!convoMessages) return map;
		for (const msg of convoMessages) {
			const bareDid = stripDidFragment(msg.senderDid);
			if (bareDid && msg.senderHandle && !map.has(bareDid)) {
				map.set(bareDid, msg.senderHandle);
			}
		}
		return map;
	});

	let localMentionCandidates = $derived(
		activeConversation
			? buildLocalMentionCandidates({
					memberDids: activeConversation.members,
					currentUserDid: $auth.user?.did,
					profilesCache: $profiles.cache,
					fallbackHandlesByDid
				})
			: []
	);

	let activeMention = $derived.by<ActiveMentionQuery | null>(() => {
		if (!isInputFocused || disabled || sending || isRecordingVoice || hasRangeSelection) {
			return null;
		}
		return extractActiveMentionQuery(text, cursorPos);
	});

	let mentionSuggestions = $derived.by<MentionCandidate[]>(() => {
		if (!activeMention) return [];
		if (dismissedMentionStart !== null && dismissedMentionStart === activeMention.startIndex) {
			return [];
		}
		return filterAndRankMentionCandidates(localMentionCandidates, activeMention.query);
	});

	let mentionOpen = $derived(mentionSuggestions.length > 0);

	let activeMentionOptionId = $derived(
		mentionOpen && mentionSuggestions[mentionActiveIndex]
			? mentionOptionId(mentionActiveIndex)
			: undefined
	);

	function createTrackedObjectUrl(source: Blob | File): string {
		const url = URL.createObjectURL(source);
		ownedObjectUrls.add(url);
		return url;
	}

	function releaseTrackedObjectUrl(url: string | null | undefined) {
		if (!url) return;
		ownedObjectUrls.delete(url);
	}

	function revokeTrackedObjectUrl(url: string | null | undefined) {
		if (!url) return;
		if (ownedObjectUrls.has(url)) {
			ownedObjectUrls.delete(url);
		}
		if (url.startsWith('blob:') && !mediaCache.ownsUrl(url)) {
			URL.revokeObjectURL(url);
		}
	}

	// Decoding a file can outlive the composer or finish after a round trip
	// to the same room. Only the original attempt may release its send lock.
	function cancelImageAttempt() {
		if (imageAttempt === null) return;
		imageAttempt = null;
		sending = false;
	}

	function clearPendingImage() {
		cancelImageAttempt();
		if (pendingImage) {
			revokeTrackedObjectUrl(pendingImage.previewUrl);
			pendingImage = null;
		}
	}

	function clearPendingVoice() {
		if (pendingVoice) {
			revokeTrackedObjectUrl(pendingVoice.previewUrl);
			pendingVoice = null;
		}
	}

	function resetComposerSession() {
		composerSession = Symbol();
		sending = false;
		isRecordingVoice = false;
		clearPendingImage();
		clearPendingVoice();
	}

	function removePhoto() {
		clearPendingImage();
		inputEl?.focus();
	}

	function removeVoice() {
		clearPendingVoice();
		announce('Voice recording discarded');
		void focusAfterTick(() => voiceTriggerEl ?? inputEl);
	}

	function removeReply() {
		onCancelReply();
		inputEl?.focus();
	}

	function cancelEdit() {
		uploadError = null;
		onCancelEdit?.();
		void tick().then(() => {
			syncTextareaHeight();
			inputEl?.focus();
		});
	}

	function syncTextareaHeight() {
		if (!inputEl) return;
		if (
			typeof CSS !== 'undefined' &&
			typeof CSS.supports === 'function' &&
			CSS.supports('field-sizing', 'content')
		) {
			return;
		}
		inputEl.style.height = 'auto';
		inputEl.style.height = `${Math.min(inputEl.scrollHeight, 160)}px`;
	}

	function clearIdleTimer() {
		if (idleTimer !== null) {
			clearTimeout(idleTimer);
			idleTimer = null;
		}
	}

	function emitTyping(targetConvoId: string | null, next: boolean) {
		if (!targetConvoId) return;
		if (isTyping === next) return;
		isTyping = next;
		api.sendTyping(targetConvoId, next).catch((err) => {
			console.debug('[catmos] Best-effort typing signal failed:', err);
		});
	}

	function scheduleIdleStop(targetConvoId: string) {
		clearIdleTimer();
		idleTimer = setTimeout(() => {
			idleTimer = null;
			emitTyping(targetConvoId, false);
		}, TYPING_IDLE_MS);
	}

	// Persist and restore drafts cleanly on conversation switch
	$effect(() => {
		const nextConvoId = conversationId;
		const account = $auth.user?.did;
		if (nextConvoId !== prevConvoId || account !== prevAccount) {
			clearIdleTimer();
			// Auth switches the draft store before this effect runs. Never
			// flush the previous user's caption into the incoming account.
			if (account !== prevAccount) {
				isTyping = false;
				prevAccount = account;
			} else if (prevConvoId) {
				emitTyping(prevConvoId, false);
				const draftToSave = prevEditId !== null ? (stashedDraft ?? '') : text;
				if (draftToSave.trim()) {
					drafts.setDraft(prevConvoId, draftToSave);
				} else {
					drafts.clearDraft(prevConvoId);
				}
			}
			stashedDraft = null;
			prevEditId = null;
			resetComposerSession();
			uploadError = null;
			text = nextConvoId ? drafts.getDraft(nextConvoId) : '';
			cursorPos = text.length;
			hasRangeSelection = false;
			dismissedMentionStart = null;
			mentionActiveIndex = 0;
			lastMentionQueryKey = '';
			prevConvoId = nextConvoId;
			void tick().then(() => syncTextareaHeight());
		}
	});

	// Keep mention selection index in bounds and reset dismissal when token changes
	$effect(() => {
		if (!activeMention) {
			dismissedMentionStart = null;
			mentionActiveIndex = 0;
			lastMentionQueryKey = '';
			return;
		}
		if (dismissedMentionStart !== null && dismissedMentionStart !== activeMention.startIndex) {
			dismissedMentionStart = null;
		}
		const queryKey = `${activeMention.startIndex}:${activeMention.query}`;
		if (queryKey !== lastMentionQueryKey) {
			mentionActiveIndex = 0;
			lastMentionQueryKey = queryKey;
		} else if (mentionActiveIndex >= mentionSuggestions.length) {
			mentionActiveIndex = 0;
		}
	});

	// Enforce lock immediately if conversation becomes disabled / quarantined
	$effect(() => {
		if (disabled) {
			resetComposerSession();
			isDragOver = false;
			dragCounter = 0;
			dismissedMentionStart = null;
			mentionActiveIndex = 0;
			clearIdleTimer();
			emitTyping(conversationId, false);
		}
	});

	// Stop typing notifications and active drag state if connection goes offline
	$effect(() => {
		if (offline) {
			isDragOver = false;
			dragCounter = 0;
			clearIdleTimer();
			emitTyping(conversationId, false);
		}
	});

	// Focus composer input when entering reply mode
	$effect(() => {
		const nextReplyId = replyTo?.id ?? null;
		if (needsChoice) cancelImageAttempt();
		if (nextReplyId && nextReplyId !== prevReplyId && !disabled) {
			const session = composerSession;
			void tick().then(() => {
				if (session === composerSession && !disabled && nextReplyId === replyTo?.id)
					inputEl?.focus();
			});
		}
		prevReplyId = nextReplyId;
	});

	// Enter/exit inline edit mode while preserving any unsent draft
	$effect(() => {
		const target = editingMessage;
		const nextEditId = target?.id ?? null;
		if (nextEditId === prevEditId) return;

		if (nextEditId && target) {
			if (prevEditId === null) {
				stashedDraft = text;
			}
			clearPendingImage();
			clearPendingVoice();
			isRecordingVoice = false;
			uploadError = null;
			const plain = extractProjectedMessageText(target.content);
			text = plain;
			cursorPos = plain.length;
			hasRangeSelection = false;
			dismissedMentionStart = null;
			const session = composerSession;
			void tick().then(() => {
				if (session !== composerSession || disabled || editingMessage?.id !== nextEditId) return;
				syncTextareaHeight();
				if (inputEl) {
					inputEl.focus();
					inputEl.setSelectionRange(plain.length, plain.length);
				}
			});
		} else if (!nextEditId && prevEditId !== null) {
			const restored = stashedDraft ?? (conversationId ? drafts.getDraft(conversationId) : '');
			stashedDraft = null;
			uploadError = null;
			text = restored;
			cursorPos = restored.length;
			hasRangeSelection = false;
			dismissedMentionStart = null;
			void tick().then(() => syncTextareaHeight());
		}

		prevEditId = nextEditId;
	});

	function syncCursorState() {
		if (!inputEl) return;
		const start = inputEl.selectionStart ?? text.length;
		const end = inputEl.selectionEnd ?? start;
		cursorPos = start;
		hasRangeSelection = start !== end;
	}

	function scrollMentionOptionIntoView(index: number) {
		if (!mentionListEl) return;
		const el = mentionListEl.querySelector<HTMLElement>(`#${mentionOptionId(index)}`);
		el?.scrollIntoView({ block: 'nearest' });
	}

	function selectMention(candidate: MentionCandidate) {
		const currentMention = activeMention;
		if (!currentMention) return;
		const { text: nextText, cursor: nextCursor } = applyMentionSelection(
			text,
			currentMention,
			candidate.handle
		);
		text = nextText;
		cursorPos = nextCursor;
		hasRangeSelection = false;
		dismissedMentionStart = null;
		mentionActiveIndex = 0;
		lastMentionQueryKey = '';
		if (conversationId) {
			drafts.setDraft(conversationId, nextText);
		}
		void tick().then(() => {
			syncTextareaHeight();
			if (inputEl) {
				inputEl.focus();
				inputEl.setSelectionRange(nextCursor, nextCursor);
			}
		});
	}

	function handleFocus() {
		isInputFocused = true;
		dismissedMentionStart = null;
		syncCursorState();
		if (!sendBlocked && conversationId) {
			void api.warmSendServiceAuth(conversationId);
		}
	}

	function handleBlur(event: FocusEvent) {
		if (
			mentionListEl &&
			event.relatedTarget instanceof Node &&
			mentionListEl.contains(event.relatedTarget)
		) {
			return;
		}
		isInputFocused = false;
	}

	function handleInput() {
		if (pendingImage) cancelImageAttempt();
		isInputFocused = true;
		syncCursorState();
		syncTextareaHeight();
		if (disabled) return;
		if (isEditing) {
			uploadError = editTooLong ? 'Edited message exceeds the 16 KB limit.' : null;
			return;
		}
		if (conversationId) {
			drafts.setDraft(conversationId, text);
		}
		if (offline) return;
		if (!text.trim()) {
			clearIdleTimer();
			emitTyping(conversationId, false);
			return;
		}
		emitTyping(conversationId, true);
		scheduleIdleStop(conversationId);
	}

	function handleKeydown(event: KeyboardEvent) {
		if (mentionOpen) {
			if (event.key === 'ArrowDown') {
				event.preventDefault();
				mentionActiveIndex = nextMentionIndex(mentionActiveIndex, 1, mentionSuggestions.length);
				scrollMentionOptionIntoView(mentionActiveIndex);
				return;
			}
			if (event.key === 'ArrowUp') {
				event.preventDefault();
				mentionActiveIndex = nextMentionIndex(mentionActiveIndex, -1, mentionSuggestions.length);
				scrollMentionOptionIntoView(mentionActiveIndex);
				return;
			}
			if ((event.key === 'Enter' && !event.shiftKey) || event.key === 'Tab') {
				event.preventDefault();
				if (event.isComposing || event.keyCode === 229) return;
				const selected = mentionSuggestions[mentionActiveIndex];
				if (selected) {
					selectMention(selected);
				}
				return;
			}
			if (event.key === 'Escape') {
				event.preventDefault();
				event.stopPropagation();
				if (activeMention) {
					dismissedMentionStart = activeMention.startIndex;
				}
				return;
			}
		}

		if (event.key === 'Escape' && editingMessage && !event.isComposing) {
			event.preventDefault();
			event.stopPropagation();
			cancelEdit();
			return;
		}

		if (event.key === 'Escape' && replyTo && !event.isComposing) {
			event.preventDefault();
			event.stopPropagation();
			removeReply();
			return;
		}

		if (event.key === 'Enter' && !event.shiftKey) {
			event.preventDefault();
			if (event.isComposing || event.keyCode === 229) return;
			if (!sendBlocked) {
				formEl?.requestSubmit();
			}
		}
	}

	async function fitImageToSize(
		bitmap: ImageBitmap,
		type: string,
		origW: number,
		origH: number,
		maxBytes: number
	): Promise<{ data: Uint8Array; width: number; height: number }> {
		const canvas = new OffscreenCanvas(origW, origH);

		if (type !== 'image/png') {
			const ctx = canvas.getContext('2d');
			if (!ctx) throw new Error('Could not initialize image encoder.');
			ctx.drawImage(bitmap, 0, 0);
			for (const q of [0.8, 0.6, 0.4]) {
				const blob = await canvas.convertToBlob({ type, quality: q });
				if (blob.size <= maxBytes) {
					return {
						data: new Uint8Array(await blob.arrayBuffer()),
						width: origW,
						height: origH
					};
				}
			}
		}

		let scale = 0.75;
		for (let i = 0; i < 8; i += 1) {
			const w = Math.max(1, Math.round(origW * scale));
			const h = Math.max(1, Math.round(origH * scale));
			canvas.width = w;
			canvas.height = h;
			const ctx = canvas.getContext('2d');
			if (!ctx) throw new Error('Could not initialize image encoder.');
			ctx.drawImage(bitmap, 0, 0, w, h);

			const quality = type === 'image/png' ? undefined : 0.8;
			const blob = await canvas.convertToBlob({ type, quality });
			if (blob.size <= maxBytes) {
				return { data: new Uint8Array(await blob.arrayBuffer()), width: w, height: h };
			}
			scale *= 0.75;
		}
		throw new Error('Image is too large to fit within 10 MB.');
	}

	async function prepareImageUpload(file: File, altText?: string): Promise<PreparedImageUpload> {
		if (!file.type.startsWith('image/')) {
			throw new Error('Please choose an image file.');
		}

		const inputType = file.type || 'image/jpeg';
		const cleanAlt = altText?.trim() || undefined;

		if (typeof createImageBitmap !== 'function') {
			if (file.size > MAX_BLOB_BYTES) {
				throw new Error('Image is too large to fit within 10 MB.');
			}
			const data = new Uint8Array(await file.arrayBuffer());
			const optimisticPreviewUrl = createTrackedObjectUrl(
				new Blob([data as BlobPart], { type: inputType })
			);
			return {
				data,
				contentType: inputType,
				width: 0,
				height: 0,
				altText: cleanAlt,
				previewUrl: optimisticPreviewUrl
			};
		}

		const bitmap = await createImageBitmap(file);
		let optimisticPreviewUrl: string | undefined;
		try {
			const origW = bitmap.width;
			const origH = bitmap.height;
			const canvasType = ['image/jpeg', 'image/png', 'image/webp'].includes(inputType)
				? inputType
				: 'image/jpeg';
			const outType = canvasType === inputType ? inputType : canvasType;

			let data: Uint8Array;
			let width = origW;
			let height = origH;

			if (file.size <= MAX_BLOB_BYTES && outType === inputType) {
				data = new Uint8Array(await file.arrayBuffer());
			} else {
				const resized = await fitImageToSize(bitmap, canvasType, origW, origH, MAX_BLOB_BYTES);
				data = resized.data;
				width = resized.width;
				height = resized.height;
			}

			optimisticPreviewUrl = createTrackedObjectUrl(
				new Blob([data as BlobPart], { type: outType })
			);

			return {
				data,
				contentType: outType,
				width,
				height,
				altText: cleanAlt,
				previewUrl: optimisticPreviewUrl
			};
		} catch (err) {
			revokeTrackedObjectUrl(optimisticPreviewUrl);
			throw err;
		} finally {
			bitmap.close();
		}
	}

	function stageImageFile(file: File) {
		if (sendBlocked || isEditing) return;
		if (!file.type.startsWith('image/')) {
			uploadError = 'Please choose an image file.';
			return;
		}
		uploadError = null;
		clearPendingImage();
		clearPendingVoice();
		const previewUrl = createTrackedObjectUrl(file);
		pendingImage = {
			file,
			previewUrl,
			altText: ''
		};
		isRecordingVoice = false;
		void tick().then(() => {
			if (pendingImage?.previewUrl === previewUrl && !disabled) inputEl?.focus();
		});
	}

	function handleFileChange(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (sendBlocked || !file) return;
		stageImageFile(file);
	}

	function handlePaste(event: ClipboardEvent) {
		if (sendBlocked || isEditing) return;
		const dt = event.clipboardData;
		if (!dt) return;

		let imageFile: File | null = null;
		for (const item of Array.from(dt.items ?? [])) {
			if (item.kind === 'file' && item.type.startsWith('image/')) {
				const candidate = item.getAsFile();
				if (candidate) {
					imageFile = candidate;
					break;
				}
			}
		}
		if (!imageFile) {
			imageFile = Array.from(dt.files ?? []).find((file) => file.type.startsWith('image/')) ?? null;
		}

		if (imageFile) {
			event.preventDefault();
			stageImageFile(imageFile);
		}
	}

	function hasImageTransfer(dt: DataTransfer | null): boolean {
		if (!dt) return false;
		for (const item of Array.from(dt.items ?? [])) {
			if (
				item.kind === 'file' &&
				(item.type.startsWith('image/') || ACCEPTED_IMAGE_TYPES.includes(item.type))
			) {
				return true;
			}
		}
		return false;
	}

	function handleDragEnter(event: DragEvent) {
		if (sendBlocked || isEditing) return;
		event.preventDefault();
		dragCounter += 1;
		if (hasImageTransfer(event.dataTransfer)) {
			isDragOver = true;
		}
	}

	function handleDragLeave(event: DragEvent) {
		if (sendBlocked) return;
		event.preventDefault();
		dragCounter -= 1;
		if (dragCounter <= 0) {
			dragCounter = 0;
			isDragOver = false;
		}
	}

	function handleDragOver(event: DragEvent) {
		if (sendBlocked) return;
		event.preventDefault();
		if (event.dataTransfer) {
			event.dataTransfer.dropEffect = 'copy';
		}
	}

	function handleDrop(event: DragEvent) {
		event.preventDefault();
		dragCounter = 0;
		isDragOver = false;
		if (sendBlocked || !event.dataTransfer) return;

		const file = Array.from(event.dataTransfer.files).find(
			(candidate) =>
				candidate.type.startsWith('image/') || ACCEPTED_IMAGE_TYPES.includes(candidate.type)
		);
		if (!file) return;
		stageImageFile(file);
	}

	function buildReplyReference(target: Message) {
		const replyPreview =
			extractProjectedMessageText(target.content) ||
			(target.image
				? 'Photo'
				: (target.audio ?? target.audioAttachment)
					? 'Voice message'
					: target.embed?.type === 'post'
						? 'Shared post'
						: target.embed?.type === 'link'
							? 'Shared link'
							: target.embed?.type === 'gif'
								? 'GIF'
								: '');
		return {
			messageId: target.id,
			senderDid: stripDidFragment(target.senderDid) || target.senderDid,
			preview: replyPreview.slice(0, 120)
		};
	}

	async function handleSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (!canSend) return;

		const trimmed = text.trim();
		const staged = pendingImage;

		uploadError = null;
		clearIdleTimer();
		emitTyping(conversationId, false);

		if (editingMessage) {
			if (!trimmed) {
				uploadError = 'Edited message cannot be empty.';
				return;
			}
			if (utf8ByteLength(trimmed) > MAX_EDIT_REPLACEMENT_BYTES) {
				uploadError = 'Edited message exceeds the 16 KB limit.';
				return;
			}
			const originalPlain = extractProjectedMessageText(editingMessage.content).trim();
			if (trimmed === originalPlain) {
				cancelEdit();
				return;
			}
			const session = composerSession;
			const target = editingMessage;
			sending = true;
			try {
				await messages.editMessage(conversationId, target.id, trimmed, target.sequenceNumber);
				if (session === composerSession) {
					announce('Message edited');
					onCancelEdit?.();
					void tick().then(() => {
						syncTextareaHeight();
						inputEl?.focus();
					});
				}
			} catch (err) {
				if (session === composerSession) {
					const msg = err instanceof Error ? err.message : 'Could not edit message.';
					uploadError = msg;
					showToast({ message: msg, tone: 'error' });
				}
			} finally {
				if (session === composerSession) sending = false;
			}
			return;
		}

		if (staged) {
			const room = conversationId;
			const account = $auth.user?.did;
			if (!account || account !== prevAccount || room !== prevConvoId) return;
			const caption = text;
			const description = staged.altText;
			const imageRepliesSupported = api.getRuntimeCapabilities().imageReplies;
			const stagedReply = imageRepliesSupported ? replyTo : null;
			if (!imageRepliesSupported && replyTo) return;
			const attempt = Symbol();
			const current = () =>
				imageAttempt === attempt &&
				!sendBlocked &&
				conversationId === room &&
				$auth.user?.did === account;
			imageAttempt = attempt;
			sending = true;
			// Restore focus now, never after the user has moved elsewhere.
			if (formEl?.contains(document.activeElement)) inputEl?.focus();
			let prepared: PreparedImageUpload | undefined;
			try {
				prepared = await prepareImageUpload(staged.file, description);
				await tick(); // Flush pending room, reply and lock changes before committing.
				if (
					!current() ||
					pendingImage !== staged ||
					text !== caption ||
					staged.altText !== description ||
					(!imageRepliesSupported && replyTo) ||
					(imageRepliesSupported && (replyTo?.id ?? null) !== (stagedReply?.id ?? null))
				)
					return;

				const replyRef = stagedReply ? buildReplyReference(stagedReply) : undefined;
				// No async gap between validating ownership, consuming the draft
				// and handing the image to the room's existing retryable bubble.
				revokeTrackedObjectUrl(staged.previewUrl);
				pendingImage = null;
				if (stagedReply) onCancelReply();
				text = '';
				cursorPos = 0;
				hasRangeSelection = false;
				dismissedMentionStart = null;
				drafts.clearDraft(room);
				void tick().then(() => {
					if (current()) syncTextareaHeight();
				});
				await messages.sendImage(room, trimmed, prepared, replyRef);
			} catch (err) {
				if (current()) {
					uploadError = err instanceof Error ? err.message : 'Could not send message.';
				}
			} finally {
				// Hand off ownership to the shared media cache when seeded on commit; failed
				// optimistic bubbles still need their preview, while unused preparations are revoked.
				const url = prepared?.previewUrl;
				if (url) {
					if (mediaCache.ownsUrl(url)) {
						releaseTrackedObjectUrl(url);
					} else if (!$messages.byConversation.get(room)?.some((m) => m.image?.localUrl === url)) {
						revokeTrackedObjectUrl(url);
					}
				}
				if (imageAttempt === attempt) cancelImageAttempt();
			}
			return;
		}

		if (pendingVoice && !trimmed) {
			await sendPendingVoice();
			return;
		}

		if (!trimmed) return;

		let payload = trimmed;
		if (replyTo) {
			payload = JSON.stringify({
				text: trimmed,
				reply: buildReplyReference(replyTo)
			});
			onCancelReply();
		}
		text = '';
		cursorPos = 0;
		hasRangeSelection = false;
		dismissedMentionStart = null;
		drafts.clearDraft(conversationId);
		const session = composerSession;
		if (formEl?.contains(document.activeElement)) inputEl?.focus();
		void tick().then(() => {
			if (session === composerSession) syncTextareaHeight();
		});
		// Dispatch without locking `sending`: `messages.send` inserts the optimistic bubble
		// synchronously, serializes network sends per conversation, and marks failures inline.
		void messages.send(conversationId, payload).catch((err) => {
			if (session !== composerSession) return;
			console.error('[catmos] Failed to send message:', err);
			uploadError = err instanceof Error ? err.message : 'Could not send message.';
		});
	}

	function handleStartVoice() {
		if (sendBlocked || sending || pendingVoice || isEditing) return;
		uploadError = null;
		clearPendingImage();
		isRecordingVoice = true;
	}

	function handleVoiceRecorded(payload: RecordedVoicePayload) {
		if (!isRecordingVoice || disabled) return;
		isRecordingVoice = false;
		uploadError = null;
		clearPendingVoice();
		const blob = new Blob([payload.data as BlobPart], { type: payload.contentType });
		const previewUrl = createTrackedObjectUrl(blob);
		const audio: AudioAttachment & { localBytes?: Uint8Array } = {
			blobId: '',
			localUrl: previewUrl,
			key: new Uint8Array(),
			iv: new Uint8Array(),
			sha256: '',
			contentType: payload.contentType,
			size: payload.data.byteLength,
			durationMs: payload.durationMs,
			waveform: payload.waveform,
			localBytes: payload.data
		};
		pendingVoice = {
			...payload,
			previewUrl,
			audio
		};
		announce('Voice message ready to review. Play, discard, or send.');
		void focusAfterTick(() => pendingVoiceSendBtn ?? inputEl);
	}

	async function sendPendingVoice() {
		const staged = pendingVoice;
		if (!staged || sendBlocked || sending) return;
		const session = composerSession;
		const room = conversationId;
		sending = true;
		uploadError = null;
		try {
			await messages.sendVoice(
				room,
				staged.data,
				staged.durationMs,
				staged.waveform,
				staged.contentType,
				undefined,
				staged.previewUrl
			);
			if (mediaCache.ownsUrl(staged.previewUrl)) {
				releaseTrackedObjectUrl(staged.previewUrl);
			}
			if (session === composerSession) {
				clearPendingVoice();
				announce('Voice message sent');
				inputEl?.focus();
			}
		} catch (err) {
			if (session !== composerSession) return;
			const msg = err instanceof Error ? err.message : 'Could not send voice message.';
			uploadError = msg;
			showToast({ message: msg, tone: 'error' });
		} finally {
			if (session === composerSession) sending = false;
		}
	}

	function handleVoiceError(message: string) {
		isRecordingVoice = false;
		uploadError = message;
		showToast({ message, tone: 'error' });
		void focusAfterTick(() => voiceTriggerEl ?? inputEl);
	}

	function handleVoiceCancel() {
		isRecordingVoice = false;
		void focusAfterTick(() => voiceTriggerEl ?? inputEl);
	}

	onDestroy(() => {
		clearIdleTimer();
		emitTyping(prevConvoId ?? conversationId, false);
		resetComposerSession();
		for (const url of Array.from(ownedObjectUrls)) {
			if (!mediaCache.ownsUrl(url)) {
				URL.revokeObjectURL(url);
			}
		}
		ownedObjectUrls.clear();
	});
</script>

<div
	class="composer"
	class:drag-over={isDragOver}
	class:disabled
	ondragenter={handleDragEnter}
	ondragleave={handleDragLeave}
	ondragover={handleDragOver}
	ondrop={handleDrop}
	role="region"
	aria-label="Message composer"
>
	{#if isDragOver && !sendBlocked}
		<div class="drop-zone-overlay" aria-hidden="true">
			<Icon name="paperclip" size={20} />
			<span>Drop image to attach</span>
		</div>
	{/if}

	<div class="composer-inner">
		{#if mentionOpen}
			<div
				bind:this={mentionListEl}
				id={MENTION_LISTBOX_ID}
				class="mention-popup"
				role="listbox"
				aria-label="Mention a conversation member"
			>
				{#each mentionSuggestions as candidate, idx (candidate.did)}
					{@const isSelected = idx === mentionActiveIndex}
					<button
						id={mentionOptionId(idx)}
						type="button"
						role="option"
						class="mention-option"
						class:is-active={isSelected}
						aria-selected={isSelected}
						tabindex="-1"
						onmouseenter={() => {
							mentionActiveIndex = idx;
						}}
						onmousedown={(event) => {
							event.preventDefault();
						}}
						onclick={() => selectMention(candidate)}
					>
						<Avatar
							src={candidate.avatar}
							name={candidate.displayName || candidate.handle}
							id={candidate.did}
							size={28}
							shape="circle"
						/>
						<span class="mention-option-text">
							{#if candidate.displayName}
								<span class="mention-display-name">{candidate.displayName}</span>
								<span class="mention-handle">@{candidate.handle}</span>
							{:else}
								<span class="mention-display-name">@{candidate.handle}</span>
							{/if}
						</span>
					</button>
				{/each}
			</div>
		{/if}

		{#if isRecordingVoice && !disabled}
			<VoiceRecorder
				autoStart={true}
				maxDurationMs={MAX_VOICE_DURATION_MS}
				onRecorded={handleVoiceRecorded}
				onCancel={handleVoiceCancel}
				onError={handleVoiceError}
			/>
		{:else}
			<div
				class="composer-dock"
				class:has-top-strip={Boolean(
					editingMessage ||
					replyTo ||
					pendingImage ||
					pendingVoice ||
					(offline && !disabled) ||
					(disabled && disabledReason)
				)}
			>
				{#if disabled && disabledReason}
					<div
						id="composer-disabled-hint"
						class="disabled-strip"
						role="status"
						data-testid="composer-disabled-reason"
					>
						<Icon name="lock" size={14} />
						<span>{disabledReason}</span>
					</div>
				{:else if offline && !disabled}
					<div id="composer-offline-hint" class="offline-strip" role="status">
						<Icon name="wifi-off" size={14} />
						<span>
							Offline. Your draft is saved locally and sending will resume when you reconnect.
						</span>
					</div>
				{/if}

				{#if editingMessage}
					<EditPreview message={editingMessage} onCancel={cancelEdit} />
				{:else if replyTo}
					<ReplyPreview message={replyTo} onCancel={needsChoice ? undefined : removeReply} />
				{/if}

				{#if pendingVoice}
					<div class="pending-voice" role="region" aria-label="Staged voice message preview">
						<div class="pending-voice-player">
							<VoicePlayer audio={pendingVoice.audio} isOwnMessage={false} />
						</div>
						<div class="pending-voice-actions">
							<button
								type="button"
								class="pending-remove-btn"
								onclick={removeVoice}
								disabled={sending}
								aria-label="Discard voice message"
								title="Discard voice message"
							>
								<Icon name="trash" size={16} />
							</button>
							<button
								bind:this={pendingVoiceSendBtn}
								type="button"
								class="composer-btn send-btn pending-voice-send-btn"
								onclick={sendPendingVoice}
								disabled={sendBlocked || sending}
								aria-label="Send voice message"
								title={offline ? 'Sending is paused while offline' : 'Send voice message'}
							>
								<Icon name="send" size={16} />
							</button>
						</div>
					</div>
				{/if}

				{#if pendingImage}
					<div class="pending-attachment" role="region" aria-label="Staged image attachment">
						<img
							src={pendingImage.previewUrl}
							alt={pendingImage.altText || 'Pending image attachment'}
							class="pending-thumb"
						/>
						<div class="pending-meta">
							<label for="composer-alt-input" class="visually-hidden">Image alt text</label>
							<input
								id="composer-alt-input"
								type="text"
								class="pending-alt-input"
								bind:value={pendingImage.altText}
								oninput={cancelImageAttempt}
								aria-describedby={choiceHint}
								placeholder="Add alt text (optional)"
								{disabled}
							/>
						</div>
						{#if !needsChoice}
							<button
								type="button"
								class="pending-remove-btn"
								onclick={removePhoto}
								aria-label="Remove image"
								title="Remove image"
								{disabled}
							>
								<Icon name="x" size={16} />
							</button>
						{/if}
					</div>
				{/if}

				{#if needsChoice}
					<div class="photo-choice">
						<p id="composer-photo-choice" role="status">
							Send a photo or a reply. Your caption stays either way.
						</p>
						<div class="choice-actions">
							<button type="button" onclick={removePhoto}>Remove photo</button>
							<button type="button" onclick={removeReply} aria-keyshortcuts="Escape">
								Remove reply
							</button>
						</div>
					</div>
				{/if}

				<form bind:this={formEl} class="composer-form" onsubmit={handleSubmit}>
					<input
						bind:this={fileInputEl}
						type="file"
						accept="image/*"
						class="visually-hidden"
						tabindex="-1"
						aria-hidden="true"
						onchange={handleFileChange}
						disabled={sendBlocked || sending || Boolean(pendingVoice)}
					/>

					<button
						type="button"
						class="composer-btn icon-action"
						onclick={() => fileInputEl?.click()}
						aria-label="Attach image"
						title={offline ? 'Attaching images is unavailable while offline' : 'Attach image'}
						disabled={sendBlocked || sending || Boolean(pendingVoice) || isEditing}
					>
						<Icon name="paperclip" size={18} />
					</button>

					<button
						bind:this={voiceTriggerEl}
						type="button"
						class="composer-btn icon-action"
						onclick={handleStartVoice}
						aria-label="Record voice message"
						title={offline
							? 'Voice recording is unavailable while offline'
							: 'Record voice message'}
						disabled={sendBlocked ||
							sending ||
							Boolean(pendingImage) ||
							Boolean(pendingVoice) ||
							isEditing}
					>
						<Icon name="mic" size={18} />
					</button>

					<label for="composer-input" class="visually-hidden">
						{isEditing ? 'Edit message' : 'Message'}
					</label>
					<textarea
						id="composer-input"
						bind:this={inputEl}
						bind:value={text}
						onfocus={handleFocus}
						onblur={handleBlur}
						oninput={handleInput}
						onkeydown={handleKeydown}
						onkeyup={syncCursorState}
						onclick={syncCursorState}
						onselect={syncCursorState}
						onpaste={handlePaste}
						placeholder={disabled
							? (disabledReason ?? 'Sending is disabled in this conversation.')
							: isEditing
								? 'Edit message...'
								: offline
									? 'Write a draft (saved locally)...'
									: pendingImage
										? 'Add a caption (optional)...'
										: 'Message...'}
						rows="1"
						{disabled}
						aria-disabled={disabled}
						aria-describedby={inputDescribedBy}
						role="combobox"
						aria-autocomplete="list"
						aria-haspopup="listbox"
						aria-expanded={mentionOpen}
						aria-controls={mentionOpen ? MENTION_LISTBOX_ID : undefined}
						aria-activedescendant={activeMentionOptionId}></textarea>

					{#if isEditing}
						<button
							type="submit"
							class="composer-btn save-btn"
							disabled={!canSend}
							aria-label="Save edited message"
							aria-describedby={inputDescribedBy}
							title="Save changes"
						>
							Save
						</button>
					{:else}
						<button
							type="submit"
							class="composer-btn send-btn"
							disabled={!canSend}
							aria-label="Send message"
							aria-describedby={inputDescribedBy}
							title={offline ? 'Sending is paused while offline' : 'Send message'}
						>
							<Icon name="send" size={17} />
						</button>
					{/if}
				</form>
			</div>
		{/if}

		{#if uploadError}
			<p class="composer-error" role="alert">{uploadError}</p>
		{/if}
	</div>
</div>

<style>
	.composer {
		position: relative;
		padding-block-start: var(--space-1);
		padding-block-end: var(--space-4);
		padding-inline: var(--space-5);
		flex-shrink: 0;
		background: var(--bg-chat);
	}

	.composer-inner {
		position: relative;
		inline-size: 100%;
		max-inline-size: var(--thread-max-width);
		margin-inline: auto;
	}

	.composer-dock {
		background: var(--bg-input);
		border: 1px solid var(--border-input);
		border-radius: 1.5rem;
		box-shadow: var(--shadow-sm);
		overflow: hidden;
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out);
	}

	.disabled-strip {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-4);
		border-block-end: 1px solid var(--border);
		color: var(--text-secondary);
		font-size: var(--text-xs);
		font-weight: 500;
	}

	.composer-dock.has-top-strip {
		border-radius: var(--radius-lg);
	}

	.composer-dock:focus-within {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
	}

	.composer.disabled .composer-dock {
		opacity: 0.72;
		box-shadow: none;
		border-color: var(--border);
	}

	.composer-form {
		display: flex;
		align-items: flex-end;
		gap: var(--space-1);
		padding-block: 5px;
		padding-inline: 6px;
	}

	textarea {
		flex: 1;
		min-inline-size: 0;
		resize: none;
		field-sizing: content;
		min-block-size: 1.5rem;
		max-block-size: 10rem;
		overflow-y: auto;
		line-height: 1.48;
		font-size: var(--text-body);
		color: var(--text-primary);
		padding-block: 0.4375rem;
		padding-inline: var(--space-2);
	}

	textarea::placeholder {
		color: var(--text-muted);
	}

	textarea:focus {
		outline: none;
	}

	textarea:disabled {
		cursor: not-allowed;
	}

	.composer-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2.25rem, var(--touch-min));
		min-block-size: max(2.25rem, var(--touch-min));
		border-radius: var(--radius-full);
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			transform var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.icon-action {
		color: var(--text-secondary);
	}

	.icon-action:hover:not(:disabled) {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.icon-action:disabled {
		opacity: 0.45;
		cursor: not-allowed;
	}

	.send-btn {
		background: var(--accent-fill);
		color: var(--text-on-accent);
	}

	.send-btn:hover:not(:disabled) {
		background: var(--accent-fill-hover);
	}

	.send-btn:active:not(:disabled) {
		transform: scale(0.95);
	}

	.send-btn:disabled {
		background: var(--bg-hover);
		color: var(--text-muted);
		cursor: not-allowed;
	}

	.save-btn {
		inline-size: auto;
		min-inline-size: 3.75rem;
		padding-inline: var(--space-3);
		border-radius: var(--radius-full);
		background: var(--accent-fill);
		color: var(--text-on-accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}

	.save-btn:hover:not(:disabled) {
		background: var(--accent-fill-hover);
	}

	.save-btn:active:not(:disabled) {
		transform: scale(0.97);
	}

	.save-btn:disabled {
		background: var(--bg-hover);
		color: var(--text-muted);
		cursor: not-allowed;
	}

	/* Pre-send staged attachment preview strip (docked inside composer-dock) */
	.photo-choice {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-1) var(--space-3);
		padding: var(--space-2) var(--space-3);
		border-block-end: 1px solid var(--border);
		font-size: var(--text-sm);
	}

	.photo-choice p {
		flex: 1 1 16rem;
		margin: 0;
	}

	.choice-actions {
		display: flex;
		flex: 1 1 auto;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.choice-actions button {
		flex: 1 0 auto;
		min-block-size: max(2.75rem, var(--touch-min));
		padding-inline: var(--space-2);
		border: 1px solid var(--border-input);
		border-radius: var(--radius-sm);
		color: var(--text-primary);
		background: var(--bg-input);
	}

	.choice-actions button:hover {
		background: var(--bg-hover);
	}

	.pending-attachment {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
		background: color-mix(in oklab, var(--bg-surface) 60%, transparent);
		border-block-end: 1px solid var(--border);
	}

	.pending-thumb {
		inline-size: 3.25rem;
		block-size: 3.25rem;
		border-radius: var(--radius-sm);
		object-fit: cover;
		flex-shrink: 0;
		background: var(--bg-elevated);
	}

	.pending-meta {
		flex: 1;
		min-inline-size: 0;
	}

	.pending-alt-input {
		inline-size: 100%;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-block: var(--space-1);
		padding-inline: var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--bg-input);
		border: 1px solid var(--border-input);
		color: var(--text-primary);
		font-size: var(--text-sm);
		transition: border-color var(--dur-fast) var(--ease-out);
	}

	.pending-alt-input::placeholder {
		color: var(--text-muted);
	}

	.pending-alt-input:focus {
		border-color: var(--focus-ring);
	}

	.pending-remove-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.pending-remove-btn:hover:not(:disabled) {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.offline-strip {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
		background: var(--warning-bg);
		color: var(--warning-text);
		border-block-end: 1px solid var(--border);
		font-size: var(--text-xs);
		font-weight: 500;
		line-height: 1.35;
	}

	.pending-voice {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
		background: color-mix(in oklab, var(--bg-surface) 60%, transparent);
		border-block-end: 1px solid var(--border);
	}

	.pending-voice-player {
		flex: 1;
		min-inline-size: 0;
	}

	.pending-voice-actions {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
	}

	.pending-voice-send-btn {
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
	}

	.composer-error {
		padding-block-start: var(--space-2);
		padding-inline: var(--space-2);
		color: var(--danger-text);
		font-size: var(--text-sm);
	}

	/* Local @mention type-ahead suggestion popup */
	.mention-popup {
		position: absolute;
		inset-block-end: calc(100% + var(--space-2));
		inset-inline: 0;
		max-inline-size: 24rem;
		max-block-size: 15.25rem;
		overflow-y: auto;
		overscroll-behavior: contain;
		z-index: 20;
		display: flex;
		flex-direction: column;
		gap: 2px;
		padding: var(--space-1);
		background: var(--bg-elevated);
		border: 1px solid var(--border-strong);
		border-radius: var(--radius-md);
		box-shadow: var(--shadow-md);
	}

	@supports (backdrop-filter: blur(1px)) {
		.mention-popup {
			background: var(--glass-bg-strong);
			backdrop-filter: var(--glass-filter);
			-webkit-backdrop-filter: var(--glass-filter);
		}
	}

	.mention-option {
		position: relative;
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		min-block-size: max(2.75rem, var(--touch-min));
		padding-inline: var(--space-2);
		padding-block: var(--space-1);
		border: 1px solid transparent;
		border-inline-start-width: 3px;
		border-radius: var(--radius-sm);
		text-align: start;
		color: var(--text-primary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.mention-option:hover {
		background: var(--bg-hover);
	}

	.mention-option.is-active {
		background: var(--bg-selected);
		border-color: var(--border-selected);
		border-inline-start: 3px solid var(--border-selected);
		color: var(--text-on-selected);
	}

	.mention-option-text {
		flex: 1;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
		gap: 1px;
	}

	.mention-display-name {
		font-size: var(--text-body);
		font-weight: 600;
		line-height: 1.25;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.mention-option.is-active .mention-display-name {
		color: var(--text-on-selected);
	}

	.mention-handle {
		font-size: var(--text-sm);
		line-height: 1.25;
		color: var(--text-secondary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.mention-option.is-active .mention-handle {
		color: var(--text-on-selected-muted);
	}

	@media (forced-colors: active) {
		.mention-option.is-active {
			background: Highlight;
			border-color: Highlight;
			forced-color-adjust: none;
		}

		.mention-option.is-active,
		.mention-option.is-active * {
			color: HighlightText;
		}
	}

	/* Drag-and-drop overlay */
	.drop-zone-overlay {
		position: absolute;
		inset-block: var(--space-1);
		inset-inline: var(--space-4);
		display: flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		background: color-mix(in oklab, var(--accent) 14%, var(--bg-elevated));
		border: 2px dashed var(--accent-fill);
		border-radius: var(--radius-lg);
		z-index: 10;
		color: var(--text-link);
		font-size: var(--text-body);
		font-weight: 600;
		pointer-events: none;
	}

	@media (max-width: 767px) {
		.composer {
			padding-inline: var(--space-3);
			padding-block-end: var(--space-3);
		}

		.mention-popup {
			max-inline-size: none;
		}

		.drop-zone-overlay {
			inset-inline: var(--space-2);
		}
	}
</style>
