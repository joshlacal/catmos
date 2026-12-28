import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import { describeChatError } from '#lib/chat-errors.ts';
import { createDemoDataset, createDemoWorkerFactory, DEMO_CONVO_IDS } from '#lib/dev/fixtures.ts';
import {
	canDemoteMember,
	canPromoteMember,
	executeLeaveWithHandoff,
	getLeaveHandoffState,
	isActiveAdmin,
	isPendingMember
} from '#lib/role-handoff.ts';
import type { GroupMember } from '#lib/tauri.ts';

const ALICE = 'did:plc:alice0001';
const MAYA = 'did:plc:maya0002';
const PRIYA = 'did:plc:priya0004';
const PENDING_CAROL = 'did:plc:carol0008';

describe('role transition gating and guided leave handoff helpers', () => {
	it('hides promote/demote for pending members and blocks demoting the last active admin', () => {
		const members: GroupMember[] = [
			{ did: ALICE, handle: 'alice.bsky.social', role: 'admin', status: 'active' },
			{ did: MAYA, handle: 'maya.catbird.blue', role: 'member', status: 'active' },
			{ did: PENDING_CAROL, handle: 'carol.bsky.social', role: 'member', status: 'pending' }
		];

		assert.equal(isPendingMember(members[2]), true);
		assert.equal(isActiveAdmin(members[0]), true);
		assert.equal(canPromoteMember(members, members[1], ALICE), true);
		assert.equal(canPromoteMember(members, members[2], ALICE), false);

		// Sole active admin cannot be demoted locally.
		const soleDemote = canDemoteMember(members, members[0], ALICE);
		assert.equal(soleDemote.allowed, false);
		assert.match(soleDemote.reason ?? '', /at least one active admin/i);

		// Once a second active admin exists, demotion is allowed.
		const twoAdmins: GroupMember[] = [members[0], { ...members[1], role: 'admin' }, members[2]];
		assert.equal(canDemoteMember(twoAdmins, twoAdmins[1], ALICE).allowed, true);
		assert.equal(canDemoteMember(twoAdmins, twoAdmins[2], ALICE).allowed, false);
	});

	it('identifies when a sole active admin needs a successor before leaving', () => {
		const soleAdminGroup: GroupMember[] = [
			{ did: ALICE, handle: 'alice.bsky.social', role: 'admin', status: 'active' },
			{ did: MAYA, handle: 'maya.catbird.blue', role: 'member', status: 'active' },
			{ did: PENDING_CAROL, handle: 'carol.bsky.social', role: 'member', status: 'pending' }
		];

		const state = getLeaveHandoffState({
			isGroup: true,
			members: soleAdminGroup,
			viewerDid: ALICE
		});
		assert.equal(state.needsHandoff, true);
		assert.equal(state.hasOnlyPendingOthers, false);
		assert.equal(state.isSoleMember, false);
		assert.deepEqual(
			state.eligibleSuccessors.map((m) => m.did),
			[MAYA]
		);

		// When all other members are pending, no eligible successor exists yet.
		const onlyPendingOthers = getLeaveHandoffState({
			isGroup: true,
			members: [soleAdminGroup[0], soleAdminGroup[2]],
			viewerDid: ALICE
		});
		assert.equal(onlyPendingOthers.needsHandoff, true);
		assert.equal(onlyPendingOthers.hasOnlyPendingOthers, true);
		assert.deepEqual(onlyPendingOthers.eligibleSuccessors, []);

		// Co-admin does not need handoff.
		const coAdminState = getLeaveHandoffState({
			isGroup: true,
			members: [soleAdminGroup[0], { ...soleAdminGroup[1], role: 'admin' }],
			viewerDid: ALICE
		});
		assert.equal(coAdminState.needsHandoff, false);

		// Sole remaining member can leave directly.
		const soleMemberState = getLeaveHandoffState({
			isGroup: true,
			members: [soleAdminGroup[0]],
			viewerDid: ALICE
		});
		assert.equal(soleMemberState.needsHandoff, false);
		assert.equal(soleMemberState.isSoleMember, true);

		// Direct messages never require admin handoff.
		const dmState = getLeaveHandoffState({
			isGroup: false,
			members: [soleAdminGroup[0], soleAdminGroup[1]],
			viewerDid: ALICE
		});
		assert.equal(dmState.needsHandoff, false);
	});

	it('promotes the chosen successor before leaving and supports retry without repeating promotion on partial failure', async () => {
		const calls: string[] = [];
		let failLeaveOnce = true;

		const firstAttempt = await executeLeaveWithHandoff({
			conversationId: 'convo-design',
			successorDid: MAYA,
			promote: async (_cid, targetDid) => {
				calls.push(`promote:${targetDid}`);
			},
			leave: async (cid) => {
				calls.push(`leave:${cid}`);
				if (failLeaveOnce) {
					failLeaveOnce = false;
					throw new Error('network timeout');
				}
			},
			onPromoted: async (targetDid) => {
				calls.push(`refresh:${targetDid}`);
			}
		});

		assert.equal(firstAttempt.status, 'leave_failed_after_promote');
		if (firstAttempt.status === 'leave_failed_after_promote') {
			assert.equal(firstAttempt.promotedDid, MAYA);
		}
		assert.deepEqual(calls, [`promote:${MAYA}`, 'leave:convo-design', `refresh:${MAYA}`]);

		// Retrying with alreadyPromotedDid skips promoteMember and calls leave directly.
		const retryAttempt = await executeLeaveWithHandoff({
			conversationId: 'convo-design',
			successorDid: null,
			alreadyPromotedDid: MAYA,
			promote: async () => {
				calls.push('promote:should-not-run');
			},
			leave: async (cid) => {
				calls.push(`leave-retry:${cid}`);
			}
		});

		assert.deepEqual(retryAttempt, { status: 'left', promotedDid: MAYA });
		assert.deepEqual(calls, [
			`promote:${MAYA}`,
			'leave:convo-design',
			`refresh:${MAYA}`,
			'leave-retry:convo-design'
		]);
	});

	it('stops before leaving if promoting the successor fails', async () => {
		const calls: string[] = [];
		const outcome = await executeLeaveWithHandoff({
			conversationId: 'convo-design',
			successorDid: PRIYA,
			promote: async () => {
				calls.push('promote');
				throw new Error('PendingParticipantRoleChangeForbidden');
			},
			leave: async () => {
				calls.push('leave');
			}
		});

		assert.equal(outcome.status, 'promote_failed');
		assert.deepEqual(calls, ['promote']);
	});
});

