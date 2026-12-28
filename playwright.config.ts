import { defineConfig, devices } from '@playwright/test';

const isProdPreview = process.env.CATMOS_E2E_MODE === 'prod-preview';

export default defineConfig({
	testDir: './tests/e2e',
	fullyParallel: true,
	forbidOnly: Boolean(process.env.CI),
	retries: process.env.CI ? 1 : 0,
	workers: process.env.CI ? 2 : undefined,
	reporter: [['list'], ['html', { open: 'never' }]],
	use: {
		baseURL: isProdPreview ? 'http://localhost:4173' : 'http://localhost:1420',
		trace: 'on-first-retry',
		screenshot: 'only-on-failure'
	},
	projects: isProdPreview
		? [
				{
					name: 'prod-preview',
					testMatch: /prod-preview\.spec\.ts/,
					use: { ...devices['Desktop Chrome'] }
				}
			]
		: [
				{
					name: 'chromium',
					testIgnore: /prod-preview\.spec\.ts/,
					use: { ...devices['Desktop Chrome'] }
				}
			],
	webServer: isProdPreview
		? {
				command: 'npm run preview -- --port 4173 --strictPort',
				url: 'http://localhost:4173',
				reuseExistingServer: !process.env.CI,
				timeout: 120_000
			}
		: {
				command: 'npm run dev',
				url: 'http://localhost:1420',
				reuseExistingServer: !process.env.CI,
				timeout: 120_000
			}
});
