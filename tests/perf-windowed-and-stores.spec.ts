import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import {
	computeFixedWindow,
	computeVariableWindow,
	getDensityClusterGapPx,
	VariableHeightTracker
} from '../src/lib/virtual-window.ts';
import { messages, typingByConversation, typingFor } from '../src/lib/stores/messages.ts';
import { drafts } from '../src/lib/stores/drafts.ts';
import { conversations, parseConversationTimeMs } from '../src/lib/stores/conversations.ts';
import { useRovingMenu } from '../src/lib/utils/popover.ts';
import type { Conversation, Message } from '../src/lib/tauri.ts';

function makeMessage(id: string, seq: number, conversationId = 'room-1'): Message {
	return {
		id,
		conversationId,
		senderDid: 'did:plc:alice0001',
		senderHandle: 'alice.bsky.social',
		content: `Message ${seq}`,
		timestamp: new Date(1_700_000_000_000 + seq * 1000).toISOString(),
		sequenceNumber: seq,
		status: 'delivered',
		isOwn: false,
		messageType: 'text'
	};
}

function makeConversation(id: string, lastMessageAt: string): Conversation {
	return {
		id,
		displayName: `Room ${id}`,
		members: ['did:plc:alice0001', 'did:plc:bob0002'],
		unreadCount: 0,
		isGroup: false,
		lastMessageAt
	};
}

