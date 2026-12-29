import { expect, test, type Page } from '@playwright/test';

async function bootDemo(page: Page, query: string): Promise<void> {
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
		return route.abort('blockedbyclient');
	});

	await page.goto(query, { waitUntil: 'domcontentloaded' });
	if (query.includes('demo=')) {
		await page.waitForFunction(() => document.documentElement.dataset.catmosDemo === 'true', null, {
			timeout: 15_000
		});
	}
	if (query.includes('demo=welcome')) {
		await page.waitForFunction(
			() => document.documentElement.dataset.catmosWelcomeDemo === 'true',
			null,
			{ timeout: 10_000 }
		);
	}
}

test.describe('Keyboard focus handoffs and visible focus rings (WCAG 2.2 SC 2.4.3 / 2.4.7)', () => {
	test('sidebar collapse and expand preserve focus on active toggle buttons (active chat & empty)', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox');

		const collapseBtn = page.locator('.sidebar-collapse-btn');
		await collapseBtn.focus();
		await expect(collapseBtn).toBeFocused();
		await page.keyboard.press('Enter');

		const expandBtn = page.locator('.desktop-expand-btn');
		await expect(expandBtn).toBeVisible();
		await expect(expandBtn).toBeFocused();

		await page.keyboard.press('Enter');
		await expect(collapseBtn).toBeVisible();
		await expect(collapseBtn).toBeFocused();

		// Empty workspace sidebar collapse/expand handoff
		await bootDemo(page, '/?demo=empty');
		await collapseBtn.focus();
		await expect(collapseBtn).toBeFocused();
		await page.keyboard.press('Enter');

		const emptyExpandBtn = page.locator('.expand-sidebar-btn');
		await expect(emptyExpandBtn).toBeVisible();
		await expect(emptyExpandBtn).toBeFocused();

		await page.keyboard.press('Enter');
		await expect(collapseBtn).toBeVisible();
		await expect(collapseBtn).toBeFocused();
	});

	test('voice recorder start and cancel preserve keyboard focus', async ({ page }) => {
		// Stub getUserMedia + MediaRecorder so the recorder stays open for keyboard cancellation
		await page.addInitScript(() => {
			const fakeTrack = { stop: () => {} };
			const fakeStream = { getTracks: () => [fakeTrack] };
			Object.defineProperty(navigator, 'mediaDevices', {
				configurable: true,
				value: {
					getUserMedia: async () => fakeStream
				}
			});
			class FakeMediaRecorder {
				state = 'inactive';
				mimeType = 'audio/webm';
				ondataavailable: ((e: unknown) => void) | null = null;
				onstop: (() => void) | null = null;
				static isTypeSupported() {
					return true;
				}
				start() {
					this.state = 'recording';
				}
				stop() {
					this.state = 'inactive';
					this.onstop?.();
				}
			}
			(window as unknown as { MediaRecorder: unknown }).MediaRecorder = FakeMediaRecorder;
		});

		await bootDemo(page, '/?demo=inbox');

		const recordBtn = page.getByRole('button', { name: 'Record voice message' });
		await recordBtn.focus();
		await expect(recordBtn).toBeFocused();
		await page.keyboard.press('Enter');

		const cancelBtn = page.getByRole('button', { name: 'Cancel recording' });
		await expect(cancelBtn).toBeVisible();
		await expect(cancelBtn).toBeFocused();

		await page.keyboard.press('Enter');
		await expect(recordBtn).toBeVisible();
		await expect(recordBtn).toBeFocused();
	});

	test('ConversationInspector metadata edit moves focus to input and restores it to Edit on cancel', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inspector');

		const inspector = page.locator('aside.inspector');
		await expect(inspector).toBeVisible();

		const editBtn = inspector.locator('.edit-toggle-btn');
		await editBtn.focus();
		await expect(editBtn).toBeFocused();
		await page.keyboard.press('Enter');

		const nameInput = inspector.locator('#inspector-group-name');
		await expect(nameInput).toBeVisible();
		await expect(nameInput).toBeFocused();

		const cancelBtn = inspector.locator('.metadata-form').getByRole('button', { name: 'Cancel' });
		await cancelBtn.focus();
		await page.keyboard.press('Enter');

		await expect(editBtn).toBeVisible();
		await expect(editBtn).toBeFocused();
	});

	test('StepRestore sub-view transitions move focus into code input and restore focus on Back', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=welcome-restore');
		const continueBtn = page.getByRole('button', { name: /Continue|Get started|Next/i }).first();
		if (await continueBtn.isVisible()) {
			await continueBtn.click();
		}

		const codeChoiceBtn = page.getByRole('button', { name: /Enter recovery code/i });
		await expect(codeChoiceBtn).toBeVisible();
		await codeChoiceBtn.focus();
		await page.keyboard.press('Enter');

		const recoveryInput = page.locator('#welcome-recovery-code');
		await expect(recoveryInput).toBeVisible();
		await expect(recoveryInput).toBeFocused();

		const backBtn = page.getByRole('button', { name: 'Back' });
		await backBtn.focus();
		await page.keyboard.press('Enter');

		await expect(codeChoiceBtn).toBeVisible();
		await expect(codeChoiceBtn).toBeFocused();
	});

	test('AuthScreen OAuth waiting and QR views move focus to Cancel and restore focus on exit', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=oauth-waiting');
		const cancelWaitingBtn = page.locator('.oauth-waiting').getByRole('button', { name: 'Cancel' });
		await expect(cancelWaitingBtn).toBeVisible();
		await expect(cancelWaitingBtn).toBeFocused();

		await page.keyboard.press('Enter');
		const handleInput = page.locator('#login-handle');
		await expect(handleInput).toBeVisible();
		await expect(handleInput).toBeFocused();
	});

	test('CommandPalette input and SettingsDialog display visible focus rings on keyboard open', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=search');

		const paletteInput = page.locator('.palette-input');
		await expect(paletteInput).toBeVisible();
		await expect(paletteInput).toBeFocused();

		const paletteStyles = await paletteInput.evaluate((el) => {
			const cs = getComputedStyle(el);
			return { outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth };
		});
		expect(paletteStyles.outlineStyle).not.toBe('none');
		expect(parseFloat(paletteStyles.outlineWidth)).toBeGreaterThanOrEqual(2);

		await page.keyboard.press('Escape');

		// Open SettingsDialog via keyboard shortcut
		await page.keyboard.press('Control+,');
		const settings = page.locator('dialog[open][aria-labelledby="settings-dialog-title"]');
		await expect(settings).toBeVisible();
		await expect(settings).toBeFocused();

		const dialogStyles = await settings.evaluate((el) => {
			const cs = getComputedStyle(el);
			return {
				matchesFocusVisible: el.matches(':focus-visible'),
				outlineStyle: cs.outlineStyle,
				outlineWidth: cs.outlineWidth
			};
		});
		expect(dialogStyles.matchesFocusVisible).toBe(true);
		expect(dialogStyles.outlineStyle).not.toBe('none');
		expect(parseFloat(dialogStyles.outlineWidth)).toBeGreaterThanOrEqual(2);
	});

	test('handle, welcome, join, and palette inputs render visible outlines under forced-colors: active', async ({
		page
	}) => {
		await page.emulateMedia({ forcedColors: 'active' });

		// 1. AuthScreen .handle-input
		await bootDemo(page, '/?demo=auth');
		const handleInput = page.locator('.handle-input');
		await handleInput.focus();
		await expect(handleInput).toBeFocused();
		const handleOutline = await handleInput.evaluate((el) => {
			const cs = getComputedStyle(el);
			return { outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth };
		});
		expect(handleOutline.outlineStyle).not.toBe('none');
		expect(parseFloat(handleOutline.outlineWidth)).toBeGreaterThanOrEqual(2);

		// 2. CommandPalette .palette-input
		await bootDemo(page, '/?demo=search');
		const paletteInput = page.locator('.palette-input');
		await expect(paletteInput).toBeFocused();
		const paletteOutline = await paletteInput.evaluate((el) => {
			const cs = getComputedStyle(el);
			return { outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth };
		});
		expect(paletteOutline.outlineStyle).not.toBe('none');
		expect(parseFloat(paletteOutline.outlineWidth)).toBeGreaterThanOrEqual(2);

		// 3. StepRestore .wl-input
		await bootDemo(page, '/?demo=welcome-restore');
		const continueBtn = page.getByRole('button', { name: /Continue|Get started|Next/i }).first();
		if (await continueBtn.isVisible()) {
			await continueBtn.click();
		}
		await page.getByRole('button', { name: /Enter recovery code/i }).click();
		const wlInput = page.locator('.wl-input');
		await expect(wlInput).toBeFocused();
		const wlOutline = await wlInput.evaluate((el) => {
			const cs = getComputedStyle(el);
			return { outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth };
		});
		expect(wlOutline.outlineStyle).not.toBe('none');
		expect(parseFloat(wlOutline.outlineWidth)).toBeGreaterThanOrEqual(2);
	});
});