describe('demo fixture worker role transitions and sole-admin leave guard', () => {
	it('enforces sole-admin leave, pending promotion, and last-admin demotion guards', async () => {
		const dataset = createDemoDataset();
		const { worker } = createDemoWorkerFactory(dataset)();

		// Design Review has Alice as sole active admin with Maya, Priya, Devon.
		await assert.rejects(
			() => worker.leaveConversation(DEMO_CONVO_IDS.design),
			/LastAdminCannotLeave/
		);

		// Add a pending member and ensure promoting them is rejected.
		const designMembers = dataset.membersByConvo.get(DEMO_CONVO_IDS.design) ?? [];
		designMembers.push({
			did: PENDING_CAROL,
			handle: 'carol.bsky.social',
			role: 'member',
			status: 'pending'
		});
		await assert.rejects(
			() => worker.promoteMember(DEMO_CONVO_IDS.design, PENDING_CAROL),
			/PendingParticipantRoleChangeForbidden/
		);

		// Demoting Alice while sole admin is rejected.
		await assert.rejects(
			() => worker.demoteMember(DEMO_CONVO_IDS.design, ALICE),
			/LastAdminRequired/
		);

		// Promoting active member Maya succeeds, then Alice can leave.
		await worker.promoteMember(DEMO_CONVO_IDS.design, MAYA);
		const updatedMembers = await worker.getMembers(DEMO_CONVO_IDS.design);
		assert.equal(updatedMembers.find((m) => m.did === MAYA)?.role, 'admin');

		await worker.leaveConversation(DEMO_CONVO_IDS.design);
		const remainingConvos = await worker.listConversations();
		assert.equal(
			remainingConvos.some((c) => c.id === DEMO_CONVO_IDS.design),
			false
		);
	});
});

describe('role transition error copy and cross-surface wiring', () => {
	it('formats policy role transition error codes into actionable user messages', () => {
		assert.equal(describeChatError('LastAdminRequired').code, 'LastAdminRequired');
		assert.match(describeChatError('LastAdminRequired').message, /at least one active admin/i);

		assert.equal(
			describeChatError('PendingParticipantRoleChangeForbidden').code,
			'PendingParticipantRoleChangeForbidden'
		);
		assert.match(
			describeChatError('PendingParticipantRoleChangeForbidden').message,
			/pending members/i
		);

		assert.equal(describeChatError('StaleCoordinates').code, 'StaleCoordinates');
	});

	it('wires promoteMember/demoteMember through WasmMlsClient on web and Tauri commands on desktop', () => {
		const workerSrc = readFileSync(new URL('../src/lib/mls-worker.ts', import.meta.url), 'utf8');
		assert.match(workerSrc, /client\.promoteMember\(convoId, did\)/);
		assert.match(workerSrc, /client\.demoteMember\(convoId, did\)/);

		const commandsSrc = readFileSync(
			new URL('../src-tauri/src/commands.rs', import.meta.url),
			'utf8'
		);
		assert.match(commandsSrc, /mgr\.promote_member\(&did, &conversation_id, &target_did\)/);
		assert.match(commandsSrc, /mgr\.demote_member\(&did, &conversation_id, &target_did\)/);

		const mlsSrc = readFileSync(new URL('../src-tauri/src/mls.rs', import.meta.url), 'utf8');
		assert.match(mlsSrc, /blue\.catbird\.chat\.defs#policyTransitionBody/);
		assert.match(mlsSrc, /CATBIRD-CHAT-POLICY\\0/);
		assert.match(mlsSrc, /blue\.catbird\.chat\.defs#changeParticipantRole/);
	});
});