describe('Windowed list helpers (virtual-window.ts)', () => {
	it('bounds mounted items in VariableHeightTracker and preserves measured heights across prepend', () => {
		const tracker = new VariableHeightTracker(72);
		const initial = Array.from({ length: 500 }, (_, i) => ({ id: `m-${i + 50}`, height: 64 }));
		tracker.setSize('m-50', 120);
		tracker.setSize('m-250', 180);

		const layout1 = tracker.buildLayout(
			initial,
			(item) => item.id,
			() => 72,
			4
		);
		const win1 = computeVariableWindow(layout1, 15_000, 600, 300);

		assert.ok(win1.endIndex - win1.startIndex < 40, 'mounted window must stay bounded');
		assert.ok(win1.topSpacerPx > 0, 'top spacer must offset scrolled-past rows');
		assert.ok(win1.bottomSpacerPx > 0, 'bottom spacer must reserve off-screen tail');
		assert.equal(layout1.sizes[0], 120, 'measured height must override estimate');

		// Prepend 50 older messages and verify existing measured heights and anchor delta
		const anchorId = 'm-50';
		const anchorOffsetBefore = layout1.offsets[0];
		const older = Array.from({ length: 50 }, (_, i) => ({ id: `m-${i}`, height: 64 }));
		const combined = [...older, ...initial];
		const layout2 = tracker.buildLayout(
			combined,
			(item) => item.id,
			() => 72,
			4
		);

		assert.equal(layout2.sizes[50], 120, 'measured height of m-50 must survive prepend');
		assert.equal(layout2.sizes[250], 180, 'measured height of m-250 must survive prepend');
		const anchorOffsetAfter = layout2.offsets[combined.findIndex((item) => item.id === anchorId)];
		assert.equal(
			anchorOffsetAfter - anchorOffsetBefore,
			50 * (72 + 4),
			'prepend offset delta must equal prepended height + gaps'
		);
	});

	it('computes fixed-height windows for large conversation lists in O(1)', () => {
		const winTop = computeFixedWindow(200, 64, 0, 640, 4);
		assert.equal(winTop.startIndex, 0);
		assert.equal(winTop.endIndex, 14);
		assert.equal(winTop.topSpacerPx, 0);
		assert.equal(winTop.bottomSpacerPx, (200 - 14) * 64);

		const winMid = computeFixedWindow(200, 64, 6400, 640, 4);
		assert.equal(winMid.startIndex, 96);
		assert.equal(winMid.endIndex, 114);
		assert.equal(winMid.topSpacerPx, 96 * 64);
		assert.equal(winMid.bottomSpacerPx, (200 - 114) * 64);
	});

	it('keeps top spacer + rendered rows + intervening gaps + bottom spacer constant at every scroll offset', () => {
		const tracker = new VariableHeightTracker(20);
		const rows = Array.from({ length: 10 }, (_, i) => ({ id: `r-${i}` }));
		const layout = tracker.buildLayout(
			rows,
			(r) => r.id,
			() => 20,
			4
		);

		assert.equal(layout.totalHeight, 236);

		const sumRenderedHeight = (win: ReturnType<typeof computeVariableWindow>) => {
			let rowsHeight = 0;
			for (let i = win.startIndex; i < win.endIndex; i += 1) {
				rowsHeight += layout.sizes[i];
			}
			const gaps = Math.max(0, win.endIndex - win.startIndex - 1) * layout.gap;
			return win.topSpacerPx + rowsHeight + gaps + win.bottomSpacerPx;
		};

		const win0 = computeVariableWindow(layout, 0, 60, 0);
		assert.equal(sumRenderedHeight(win0), 236);
		assert.equal(win0.bottomSpacerPx, 168);

		const win72 = computeVariableWindow(layout, 72, 60, 0);
		assert.equal(sumRenderedHeight(win72), 236);
		assert.equal(win72.bottomSpacerPx, 96);

		const win176 = computeVariableWindow(layout, 176, 60, 0);
		assert.equal(sumRenderedHeight(win176), 236);
		assert.equal(win176.bottomSpacerPx, 0);

		for (let offset = 0; offset <= layout.totalHeight; offset += 4) {
			const win = computeVariableWindow(layout, offset, 60, 0);
			assert.equal(
				sumRenderedHeight(win),
				layout.totalHeight,
				`rendered height must equal totalHeight at scroll offset ${offset}`
			);
		}
	});

	it('maintains constant total height and scroll anchoring at both densities including after prepend', () => {
		const densities: Array<{ mode: 'comfortable' | 'compact'; expectedGap: number }> = [
			{ mode: 'comfortable', expectedGap: 3 },
			{ mode: 'compact', expectedGap: 2 }
		];

		for (const { mode, expectedGap } of densities) {
			const gap = getDensityClusterGapPx(mode);
			assert.equal(gap, expectedGap);

			const tracker = new VariableHeightTracker(68);
			const initial = Array.from({ length: 40 }, (_, i) => ({
				id: `msg-${i + 25}`,
				height: 44 + (i % 5) * 28
			}));
			for (const row of initial) {
				tracker.setSize(row.id, row.height);
			}

			const layoutBefore = tracker.buildLayout(
				initial,
				(r) => r.id,
				() => 68,
				gap
			);

			const assertConstantHeight = (layout: typeof layoutBefore, label: string) => {
				for (const overscan of [0, 120]) {
					for (let scrollTop = 0; scrollTop <= layout.totalHeight; scrollTop += 37) {
						const win = computeVariableWindow(layout, scrollTop, 240, overscan);
						let rowsHeight = 0;
						for (let i = win.startIndex; i < win.endIndex; i += 1) {
							rowsHeight += layout.sizes[i];
						}
						const interveningGaps = Math.max(0, win.endIndex - win.startIndex - 1) * layout.gap;
						assert.equal(
							win.topSpacerPx + rowsHeight + interveningGaps + win.bottomSpacerPx,
							layout.totalHeight,
							`${mode} (${label}) total height drifted at scrollTop=${scrollTop}, overscan=${overscan}`
						);
					}
				}
			};

			assertConstantHeight(layoutBefore, 'before prepend');

			// Anchor to the first visible row at scrollTop = 180, then prepend 25 older messages
			const prevScrollTop = 180;
			const anchorIdxBefore = initial.findIndex(
				(_, i) => layoutBefore.offsets[i] + layoutBefore.sizes[i] > prevScrollTop
			);
			assert.ok(anchorIdxBefore >= 0);
			const anchorId = initial[anchorIdxBefore].id;
			const prevAnchorViewportTop = layoutBefore.offsets[anchorIdxBefore] - prevScrollTop;

			const older = Array.from({ length: 25 }, (_, i) => ({
				id: `msg-${i}`,
				height: 40 + (i % 4) * 32
			}));
			for (const row of older) {
				tracker.setSize(row.id, row.height);
			}
			const combined = [...older, ...initial];
			const layoutAfter = tracker.buildLayout(
				combined,
				(r) => r.id,
				() => 68,
				gap
			);

			const anchorIdxAfter = combined.findIndex((r) => r.id === anchorId);
			const heightDelta =
				layoutAfter.offsets[anchorIdxAfter] - layoutBefore.offsets[anchorIdxBefore];
			const nextScrollTop = prevScrollTop + heightDelta;
			const nextAnchorViewportTop = layoutAfter.offsets[anchorIdxAfter] - nextScrollTop;

			assert.equal(
				nextAnchorViewportTop,
				prevAnchorViewportTop,
				`${mode}: anchor row viewport offset must be preserved after prepend`
			);
			assertConstantHeight(layoutAfter, 'after prepend');
		}
	});
});

