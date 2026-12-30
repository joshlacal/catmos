<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { signedInPageGate } from '#lib/auth-gate.ts';
	import { auth, authRestoreSettled } from '#lib/stores/auth.ts';
	import { chatEnrollment, type ChatEnrollment } from '#lib/stores/enrollment.ts';
	import {
		ensureChatEnrolled,
		isTauri,
		readBrowserAuth,
		refreshChatEnrollment
	} from '#lib/wasm.ts';
	import {
		detectPasskeyPrfCapability,
		REQUIRED_LABYRINTH_OAUTH_SCOPES
	} from '#lib/labyrinth-ui.ts';
	import { setLocalStateResetNotice, setWelcomeDone } from '#lib/onboarding.ts';
	import { plainBackupMessage } from '#lib/backup-actions.ts';
	import WelcomeShell from '#lib/components/welcome/WelcomeShell.svelte';
	import StepHello from '#lib/components/welcome/StepHello.svelte';
	import StepPeople from '#lib/components/welcome/StepPeople.svelte';
	import StepProtect from '#lib/components/welcome/StepProtect.svelte';
	import StepRestore from '#lib/components/welcome/StepRestore.svelte';
	import StepDone from '#lib/components/welcome/StepDone.svelte';
	import BlockedCard from '#lib/components/welcome/BlockedCard.svelte';
	import {
		computePlan,
		deepLinkPlan,
		hostFromMessage,
		isClassified,
		isBlockedState,
		nextStep,
		resolveStartStep,
		type WelcomeStep
	} from '#lib/components/welcome/welcome-flow.ts';

	const user = $derived($auth.user);
	const enrollment = $derived($chatEnrollment as ChatEnrollment);
	// A recovery code on screen stays on screen until it is saved, even if the state flips to an error.
	let protectCode = $state('');
	const blocked = $derived(isBlockedState(enrollment) && !protectCode);
	const classified = $derived(isClassified(enrollment));

	// The plan is frozen once the person leaves Hello, so steps do not shift under them
	// when the backup flips to "protected" or a restore finishes.
	let frozenPlan = $state<WelcomeStep[] | null>(null);
	const plan = $derived(frozenPlan ?? computePlan(enrollment));
	let step = $state<WelcomeStep>('hello');
	let passkeyOffered = $state(false);
	let capabilityChecked = $state(isTauri);
	let retryBusy = $state(false);
	let upgradeBusy = $state(false);
	let blockedError = $state('');
	let started = false;

	const displayName = $derived(user?.displayName?.trim() || user?.handle || 'there');
	const host = $derived(hostFromMessage(enrollment.message));

	function demoStep(): WelcomeStep | null {
		const v = document.documentElement.dataset.catmosWelcomeStep;
		return v ? (v as WelcomeStep) : null;
	}

	async function focusHeading() {
		await tick();
		document.querySelector<HTMLElement>('[data-step-heading]')?.focus();
	}

	function go(next: WelcomeStep) {
		step = next;
		void focusHeading();
	}

	function advance() {
		if (!frozenPlan) frozenPlan = [...plan];
		go(nextStep(frozenPlan, step));
	}

	// Freeze the plan from the enrollment as it stands when the person leaves Hello.
	function advanceFromHello() {
		if (!classified) return;
		frozenPlan = computePlan(enrollment);
		go(nextStep(frozenPlan, 'hello'));
	}

	async function finish() {
		if (user) {
			setWelcomeDone(user.did, true);
			setLocalStateResetNotice(user.did, false);
		}
		await goto('/');
	}

	async function signOut() {
		try {
			await auth.logout();
		} finally {
			await goto('/');
		}
	}

	async function resetAccount() {
		if (!user) return;
		await auth.deleteAccountData(user.did);
		await goto('/');
	}

	async function upgrade() {
		upgradeBusy = true;
		blockedError = '';
		try {
			await auth.upgradeScopes(
				enrollment.missingScopes?.length
					? enrollment.missingScopes
					: REQUIRED_LABYRINTH_OAUTH_SCOPES,
				'/welcome'
			);
		} catch (e) {
			blockedError = plainBackupMessage(e);
		} finally {
			upgradeBusy = false;
		}
	}

	async function retry() {
		blockedError = '';
		if (!user) return;
		retryBusy = true;
		try {
			if (enrollment.state === 'error' || enrollment.state === 'blocked_spaces') {
				// Not enrolled yet, so a status refresh would do nothing: run enrollment again.
				await ensureChatEnrolled(user.did, user.grantedScopes ?? []);
			} else {
				await refreshChatEnrollment(user.did);
			}
		} catch (e) {
			blockedError = plainBackupMessage(e);
		} finally {
			retryBusy = false;
		}
	}

	const gate = $derived(
		signedInPageGate({
			hasUser: Boolean(user),
			loading: $auth.loading,
			waitingForOAuth: $auth.waitingForOAuth,
			error: $auth.error,
			restoreSettled: $authRestoreSettled
		})
	);

	// Guard: a hard load of /welcome briefly has no user while the session restores.
	// Leave only when there is clearly no session to restore.
	let guardTimer: ReturnType<typeof setTimeout> | undefined;
	$effect(() => {
		clearTimeout(guardTimer);
		if (gate === 'signed_in' || gate === 'restoring') return;
		const demo = import.meta.env.DEV && new URLSearchParams(location.search).has('demo');
		const noSession = !isTauri && !readBrowserAuth()?.did;
		guardTimer = setTimeout(() => void goto('/'), demo ? 4000 : noSession ? 0 : 2500);
		return () => clearTimeout(guardTimer);
	});

	$effect(() => {
		if (started || !user) return;
		const link = new URLSearchParams(location.search).get('step');
		// A deep link needs the enrollment settled before it can say which steps apply.
		if (link && !classified) return;
		started = true;
		const requested = demoStep();
		const linked = deepLinkPlan(enrollment, link);
		if (requested) {
			frozenPlan = computePlan(enrollment);
			step = resolveStartStep(frozenPlan, requested);
		} else if (linked) {
			frozenPlan = linked;
			step = resolveStartStep(linked, link);
		}
		void focusHeading();
	});

	onMount(() => {
		if (!isTauri) {
			void detectPasskeyPrfCapability()
				.then((r) => {
					passkeyOffered = r.canRegisterPasskeyPrf;
				})
				.catch(() => {})
				.finally(() => {
					capabilityChecked = true;
				});
		}
	});
