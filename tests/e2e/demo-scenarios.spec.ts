import { expect, test, type Page } from '@playwright/test';

/**
 * All 31 offline `?demo=` scenarios documented in `src/lib/dev/demo-harness.ts`.
 */
const DEMO_SCENARIOS = [
	'inbox',
	'dm',
	'empty',
	'auth',
	'auth-error',
	'oauth-waiting',
	'quarantine',
	'members',
	'inspector',
	'dm-inspector',
	'search',
	'new-group',
	'settings',
	'tab-blocked',
	'init-error',
	'reconnecting',
	'offline',
	'reauth',
	'welcome',
	'welcome-restore',
	'welcome-blocked',
	'welcome-scopes',
	'welcome-protect',
	'welcome-done',
	'workspaces',
	'workspaces-create',
	'workspaces-enable',
	'workspaces-announcements',
	'workspaces-group-session',
	'workspaces-unverified',
	'workspaces-switcher'
] as const;

const WELCOME_SCENARIOS = new Set<string>([
	'welcome',
	'welcome-restore',
	'welcome-blocked',
	'welcome-scopes',
	'welcome-protect',
	'welcome-done'
]);

async function blockExternalRequests(page: Page): Promise<string[]> {
	const blockedUrls: string[] = [];
	await page.route('**/*', (route) => {
		const url = route.request().url();
		if (
			url.startsWith('http://localhost:') ||
			url.startsWith('http://127.0.0.1:') ||
			url.startsWith('data:') ||
			url.startsWith('blob:')
		) {
			return route.continue();
		}
		blockedUrls.push(url);
		return route.abort('blockedbyclient');
	});
	return blockedUrls;
}

test.describe('Demo harness scenarios (31 offline scenarios)', () => {
	test('scenario list covers all 31 documented scenarios', () => {
		expect(DEMO_SCENARIOS).toHaveLength(31);
	});

	for (const scenario of DEMO_SCENARIOS) {
		test(`renders ?demo=${scenario} with zero page or console errors`, async ({ page }) => {
			const pageErrors: string[] = [];
			const consoleErrors: string[] = [];

			page.on('pageerror', (err) => {
				pageErrors.push(err.stack || err.message);
			});
			page.on('console', (msg) => {
				if (msg.type() === 'error') {
					consoleErrors.push(msg.text());
				}
			});

			const blockedExternalUrls = await blockExternalRequests(page);

			await page.goto(`/?demo=${scenario}`, { waitUntil: 'domcontentloaded' });

			// Wait for demo harness boot marker set in src/routes/+layout.svelte
			await page.waitForFunction(
				() => document.documentElement.dataset.catmosDemo === 'true',
				null,
				{ timeout: 15_000 }
			);

			if (WELCOME_SCENARIOS.has(scenario)) {
				await expect(page).toHaveURL(/\/welcome/);
				await page.waitForFunction(
					() => document.documentElement.dataset.catmosWelcomeDemo === 'true',
					null,
					{ timeout: 10_000 }
				);
			}

			// Verify primary landmark or dialog is rendered and non-empty
			await expect(page.locator('#main-thread')).toBeVisible();
			const bodyText = await page.locator('body').innerText();
			expect(bodyText.trim().length).toBeGreaterThan(0);

			// Scenario-specific smoke assertions for open dialogs / states
			if (scenario === 'settings' || scenario === 'search' || scenario === 'new-group') {
				await expect(page.locator('dialog[open]').first()).toBeVisible();
			} else if (
				scenario === 'members' ||
				scenario === 'inspector' ||
				scenario === 'dm-inspector'
			) {
				await expect(page.locator('aside.inspector')).toBeVisible();
			} else if (scenario === 'init-error') {
				await expect(
					page.getByRole('heading', { name: /Could not start Catbird Chat/i })
				).toBeVisible();
			} else if (scenario === 'tab-blocked') {
				await expect(page.locator('#main-thread')).toContainText(/another tab|open/i);
			} else if (scenario.startsWith('workspaces')) {
				await expect(page.getByTestId('channel-sidebar')).toBeVisible();
				if (scenario === 'workspaces') {
					await expect(page.locator('aside.inspector')).toBeVisible();
				}
				// A store/effect feedback loop starves timers without throwing, so prove the page
				// still turns its event loop after the channel state has loaded.
				await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 250)));
			}

			expect(blockedExternalUrls, `Unexpected external network calls in ?demo=${scenario}`).toEqual(
				[]
			);
			expect(pageErrors, `Uncaught pageerror in ?demo=${scenario}`).toEqual([]);
			expect(consoleErrors, `Console error in ?demo=${scenario}`).toEqual([]);
		});
	}
});