describe('Decoupled typing and drafts stores + pre-sorted conversations', () => {
	it('decouples typingByConversation/typingFor from message list mutations', () => {
		messages.reset();
		let messageNotifications = 0;
		let typingMapNotifications = 0;
		let room1TypingNotifications = 0;
		let room2TypingNotifications = 0;

		const unsubMsg = messages.subscribe(() => {
			messageNotifications += 1;
		});
		const unsubTyping = typingByConversation.subscribe(() => {
			typingMapNotifications += 1;
		});
		const unsubRoom1 = typingFor('room-1').subscribe(() => {
			room1TypingNotifications += 1;
		});
		const unsubRoom2 = typingFor('room-2').subscribe(() => {
			room2TypingNotifications += 1;
		});

		// Reset counts after initial subscribe emissions
		messageNotifications = 0;
		typingMapNotifications = 0;
		room1TypingNotifications = 0;
		room2TypingNotifications = 0;

		// Incoming message must NOT notify typing subscribers
		messages.setConversationMessages('room-1', [makeMessage('m-1', 1, 'room-1')], false);
		assert.equal(messageNotifications, 1);
		assert.equal(typingMapNotifications, 0);
		assert.equal(room1TypingNotifications, 0);
		assert.equal(room2TypingNotifications, 0);

		// Typing event in room-1 must NOT notify messages store or room-2
		messageNotifications = 0;
		messages.applyTyping({
			conversationId: 'room-1',
			senderDid: 'did:plc:bob0002#dev1',
			isTyping: true
		});
		assert.equal(messageNotifications, 0, 'typing event must not notify messages store');
		assert.equal(typingMapNotifications, 1);
		assert.equal(room1TypingNotifications, 1);
		assert.equal(room2TypingNotifications, 0, 'unrelated room must not be notified');
		assert.deepEqual(get(typingFor('room-1')), ['did:plc:bob0002']);

		unsubMsg();
		unsubTyping();
		unsubRoom1();
		unsubRoom2();
	});

	it('notifies only the active conversation row on drafts.setDraft without unrelated fan-out', () => {
		drafts.reset();
		drafts.setActiveDid('did:plc:alice0001');

		let room1Updates = 0;
		let room2Updates = 0;
		const unsub1 = drafts.draftFor('room-1').subscribe(() => {
			room1Updates += 1;
		});
		const unsub2 = drafts.draftFor('room-2').subscribe(() => {
			room2Updates += 1;
		});
		room1Updates = 0;
		room2Updates = 0;

		drafts.setDraft('room-1', 'h');
		drafts.setDraft('room-1', 'he');
		drafts.setDraft('room-1', 'hel');

		assert.equal(room1Updates, 3);
		assert.equal(room2Updates, 0, 'unrelated conversation must not receive draft updates');
		assert.equal(drafts.getDraft('room-1'), 'hel');
		assert.equal(get(drafts).get('room-1'), 'hel');

		unsub1();
		unsub2();
		drafts.reset();
	});

	it('keeps conversations pre-sorted by recency with cached timestamp parsing', () => {
		conversations.reset();
		conversations.setItems([
			makeConversation('c-old', '2026-12-01T10:00:00Z'),
			makeConversation('c-new', '2026-12-03T10:00:00Z'),
			makeConversation('c-mid', '2026-12-02T10:00:00Z')
		]);

		assert.deepEqual(
			get(conversations).items.map((c) => c.id),
			['c-new', 'c-mid', 'c-old']
		);

		conversations.applyMessageActivity('c-old', {
			text: 'Latest ping',
			timestamp: '2026-12-04T10:00:00Z',
			isOwn: false
		});

		assert.deepEqual(
			get(conversations).items.map((c) => c.id),
			['c-old', 'c-new', 'c-mid']
		);
		assert.equal(
			parseConversationTimeMs('2026-12-04T10:00:00Z'),
			Date.parse('2026-12-04T10:00:00Z')
		);
		conversations.reset();
	});
});

describe('Lazy useRovingMenu on closed popovers', () => {
	it('defers querySelectorAll until a popover opens via toggle event', () => {
		let queryCount = 0;
		const listeners = new Map<string, Array<(event: Event) => void>>();
		const attrs = new Map<string, string>([['popover', 'auto']]);
		const fakeItems = [
			{
				tabIndex: 0,
				hidden: false,
				hasAttribute: () => false,
				getAttribute: () => null,
				setAttribute: () => {},
				focus: () => {}
			},
			{
				tabIndex: 0,
				hidden: false,
				hasAttribute: () => false,
				getAttribute: () => null,
				setAttribute: () => {},
				focus: () => {}
			}
		];

		const fakePopoverNode = {
			id: '',
			hasAttribute: (name: string) => attrs.has(name),
			getAttribute: (name: string) => attrs.get(name) ?? null,
			setAttribute: (name: string, value: string) => {
				attrs.set(name, value);
			},
			matches: (sel: string) => sel === ':popover-open' && isOpen,
			querySelectorAll: () => {
				queryCount += 1;
				return fakeItems;
			},
			addEventListener: (type: string, fn: (event: Event) => void) => {
				const list = listeners.get(type) ?? [];
				list.push(fn);
				listeners.set(type, list);
			},
			removeEventListener: (type: string, fn: (event: Event) => void) => {
				const list = listeners.get(type);
				if (!list) return;
				const idx = list.indexOf(fn);
				if (idx >= 0) list.splice(idx, 1);
			}
		};

		let isOpen = false;
		const action = useRovingMenu(fakePopoverNode as unknown as HTMLElement, {
			role: 'menu',
			orientation: 'vertical',
			deferUntilOpen: true
		});

		assert.equal(queryCount, 0, 'closed popover must not run querySelectorAll on mount');
		action.update({ role: 'menu', orientation: 'horizontal', deferUntilOpen: true });
		assert.equal(queryCount, 0, 'closed popover must not run querySelectorAll on update');

		// Simulate popover opening
		isOpen = true;
		for (const fn of listeners.get('toggle') ?? []) {
			fn({ newState: 'open' } as unknown as Event);
		}
		assert.ok(queryCount > 0, 'opening popover must run sync on open');
		assert.equal(fakeItems[0].tabIndex, 0);
		assert.equal(fakeItems[1].tabIndex, -1);

		action.destroy();
	});
});