</script>

<svelte:head>
	<title>Welcome · Catbird Chat</title>
</svelte:head>

{#if user}
	{#if blocked}
		<WelcomeShell>
			<BlockedCard
				kind={enrollment.state as 'blocked_spaces' | 'blocked_scopes' | 'error'}
				{host}
				message={enrollment.message}
				busy={upgradeBusy || retryBusy}
				error={blockedError}
				onSignOut={signOut}
				onUpgrade={upgrade}
				onRetry={retry}
			/>
		</WelcomeShell>
	{:else}
		<WelcomeShell {plan} current={step}>
			{#if step === 'hello'}
				<StepHello
					name={displayName}
					busy={!classified}
					needsRestore={enrollment.state === 'needs_restore'}
					localStateWasReset={Boolean(enrollment.localStateWasReset)}
					onNext={advanceFromHello}
					onSignOut={signOut}
				/>
			{:else if step === 'people'}
				<StepPeople did={user.did} onNext={advance} />
			{:else if step === 'protect'}
				<StepProtect
					did={user.did}
					handle={user.handle}
					{displayName}
					{passkeyOffered}
					isDesktop={isTauri}
					{capabilityChecked}
					bind:code={protectCode}
					onNext={advance}
				/>
			{:else if step === 'restore'}
				<StepRestore
					did={user.did}
					{passkeyOffered}
					{capabilityChecked}
					approverAvailable={enrollment.approverAvailable ?? true}
					recoveryPresence={enrollment.recoveryPresence}
					onNext={advance}
					onSignOut={signOut}
					onResetAccount={resetAccount}
				/>
			{:else}
				<StepDone onStart={finish} />
			{/if}
		</WelcomeShell>
	{/if}
{:else}
	<WelcomeShell>
		<div class="wl-progress" role="status" aria-live="polite">
			<progress class="catmos-progress" aria-label="Loading"></progress>
			<span>Loading…</span>
		</div>
	</WelcomeShell>
{/if}
