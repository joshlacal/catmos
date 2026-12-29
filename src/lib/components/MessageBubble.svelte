<script module lang="ts">
	export type ClusterPosition = 'single' | 'first' | 'middle' | 'last';

	export interface ReplyReference {
		messageId: string;
		senderDid: string;
		preview: string;
	}

	let nextBubbleUid = 0;

	let sharedReducedMotion = $state(
		typeof window !== 'undefined' && typeof window.matchMedia === 'function'
			? window.matchMedia('(prefers-reduced-motion: reduce)').matches
			: false
	);
	let reducedMotionListenerInstalled = false;

	function ensureSharedReducedMotionListener() {
		if (
			reducedMotionListenerInstalled ||
			typeof window === 'undefined' ||
			typeof window.matchMedia !== 'function'
		) {
			return;
		}
		reducedMotionListenerInstalled = true;
		const mq = window.matchMedia('(prefers-reduced-motion: reduce)');
		sharedReducedMotion = mq.matches;
		if (typeof mq.addEventListener === 'function') {
			mq.addEventListener('change', (event: MediaQueryListEvent) => {
				sharedReducedMotion = event.matches;
			});
		}
	}
</script>

<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { Message } from '#lib/wasm.ts';
	import * as api from '#lib/wasm.ts';
	import {
		foldReactionsByAccount,
		hasAccountReacted,
		isSameAccountDid,
		stripDidFragment
	} from '#lib/did.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { messages } from '#lib/stores/messages.ts';
	import { preferences } from '#lib/stores/preferences.ts';
	import { profiles, resolveProfileName } from '#lib/stores/profiles.ts';
	import { extractMessagePreview } from '#lib/stores/conversations.ts';
	import {
		isAllowedGifMediaMime,
		MAX_GIF_EMBED_BYTES,
		normalizeGifEmbed,
		normalizeLinkEmbed
	} from '#lib/message-embed.ts';
	import { formatClockTime } from '#lib/utils/time.ts';
	import {
		positionPopoverAtPoint,
		positionPopoverFallback,
		useRovingMenu,
		type PopoverPlacement
	} from '#lib/utils/popover.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';
	import Reactions, { QUICK_REACTION_EMOJIS } from './Reactions.svelte';
	import MessageImage from './MessageImage.svelte';
	import VoicePlayer from './VoicePlayer.svelte';
	import BlueskyEmbed from './BlueskyEmbed.svelte';

	type TextSegment =
		{ kind: 'text'; value: string } | { kind: 'link'; href: string; label: string };

	let {
		message,
		clusterPosition = 'single',
		isGroup = false,
		highlighted = false,
		onReply,
		onJumpToMessage
	}: {
		message: Message;
		clusterPosition?: ClusterPosition;
		isGroup?: boolean;
		highlighted?: boolean;
		onReply?: (message: Message) => void;
		onJumpToMessage?: (messageId: string) => void;
	} = $props();

	const bubbleUid = ++nextBubbleUid;
	const reactPopoverId = `catmos-msg-react-${bubbleUid}`;
	const reactAnchorName = `--catmos-msg-react-anchor-${bubbleUid}`;
	const morePopoverId = `catmos-msg-more-${bubbleUid}`;
	const moreAnchorName = `--catmos-msg-more-anchor-${bubbleUid}`;

	let reactTriggerEl: HTMLButtonElement | undefined = $state();
	let reactPopoverEl: HTMLDivElement | undefined = $state();
	let moreTriggerEl: HTMLButtonElement | undefined = $state();
	let morePopoverEl: HTMLDivElement | undefined = $state();
	let gifVideoEl: HTMLVideoElement | undefined = $state();
	let gifPlaceholderEl: HTMLDivElement | undefined = $state();
	let gifPaused = $state(false);
	let gifResolvedSrc = $state('');
	let gifLoading = $state(false);
	let gifError = $state<string | null>(null);
	let gifVisibleUrl = $state<string | null>(null);
	let gifApprovedUrl = $state<string | null>(null);
	let ownedGifObjectUrl: string | null = null;
	let anyPopoverOpen = $state(false);
	let moreOpenedAtPoint = false;
	let contextPoint = { x: 0, y: 0 };

	ensureSharedReducedMotionListener();
	let prefersReducedMotion = $derived(sharedReducedMotion);

	function revokeGifObjectUrl() {
		if (ownedGifObjectUrl) {
			URL.revokeObjectURL(ownedGifObjectUrl);
			ownedGifObjectUrl = null;
		}
	}

	onDestroy(() => {
		revokeGifObjectUrl();
	});

	$effect(() => {
		const target = gifPlaceholderEl;
		const currentGif = gifEmbed;
		const needsClick = gifNeedsClickToLoad;
		if (!currentGif || currentGif.sourceKind !== 'fetch-blob' || needsClick) {
			return;
		}
		if (gifVisibleUrl === currentGif.rawUrl) {
			return;
		}
		if (typeof IntersectionObserver === 'undefined') {
			gifVisibleUrl = currentGif.rawUrl;
			return;
		}
		if (!target) return;
		const observedUrl = currentGif.rawUrl;
		const observer = new IntersectionObserver(
			(entries) => {
				if (entries.some((entry) => entry.isIntersecting)) {
					gifVisibleUrl = observedUrl;
					observer.disconnect();
				}
			},
			{ rootMargin: '300px 0px' }
		);
		observer.observe(target);
		return () => {
			observer.disconnect();
		};
	});

	$effect(() => {
		const currentGif = gifEmbed;
		const needsClick = gifNeedsClickToLoad;
		const approvedByUser = Boolean(currentGif && gifApprovedUrl === currentGif.rawUrl);
		const visible =
			typeof IntersectionObserver === 'undefined' ||
			(currentGif !== null && gifVisibleUrl === currentGif.rawUrl);
		revokeGifObjectUrl();
		gifError = null;

		if (!currentGif) {
			gifResolvedSrc = '';
			gifLoading = false;
			return;
		}

		if (currentGif.sourceKind === 'direct' && currentGif.directSrc) {
			gifResolvedSrc = currentGif.directSrc;
			gifLoading = false;
			return;
		}

		if (currentGif.sourceKind === 'unsupported') {
			gifResolvedSrc = '';
			gifLoading = false;
			gifError = 'GIF unavailable';
			return;
		}

		if (needsClick) {
			gifResolvedSrc = '';
			gifLoading = false;
			return;
		}

		if (currentGif.sourceKind === 'fetch-blob' && !approvedByUser && !visible) {
			gifResolvedSrc = '';
			gifLoading = true;
			return;
		}

		if (currentGif.sourceKind !== 'fetch-blob' && !approvedByUser) {
			gifResolvedSrc = '';
			gifLoading = false;
			return;
		}

		let active = true;
		const abortController = new AbortController();
		gifResolvedSrc = '';
		gifLoading = true;

		(async () => {
			try {
				const response = await fetch(currentGif.rawUrl, {
					mode: 'cors',
					credentials: 'omit',
					redirect: 'error',
					signal: abortController.signal
				});
				if (!response.ok || response.redirected) {
					throw new Error(`HTTP ${response.status}`);
				}
				const responseMime = response.headers.get('content-type');
				if (!isAllowedGifMediaMime(responseMime)) {
					throw new Error('Unsupported media content type');
				}
				const contentLengthHeader = response.headers.get('content-length');
				if (contentLengthHeader) {
					const declaredLength = Number(contentLengthHeader);
					if (Number.isFinite(declaredLength) && declaredLength > MAX_GIF_EMBED_BYTES) {
						throw new Error('Media exceeds maximum size');
					}
				}
				const blob = await response.blob();
				if (blob.size === 0 || blob.size > MAX_GIF_EMBED_BYTES) {
					throw new Error('Invalid media payload size');
				}
				const finalMime = blob.type || responseMime;
				if (!isAllowedGifMediaMime(finalMime)) {
					throw new Error('Unsupported media content type');
				}
				const objectUrl = URL.createObjectURL(blob);
				if (!active) {
					URL.revokeObjectURL(objectUrl);
					return;
				}
				ownedGifObjectUrl = objectUrl;
				gifResolvedSrc = objectUrl;
				gifLoading = false;
			} catch {
				if (!active || abortController.signal.aborted) return;
				gifResolvedSrc = '';
				gifLoading = false;
				gifError = 'GIF unavailable';
			}
		})();

		return () => {
			active = false;
			abortController.abort();
			revokeGifObjectUrl();
		};
	});

	$effect(() => {
		void gifResolvedSrc;
		if (prefersReducedMotion) {
			if (gifVideoEl && !gifVideoEl.paused) {
				gifVideoEl.pause();
			}
			gifPaused = true;
		} else if (gifVideoEl) {
			gifPaused = gifVideoEl.paused;
		} else {
			gifPaused = false;
		}
	});

	function handleLoadExternalGif() {
		if (!gifEmbed) return;
		gifVisibleUrl = gifEmbed.rawUrl;
		gifApprovedUrl = gifEmbed.rawUrl;
	}

	function handleGifError() {
		revokeGifObjectUrl();
		gifResolvedSrc = '';
		gifLoading = false;
		gifPaused = true;
		gifError = 'GIF unavailable';
	}

	async function toggleGifPlayback() {
		const video = gifVideoEl;
		if (!video) return;
		if (video.paused) {
			try {
				await video.play();
				gifPaused = video.paused;
			} catch {
				gifPaused = video.paused;
			}
		} else {
			video.pause();
			gifPaused = video.paused;
		}
	}

	let senderAccountDid = $derived(stripDidFragment(message.senderDid));
	let isEvent = $derived(message.messageType === 'event');
	let isOwn = $derived(
		Boolean(message.isOwn) || isSameAccountDid(message.senderDid, $auth.user?.did)
	);
	let voiceAudio = $derived(message.audio ?? message.audioAttachment ?? null);
	let showSenderName = $derived(
		!isOwn && isGroup && (clusterPosition === 'single' || clusterPosition === 'first')
	);
	let showAvatar = $derived(!isOwn && (clusterPosition === 'single' || clusterPosition === 'last'));

	let reactPlacement = $derived<PopoverPlacement>(isOwn ? 'top-end' : 'bottom-start');
	let morePlacement = $derived<PopoverPlacement>(isOwn ? 'bottom-end' : 'bottom-start');

	$effect(() => {
		if (senderAccountDid) {
			profiles.resolveProfiles([senderAccountDid]);
		}
	});

	let profile = $derived(senderAccountDid ? $profiles.cache.get(senderAccountDid) : undefined);

	let displayName = $derived.by(() => {
		if (!senderAccountDid) return stripDidFragment(message.senderHandle) || 'Unknown';
		if (profile) return resolveProfileName($profiles.cache, senderAccountDid);
		const cleanHandle = stripDidFragment(message.senderHandle);
		if (cleanHandle && !cleanHandle.startsWith('did:')) {
			return cleanHandle.startsWith('@') ? cleanHandle : `@${cleanHandle}`;
		}
		return resolveProfileName($profiles.cache, senderAccountDid);
	});

	let parsedEnvelope = $derived.by(() => {
		if (!message.content) return null;
		const trimmed = message.content.trim();
		if (!trimmed.startsWith('{')) return null;
		try {
			const obj = JSON.parse(trimmed) as {
				text?: unknown;
				reply?: { messageId?: unknown; senderDid?: unknown; preview?: unknown };
			};
			if (obj && typeof obj === 'object' && typeof obj.text === 'string') {
				const reply: ReplyReference | undefined =
					obj.reply &&
					typeof obj.reply.messageId === 'string' &&
					typeof obj.reply.senderDid === 'string'
						? {
								messageId: obj.reply.messageId,
								senderDid: obj.reply.senderDid,
								preview: typeof obj.reply.preview === 'string' ? obj.reply.preview : ''
							}
						: undefined;
				return { text: obj.text, reply };
			}
		} catch {
			// Plain text starting with '{'
		}
		return null;
	});

	let rawContent = $derived(parsedEnvelope ? parsedEnvelope.text : message.content);
	let replyRef = $derived<ReplyReference | null>(message.reply ?? parsedEnvelope?.reply ?? null);
	let replyAccountDid = $derived(replyRef ? stripDidFragment(replyRef.senderDid) : '');

	$effect(() => {
		if (replyAccountDid) {
			profiles.resolveProfiles([replyAccountDid]);
		}
	});

	let replySenderName = $derived.by(() => {
		if (!replyRef) return '';
		if (isSameAccountDid(replyRef.senderDid, $auth.user?.did)) return 'You';
		return resolveProfileName($profiles.cache, replyAccountDid || replyRef.senderDid);
	});

	let replyPreviewText = $derived(replyRef ? extractMessagePreview(replyRef.preview) : '');

	// Structured post, link, and GIF embeds hydrated from MLS payload
	let embed = $derived(message.embed ?? null);
	let embedPostUri = $derived(
		embed?.type === 'post' && typeof embed.data.uri === 'string' ? embed.data.uri : null
	);

	let linkEmbed = $derived.by(() => {
		if (embed?.type !== 'link') return null;
		return normalizeLinkEmbed(embed.data);
	});

	let gifEmbed = $derived.by(() => {
		if (embed?.type !== 'gif') return null;
		return normalizeGifEmbed(embed.data);
	});

	let gifNeedsClickToLoad = $derived.by(() => {
		if (!gifEmbed) return false;
		if (gifEmbed.sourceKind === 'click-to-load') {
			return gifApprovedUrl !== gifEmbed.rawUrl;
		}
		if (gifEmbed.sourceKind === 'fetch-blob' && $preferences.requireClickToLoadGifs) {
			return gifApprovedUrl !== gifEmbed.rawUrl;
		}
		return false;
	});

	let blueskyUrl = $derived.by(() => {
		if (embedPostUri) return embedPostUri;
		if (!rawContent) return null;
		const bskyMatch = rawContent.match(
			/https:\/\/bsky\.app\/profile\/[^\s/?#]+\/post\/[a-zA-Z0-9]+/
		);
		if (bskyMatch) return bskyMatch[0];
		const atMatch = rawContent.match(/at:\/\/did:[^\s/?#]+\/app\.bsky\.feed\.post\/[a-zA-Z0-9]+/);
		if (atMatch) return atMatch[0];
		return null;
	});

	let textContent = $derived.by(() => {
		if (!rawContent) return '';
		if (!blueskyUrl) return rawContent;
		if (rawContent.trim() === blueskyUrl) return '';
		return rawContent;
	});

	function tokenizeUrls(text: string): TextSegment[] {
		if (!text) return [];
		const segments: TextSegment[] = [];
		const urlRegex = /https?:\/\/[^\s<>"'`]+/g;
		let lastIndex = 0;
		let match: RegExpExecArray | null;

		while ((match = urlRegex.exec(text)) !== null) {
			const start = match.index;
			if (start > lastIndex) {
				segments.push({ kind: 'text', value: text.slice(lastIndex, start) });
			}

			let rawUrl = match[0];
			let trailing = '';
			while (rawUrl.length > 0 && /[.,;:!?)]$/.test(rawUrl)) {
				const lastChar = rawUrl.slice(-1);
				if (lastChar === ')' && rawUrl.includes('(')) break;
				trailing = lastChar + trailing;
				rawUrl = rawUrl.slice(0, -1);
			}

			let validHref: string | null = null;
			try {
				const parsed = new URL(rawUrl);
				if (parsed.protocol === 'https:' || parsed.protocol === 'http:') {
					validHref = parsed.toString();
				}
			} catch {
				validHref = null;
			}

			if (validHref) {
				segments.push({ kind: 'link', href: validHref, label: rawUrl });
			} else {
				segments.push({ kind: 'text', value: rawUrl });
			}

			if (trailing) {
				segments.push({ kind: 'text', value: trailing });
			}
			lastIndex = start + match[0].length;
		}

		if (lastIndex < text.length) {
			segments.push({ kind: 'text', value: text.slice(lastIndex) });
		}

		return segments;
	}

	let textSegments = $derived(tokenizeUrls(textContent));

	let foldedReactions = $derived(foldReactionsByAccount(message.reactions));

	let hasReactions = $derived(Object.keys(foldedReactions).length > 0);

	let copyableText = $derived(
		(rawContent || voiceAudio?.transcript || linkEmbed?.url || '').trim()
	);

	function hasReacted(emoji: string): boolean {
		return hasAccountReacted(foldedReactions, emoji, $auth.user?.did);
	}

	function hidePopoverSafe(el: HTMLElement | undefined) {
		try {
			if (el && typeof el.hidePopover === 'function' && el.matches(':popover-open')) {
				el.hidePopover();
			}
		} catch {
			// Ignore if Popover API is unavailable in test DOM
		}
	}

	function clearManualPopoverPosition(el: HTMLElement | undefined) {
		if (!el) return;
		el.style.removeProperty('position');
		el.style.removeProperty('inset');
		el.style.removeProperty('margin');
		el.style.removeProperty('left');
		el.style.removeProperty('top');
	}

	function syncPopoverOpenState() {
		const reactOpen = Boolean(reactPopoverEl?.matches?.(':popover-open'));
		const moreOpen = Boolean(morePopoverEl?.matches?.(':popover-open'));
		anyPopoverOpen = reactOpen || moreOpen;
	}

	function handleReactToggle(event: Event) {
		const toggleEvent = event as ToggleEvent;
		syncPopoverOpenState();
		if (toggleEvent.newState === 'open' && reactPopoverEl && reactTriggerEl) {
			positionPopoverFallback(reactPopoverEl, reactTriggerEl, reactPlacement, 6);
		}
	}

	function handleMoreToggle(event: Event) {
		const toggleEvent = event as ToggleEvent;
		syncPopoverOpenState();
		if (toggleEvent.newState === 'open' && morePopoverEl) {
			if (moreOpenedAtPoint) {
				positionPopoverAtPoint(morePopoverEl, contextPoint.x, contextPoint.y);
			} else if (moreTriggerEl) {
				clearManualPopoverPosition(morePopoverEl);
				positionPopoverFallback(morePopoverEl, moreTriggerEl, morePlacement, 6);
			}
		} else if (toggleEvent.newState === 'closed') {
			moreOpenedAtPoint = false;
			clearManualPopoverPosition(morePopoverEl);
		}
	}

	function handleMoreButtonClick() {
		moreOpenedAtPoint = false;
		clearManualPopoverPosition(morePopoverEl);
	}

	function handleBubbleContextMenu(event: MouseEvent) {
		if (typeof window !== 'undefined') {
			const selectedText = window.getSelection()?.toString().trim();
			if (selectedText) return;
		}
		if (!morePopoverEl || typeof morePopoverEl.showPopover !== 'function') return;
		event.preventDefault();
		moreOpenedAtPoint = true;
		contextPoint = { x: event.clientX, y: event.clientY };
		try {
			if (morePopoverEl.matches(':popover-open')) {
				positionPopoverAtPoint(morePopoverEl, contextPoint.x, contextPoint.y);
			} else {
				morePopoverEl.showPopover();
			}
		} catch {
			moreOpenedAtPoint = false;
		}
	}

	function attachContextMenu(node: HTMLElement): { destroy: () => void } {
		node.addEventListener('contextmenu', handleBubbleContextMenu);
		return {
			destroy() {
				node.removeEventListener('contextmenu', handleBubbleContextMenu);
			}
		};
	}

	async function toggleQuickReaction(emoji: string) {
		const myDid = stripDidFragment($auth.user?.did);
		if (!myDid) return;
		const action: 'add' | 'remove' = hasReacted(emoji) ? 'remove' : 'add';

		messages.applyReaction({
			conversationId: message.conversationId,
			messageId: message.id,
			senderDid: myDid,
			emoji,
			action
		});
		hidePopoverSafe(reactPopoverEl);
		hidePopoverSafe(morePopoverEl);
		announce(action === 'add' ? `Added ${emoji} reaction` : `Removed ${emoji} reaction`);

		try {
			await api.sendReaction(message.conversationId, message.id, emoji, action);
		} catch (err) {
			console.error('[catmos] Failed to send reaction:', err);
			messages.applyReaction({
				conversationId: message.conversationId,
				messageId: message.id,
				senderDid: myDid,
				emoji,
				action: action === 'add' ? 'remove' : 'add'
			});
			showToast({ message: 'Could not update reaction.', tone: 'error' });
		}
	}

	function handleReplyClick() {
		hidePopoverSafe(morePopoverEl);
		onReply?.(message);
	}

	async function handleCopyText() {
		hidePopoverSafe(morePopoverEl);
		if (!copyableText) return;
		try {
			await navigator.clipboard.writeText(copyableText);
			showToast({ message: 'Copied message text', tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy to clipboard.', tone: 'error' });
		}
	}

	function jumpToMessage(targetId: string) {
		hidePopoverSafe(morePopoverEl);
		if (onJumpToMessage) {
			onJumpToMessage(targetId);
			return;
		}
		if (typeof document === 'undefined') return;
		const escaped =
			typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
				? CSS.escape(targetId)
				: targetId.replace(/"/g, '\\"');
		const el = document.querySelector(`[data-message-id="${escaped}"]`);
		if (el) {
			const reduced =
				typeof window !== 'undefined' &&
				window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
			el.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth', block: 'center' });
		}
	}

	async function handleRetry() {
		hidePopoverSafe(morePopoverEl);
		await messages.retryMessage(message.conversationId, message.id);
	}

	function handleRemoveFailed() {
		hidePopoverSafe(morePopoverEl);
		messages.deleteFailedMessage(message.conversationId, message.id);
		announce('Removed unsent message');
	}
</script>

{#if isEvent}
	<div class="event-message" data-message-id={message.id}>
		<div class="event-line" aria-hidden="true"></div>
		<span class="event-content">{isOwn ? 'You' : displayName}: {message.content}</span>
		<div class="event-line" aria-hidden="true"></div>
	</div>
{:else}
	<article
		class="message-row"
		class:own={isOwn}
		class:failed={message.status === 'failed'}
		class:highlighted
		class:popover-open={anyPopoverOpen}
		data-message-id={message.id}
		data-cluster={clusterPosition}
		aria-label={`${isOwn ? 'You' : displayName} at ${formatClockTime(message.timestamp)}`}
	>
		{#if !isOwn}
			<div class="avatar-slot">
				{#if showAvatar}
					<Avatar
						src={profile?.avatar ?? null}
						name={displayName}
						id={senderAccountDid || message.senderDid}
						size={32}
						shape="circle"
					/>
				{/if}
			</div>
		{/if}

		<div class="bubble-column">
			{#if showSenderName}
				<span class="sender-name">{displayName}</span>
			{/if}

			<div class="bubble-line">
				<div
					class="bubble"
					class:own={isOwn}
					class:has-image={Boolean(message.image)}
					class:failed={message.status === 'failed'}
					data-cluster={clusterPosition}
					use:attachContextMenu
				>
					{#if replyRef}
						<button
							type="button"
							class="reply-quote"
							onclick={() => jumpToMessage(replyRef.messageId)}
						>
							<span class="reply-quote-sender">{replySenderName}</span>
							<span class="reply-quote-text">{replyPreviewText || 'Quoted message'}</span>
							<span class="visually-hidden"> — Jump to quoted message</span>
						</button>
					{/if}

					{#if message.image}
						<MessageImage image={message.image} fallbackAlt={rawContent || undefined} />
					{/if}

					{#if voiceAudio}
						<VoicePlayer audio={voiceAudio} isOwnMessage={isOwn} />
					{/if}

					{#if textSegments.length > 0}
						<div class="bubble-text">
							{#each textSegments as seg, idx (idx)}
								{#if seg.kind === 'link'}
									<a href={seg.href} target="_blank" rel="noopener noreferrer" class="bubble-link">
										{seg.label}
									</a>
								{:else}
									{seg.value}
								{/if}
							{/each}
						</div>
					{/if}

					{#if blueskyUrl}
						<BlueskyEmbed url={blueskyUrl} inOwnBubble={isOwn} />
					{/if}

					{#if linkEmbed}
						<a class="link-card" href={linkEmbed.url} target="_blank" rel="noopener noreferrer">
							{#if linkEmbed.title}
								<span class="link-card-title">{linkEmbed.title}</span>
							{/if}
							{#if linkEmbed.description}
								<span class="link-card-desc">{linkEmbed.description}</span>
							{/if}
							<span class="link-card-footer">
								<span class="link-card-domain">{linkEmbed.domain}</span>
								<Icon name="external-link" size={14} />
							</span>
						</a>
					{/if}

					{#if gifEmbed}
						<div class="gif-embed-wrap">
							{#if gifResolvedSrc && !gifError}
								<video
									bind:this={gifVideoEl}
									class="gif-embed"
									src={gifResolvedSrc}
									title={gifEmbed.title}
									aria-label={gifEmbed.title}
									style={`aspect-ratio: ${gifEmbed.width} / ${gifEmbed.height};`}
									autoplay={!prefersReducedMotion}
									controls={prefersReducedMotion}
									loop
									muted
									playsinline
									onplay={() => {
										gifPaused = false;
									}}
									onpause={() => {
										gifPaused = true;
									}}
									onerror={handleGifError}
								></video>
								<button
									type="button"
									class="gif-toggle"
									aria-pressed={gifPaused}
									aria-label={gifPaused ? `Play ${gifEmbed.title}` : `Pause ${gifEmbed.title}`}
									title={gifPaused ? 'Play GIF' : 'Pause GIF'}
									onclick={toggleGifPlayback}
								>
									<Icon name={gifPaused ? 'play' : 'pause'} size={14} />
								</button>
							{:else if gifNeedsClickToLoad}
								<div
									class="gif-click-to-load"
									role="group"
									aria-label={`External GIF from ${gifEmbed.hostname ?? 'external host'}`}
									style={`aspect-ratio: ${gifEmbed.width} / ${gifEmbed.height};`}
								>
									<Icon name="shield" size={20} />
									<span class="gif-click-to-load-label">External GIF</span>
									{#if gifEmbed.hostname}
										<span class="gif-click-to-load-host">{gifEmbed.hostname}</span>
									{/if}
									{#if gifEmbed.title !== 'GIF'}
										<span class="gif-fallback-title">{gifEmbed.title}</span>
									{/if}
									<button
										type="button"
										class="gif-load-btn"
										aria-label={gifEmbed.hostname
											? `Load GIF from ${gifEmbed.hostname}`
											: `Load ${gifEmbed.title}`}
										onclick={handleLoadExternalGif}
									>
										Load GIF
									</button>
								</div>
							{:else if gifLoading}
								<div
									bind:this={gifPlaceholderEl}
									class="gif-placeholder"
									style={`aspect-ratio: ${gifEmbed.width} / ${gifEmbed.height};`}
								>
									<progress class="catmos-progress" aria-label={`Loading ${gifEmbed.title}`}
									></progress>
								</div>
							{:else}
								<div
									class="gif-fallback"
									role="group"
									aria-label={`${gifEmbed.title}: ${gifError ?? 'GIF unavailable'}`}
									style={`aspect-ratio: ${gifEmbed.width} / ${gifEmbed.height};`}
								>
									<Icon name="alert-triangle" size={20} />
									<span class="gif-fallback-status">{gifError ?? 'GIF unavailable'}</span>
									{#if gifEmbed.title !== 'GIF'}
										<span class="gif-fallback-title">{gifEmbed.title}</span>
									{/if}
								</div>
							{/if}
						</div>
					{/if}

					<div class="bubble-meta">
						<time class="bubble-time tabular-nums" datetime={message.timestamp}>
							{formatClockTime(message.timestamp)}
						</time>

						{#if isOwn}
							{#if message.status === 'sending'}
								<span class="delivery-sending">
									<span class="sending-dot" aria-hidden="true"></span>
									<span>Sending</span>
								</span>
							{:else if message.status === 'sent'}
								<span class="delivery-icon">
									<Icon name="check" size={14} label="Sent" />
								</span>
							{:else if message.status === 'delivered'}
								<span class="delivery-icon">
									<Icon name="check-double" size={14} label="Delivered" />
								</span>
							{:else if message.status === 'read'}
								<span class="delivery-icon read">
									<Icon name="check-double-read" size={14} label="Read" />
								</span>
							{/if}
						{/if}
					</div>
				</div>

				<div class="message-actions" role="group" aria-label="Message actions">
					{#if onReply}
						<button
							type="button"
							class="action-btn action-btn--secondary"
							onclick={handleReplyClick}
							aria-label="Reply to message"
							title="Reply"
						>
							<Icon name="reply" size={15} />
						</button>
					{/if}

					<button
						bind:this={reactTriggerEl}
						type="button"
						class="action-btn action-btn--secondary"
						popovertarget={reactPopoverId}
						style={`anchor-name: ${reactAnchorName};`}
						aria-label="Add reaction"
						title="Add reaction"
					>
						<Icon name="smile" size={15} />
					</button>
					<div
						bind:this={reactPopoverEl}
						id={reactPopoverId}
						popover="auto"
						class="catmos-popover quick-react-popover"
						aria-label="Quick reactions"
						data-anchored="true"
						data-placement={reactPlacement}
						style={`position-anchor: ${reactAnchorName};`}
						ontoggle={handleReactToggle}
						use:useRovingMenu={{ role: 'toolbar', orientation: 'horizontal' }}
					>
						{#each QUICK_REACTION_EMOJIS as emoji (emoji)}
							{@const reacted = hasReacted(emoji)}
							<button
								type="button"
								class="quick-emoji-btn"
								aria-pressed={reacted}
								onclick={() => toggleQuickReaction(emoji)}
								aria-label={reacted ? `Remove ${emoji} reaction` : `React with ${emoji}`}
							>
								{emoji}
							</button>
						{/each}
					</div>

					<button
						bind:this={moreTriggerEl}
						type="button"
						class="action-btn action-btn--more"
						popovertarget={morePopoverId}
						onclick={handleMoreButtonClick}
						style={`anchor-name: ${moreAnchorName};`}
						aria-label="More message actions"
						title="More actions"
					>
						<Icon name="more-horizontal" size={15} />
					</button>
					<div
						bind:this={morePopoverEl}
						id={morePopoverId}
						popover="auto"
						class="catmos-popover more-menu-popover"
						aria-label="Message actions"
						data-anchored="true"
						data-placement={morePlacement}
						style={`position-anchor: ${moreAnchorName};`}
						ontoggle={handleMoreToggle}
						use:useRovingMenu={{
							role: 'menu',
							orientation: 'vertical',
							horizontalGroupSelector: '.more-quick-react'
						}}
					>
						<div
							class="more-quick-react"
							role="group"
							aria-label="Quick reactions"
							data-roving-orientation="horizontal"
						>
							{#each QUICK_REACTION_EMOJIS as emoji (emoji)}
								{@const reacted = hasReacted(emoji)}
								<button
									type="button"
									role="menuitemcheckbox"
									class="more-emoji-btn"
									aria-checked={reacted}
									onclick={() => toggleQuickReaction(emoji)}
									aria-label={reacted ? `Remove ${emoji} reaction` : `React with ${emoji}`}
								>
									{emoji}
								</button>
							{/each}
						</div>

						{#if onReply}
							<button type="button" class="popover-menu-btn" onclick={handleReplyClick}>
								<Icon name="reply" size={15} />
								<span>Reply</span>
							</button>
						{/if}

						{#if copyableText}
							<button type="button" class="popover-menu-btn" onclick={handleCopyText}>
								<Icon name="copy" size={15} />
								<span>Copy text</span>
							</button>
						{/if}

						{#if replyRef}
							<button
								type="button"
								class="popover-menu-btn"
								onclick={() => jumpToMessage(replyRef.messageId)}
							>
								<Icon name="arrow-down" size={15} />
								<span>Jump to quoted message</span>
							</button>
						{/if}

						{#if message.status === 'failed'}
							<button type="button" class="popover-menu-btn" onclick={handleRetry}>
								<Icon name="refresh" size={15} />
								<span>Retry send</span>
							</button>
							<button type="button" class="popover-menu-btn danger" onclick={handleRemoveFailed}>
								<Icon name="trash" size={15} />
								<span>Remove message</span>
							</button>
						{/if}
					</div>
				</div>
			</div>

			{#if message.status === 'failed'}
				<div class="failed-bar" role="alert">
					<span class="failed-label" title={message.errorReason || 'Message could not be sent'}>
						<Icon name="alert-triangle" size={14} />
						<span>{message.errorReason || 'Not sent'}</span>
					</span>
					<button type="button" class="failed-action retry" onclick={handleRetry}>Retry</button>
					<button type="button" class="failed-action remove" onclick={handleRemoveFailed}>
						Remove
					</button>
				</div>
			{/if}

			{#if hasReactions}
				<Reactions
					reactions={foldedReactions}
					conversationId={message.conversationId}
					messageId={message.id}
					{isOwn}
					showAddTrigger={true}
				/>
			{/if}
		</div>
	</article>
{/if}

<style>
	/* Event lines */
	.event-message {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: var(--space-3);
	}

	.event-line {
		flex: 1;
		block-size: 1px;
		background: var(--border);
	}

	.event-content {
		overflow-wrap: anywhere;
		text-align: center;
		color: var(--text-muted);
		font-size: var(--text-xs);
		font-weight: 500;
		user-select: text;
	}

	/* Message row layout */
	.message-row {
		display: flex;
		align-items: flex-end;
		gap: var(--space-2);
		border-radius: var(--radius-md);
		padding-block: 1px;
		padding-inline: var(--space-1);
		transition: background-color var(--dur-normal) var(--ease-out);
	}

	.message-row.own {
		flex-direction: row-reverse;
	}

	.message-row.highlighted {
		background: var(--bg-selected);
	}

	.avatar-slot {
		inline-size: 2rem;
		flex-shrink: 0;
		display: flex;
		align-items: flex-end;
		justify-content: center;
	}

	.bubble-column {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		min-inline-size: 0;
		max-inline-size: min(64ch, 84%);
	}

	.message-row.own .bubble-column {
		align-items: flex-end;
	}

	.sender-name {
		font-size: var(--text-xs);
		font-weight: 600;
		line-height: 1.35;
		color: var(--text-secondary);
		margin-block-end: 3px;
		margin-inline-start: var(--space-3);
	}

	.bubble-line {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		max-inline-size: 100%;
		min-inline-size: 0;
	}

	.message-row.own .bubble-line {
		flex-direction: row-reverse;
	}

	/* Signature Catbird bubble geometry */
	.bubble {
		padding-block: var(--density-bubble-py);
		padding-inline: var(--density-bubble-px);
		background: var(--bg-bubble-other);
		color: var(--text-primary);
		border-radius: var(--radius-lg);
		word-break: break-word;
		min-inline-size: 0;
		max-inline-size: 100%;
	}

	.bubble:not(.own)[data-cluster='single'] {
		border-radius: var(--radius-lg) var(--radius-lg) var(--radius-lg) var(--radius-xs);
	}

	.bubble:not(.own)[data-cluster='first'] {
		border-radius: var(--radius-lg) var(--radius-lg) var(--radius-lg) var(--radius-sm);
	}

	.bubble:not(.own)[data-cluster='middle'] {
		border-radius: var(--radius-sm) var(--radius-lg) var(--radius-lg) var(--radius-sm);
	}

	.bubble:not(.own)[data-cluster='last'] {
		border-radius: var(--radius-sm) var(--radius-lg) var(--radius-lg) var(--radius-xs);
	}

	.bubble.own {
		background: var(--bubble-own-bg);
		color: var(--text-on-bubble-own);
	}

	.bubble.own[data-cluster='single'] {
		border-radius: var(--radius-lg) var(--radius-lg) var(--radius-xs) var(--radius-lg);
	}

	.bubble.own[data-cluster='first'] {
		border-radius: var(--radius-lg) var(--radius-lg) var(--radius-sm) var(--radius-lg);
	}

	.bubble.own[data-cluster='middle'] {
		border-radius: var(--radius-lg) var(--radius-sm) var(--radius-sm) var(--radius-lg);
	}

	.bubble.own[data-cluster='last'] {
		border-radius: var(--radius-lg) var(--radius-sm) var(--radius-xs) var(--radius-lg);
	}

	.bubble.has-image {
		inline-size: min(calc(26.25rem + 2 * var(--density-bubble-px)), 100%);
		max-inline-size: min(calc(26.25rem + 2 * var(--density-bubble-px)), 100%);
	}

	.bubble.failed {
		opacity: 0.84;
	}

	:global(html[data-contrast='more']) .bubble.failed {
		opacity: 1;
		outline: 1.5px dashed var(--danger-text);
		outline-offset: 1px;
	}

	@media (forced-colors: active) {
		.bubble.failed {
			outline: 1.5px dashed CanvasText;
			outline-offset: 1px;
		}
	}

	.bubble-text {
		font-size: var(--text-body);
		line-height: 1.48;
		white-space: pre-wrap;
		text-wrap: pretty;
		user-select: text;
	}

	.bubble-link {
		color: var(--text-link);
		text-decoration: underline;
		text-underline-offset: 2px;
		word-break: break-all;
	}

	.bubble.own .bubble-link {
		color: var(--text-on-bubble-own);
	}

	/* Hydrated external link card embed */
	.link-card {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		margin-block-start: var(--space-2);
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
		background: color-mix(in oklab, var(--bg-app) 64%, transparent);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		color: var(--text-primary);
		text-decoration: none;
		inline-size: 100%;
		max-inline-size: 100%;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.link-card:hover {
		background: color-mix(in oklab, var(--bg-app) 78%, transparent);
		border-color: var(--border-strong);
		text-decoration: none;
	}

	.bubble.own .link-card {
		background: var(--own-embed-bg);
		border-color: rgba(255, 255, 255, 0.24);
		color: var(--text-on-bubble-own);
	}

	.bubble.own .link-card:hover {
		background: var(--own-embed-bg-hover);
		border-color: rgba(255, 255, 255, 0.36);
	}

	.link-card-title {
		font-size: var(--text-body);
		font-weight: 600;
		line-height: 1.35;
		color: var(--text-primary);
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}

	.link-card-desc {
		font-size: var(--text-sm);
		line-height: 1.42;
		color: var(--text-secondary);
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}

	.link-card-footer {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		margin-block-start: 2px;
		font-size: var(--text-xs);
		font-weight: 500;
		color: var(--text-link);
		min-inline-size: 0;
	}

	.link-card-domain {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.bubble.own .link-card-title,
	.bubble.own .link-card-footer {
		color: var(--text-on-bubble-own);
	}

	.bubble.own .link-card-desc {
		color: var(--text-on-bubble-own-muted);
	}

	/* Hydrated GIF video embed */
	.gif-embed-wrap {
		position: relative;
		display: block;
		inline-size: 100%;
		min-inline-size: 12rem;
		max-inline-size: min(20rem, 100%);
		margin-block-start: var(--space-2);
	}

	.gif-embed {
		display: block;
		inline-size: 100%;
		max-block-size: 20rem;
		border-radius: var(--radius-md);
		object-fit: cover;
		background: var(--bg-surface);
	}

	.gif-placeholder,
	.gif-click-to-load,
	.gif-fallback {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--space-1);
		inline-size: 100%;
		min-block-size: 7rem;
		max-block-size: 20rem;
		padding: var(--space-4);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-secondary);
		font-size: var(--text-sm);
		text-align: center;
	}

	.gif-click-to-load-label {
		font-weight: 600;
		color: var(--text-primary);
	}

	.gif-click-to-load-host {
		font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
		font-size: var(--text-xs);
		color: var(--text-secondary);
		overflow-wrap: anywhere;
	}

	.gif-load-btn {
		margin-block-start: var(--space-2);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: max(2rem, var(--touch-min));
		padding-block: var(--space-1);
		padding-inline: var(--space-3);
		border-radius: var(--radius-full);
		border: 1px solid var(--border);
		background: var(--bg-elevated);
		color: var(--text-primary);
		font-size: var(--text-xs);
		font-weight: 600;
		cursor: pointer;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.gif-load-btn:hover {
		background: var(--bg-hover);
	}

	.gif-load-btn:focus-visible {
		outline: 2px solid var(--focus-ring, var(--accent-fill));
		outline-offset: 2px;
	}

	.gif-fallback {
		color: var(--danger-text);
	}

	.gif-fallback-status {
		font-weight: 600;
	}

	.gif-fallback-title {
		color: var(--text-secondary);
		font-size: var(--text-xs);
		overflow-wrap: anywhere;
	}

	.gif-toggle {
		position: absolute;
		inset-block-start: var(--space-2);
		inset-inline-end: var(--space-2);
		z-index: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(1.75rem, var(--touch-min));
		min-block-size: max(1.75rem, var(--touch-min));
		padding: 0;
		border: 1px solid rgb(255 255 255 / 0.25);
		border-radius: var(--radius-full);
		background: rgb(15 23 42 / 0.72);
		color: #ffffff;
		cursor: pointer;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			transform var(--dur-fast) var(--ease-out);
	}

	.gif-toggle:hover {
		background: rgb(15 23 42 / 0.88);
	}

	.gif-toggle:focus-visible {
		outline: 2px solid var(--focus-ring, #ffffff);
		outline-offset: 2px;
	}

	@media (forced-colors: active) {
		.gif-toggle {
			background: ButtonFace;
			color: ButtonText;
			border: 2px solid ButtonText;
		}
	}

	/* Quoted reply inside bubble */
	.reply-quote {
		display: flex;
		flex-direction: column;
		gap: 2px;
		inline-size: 100%;
		padding-block: 6px;
		padding-inline: var(--space-3);
		margin-block-end: var(--space-2);
		background: color-mix(in oklab, var(--bg-app) 50%, transparent);
		border-inline-start: 2.5px solid var(--accent-fill);
		border-radius: var(--radius-sm);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.reply-quote:hover {
		background: color-mix(in oklab, var(--bg-app) 72%, transparent);
	}

	.bubble.own .reply-quote {
		background: var(--own-embed-bg);
		border-inline-start-color: var(--text-on-bubble-own);
	}

	.bubble.own .reply-quote:hover {
		background: var(--own-embed-bg-hover);
	}

	.reply-quote-sender {
		font-size: var(--text-xs);
		font-weight: 600;
		line-height: 1.3;
		color: var(--text-link);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.bubble.own .reply-quote-sender {
		color: var(--text-on-bubble-own);
	}

	.reply-quote-text {
		font-size: var(--text-xs);
		line-height: 1.38;
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-inline-size: 28rem;
		user-select: text;
	}

	.bubble.own .reply-quote-text {
		color: var(--text-on-bubble-own-muted);
	}

	/* Timestamp and delivery receipts (AA contrast, never opacity: 0.6) */
	.bubble-meta {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: var(--space-1);
		margin-block-start: 3px;
	}

	.bubble-time {
		font-size: var(--text-xs);
		line-height: 1.25;
		color: var(--text-muted);
	}

	.bubble.own .bubble-time {
		color: var(--text-on-bubble-own-muted);
	}

	.delivery-sending {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		font-size: var(--text-xs);
		color: var(--text-on-bubble-own-muted);
	}

	.sending-dot {
		inline-size: 0.375rem;
		block-size: 0.375rem;
		border-radius: var(--radius-full);
		background: var(--text-on-bubble-own);
	}

	@media (prefers-reduced-motion: no-preference) {
		.sending-dot {
			animation: sending-pulse 1.2s ease-in-out infinite;
		}
	}

	@keyframes sending-pulse {
		0%,
		100% {
			opacity: 0.45;
		}
		50% {
			opacity: 1;
		}
	}

	.delivery-icon {
		display: inline-flex;
		align-items: center;
		color: var(--text-on-bubble-own-muted);
	}

	.delivery-icon.read {
		color: var(--text-on-bubble-own);
	}

	/* Calm hover-revealed message action pill (always reachable on touch & keyboard focus) */
	.message-actions {
		display: inline-flex;
		align-items: center;
		gap: 1px;
		flex-shrink: 0;
		padding: 2px;
		border-radius: var(--radius-full);
		transition: opacity var(--dur-fast) var(--ease-out);
	}

	.action-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(1.75rem, var(--touch-min));
		min-block-size: max(1.75rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	@media (hover: hover) and (pointer: fine) {
		.message-actions {
			opacity: 0;
			pointer-events: none;
			background: var(--bg-elevated);
			border: 1px solid var(--border);
			box-shadow: var(--shadow-sm);
		}

		.message-row:hover .message-actions,
		.message-row:focus-within .message-actions,
		.message-row.popover-open .message-actions {
			opacity: 1;
			pointer-events: auto;
		}
	}

	@media (pointer: coarse), (hover: none) {
		.message-actions {
			opacity: 1;
			pointer-events: auto;
		}
	}

	.action-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.action-btn:active {
		background: var(--bg-active);
	}

	/* Quick emoji popover */
	.quick-react-popover {
		min-inline-size: auto;
		padding: var(--space-1);
		border-radius: var(--radius-full);
	}

	.quick-react-popover:popover-open {
		display: flex;
		align-items: center;
		gap: 2px;
	}

	.quick-emoji-btn {
		min-inline-size: max(2.25rem, var(--touch-min));
		min-block-size: max(2.25rem, var(--touch-min));
		border-radius: var(--radius-full);
		font-size: 1.125rem;
		line-height: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	@media (prefers-reduced-motion: no-preference) {
		.quick-emoji-btn {
			transition:
				background-color var(--dur-fast) var(--ease-out),
				transform var(--dur-fast) var(--ease-out);
		}

		.quick-emoji-btn:hover {
			transform: scale(1.12);
		}
	}

	.quick-emoji-btn:hover {
		background: var(--bg-hover);
	}

	.quick-emoji-btn[aria-pressed='true'] {
		background: var(--bg-selected);
	}

	/* More actions popover */
	.more-menu-popover:popover-open {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.more-quick-react {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 2px;
		padding-block-end: var(--space-1);
		margin-block-end: var(--space-1);
		border-block-end: 1px solid var(--border);
	}

	.more-emoji-btn {
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		font-size: 1.0625rem;
		line-height: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.more-emoji-btn:hover {
		background: var(--bg-hover);
	}

	.more-emoji-btn[aria-checked='true'] {
		background: var(--bg-selected);
	}

	.popover-menu-btn {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-block: var(--space-1);
		padding-inline: var(--space-3);
		border-radius: var(--radius-xs);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.popover-menu-btn:hover {
		background: var(--bg-hover);
	}

	.popover-menu-btn.danger {
		color: var(--danger-text);
	}

	/* Failed message inline recovery bar */
	.failed-bar {
		display: inline-flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--space-1);
		margin-block-start: 4px;
		font-size: var(--text-xs);
	}

	.failed-label {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-weight: 600;
		color: var(--danger-text);
		margin-inline-end: var(--space-1);
	}

	.failed-action {
		font-size: var(--text-xs);
		font-weight: 600;
		min-block-size: max(1.625rem, var(--touch-min));
		padding-inline: var(--space-2);
		border-radius: var(--radius-full);
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.failed-action.retry {
		color: var(--text-link);
	}

	.failed-action.retry:hover {
		background: var(--bg-hover);
		text-decoration: underline;
	}

	.failed-action.remove {
		color: var(--danger-text);
	}

	.failed-action.remove:hover {
		background: var(--danger-bg);
	}

	@media (max-width: 767px) {
		.bubble-column {
			max-inline-size: 88%;
		}
	}

	@media (max-width: 520px) {
		.bubble-column {
			max-inline-size: 92%;
		}

		.action-btn--secondary {
			display: none;
		}
	}
</style>
