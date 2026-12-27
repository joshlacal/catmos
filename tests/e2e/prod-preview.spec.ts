import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';
import { CATMOS_SVELTEKIT_CSP_DIRECTIVES } from '../../src/lib/csp.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../..');

function parseCspDirectives(rawCsp: string): Map<string, string[]> {
	const directives = new Map<string, string[]>();
	for (const part of rawCsp.split(';')) {
		const trimmed = part.trim();
		if (!trimmed) continue;
		const [name, ...values] = trimmed.split(/\s+/);
		directives.set(name.toLowerCase(), values);
	}
	return directives;
}

test.describe('Production preview smoke test (vite preview over build/)', () => {
	test('hydrates cleanly with zero CSP violations, zero page errors, and registers service worker', async ({
		page
	}) => {
		const pageErrors: string[] = [];
		const consoleErrors: string[] = [];
		const cspViolations: Array<{
			violatedDirective: string;
			effectiveDirective: string;
			blockedURI: string;
		}> = [];

		await page.addInitScript(() => {
			(window as unknown as Record<string, unknown>).__catmosCspViolations = [];
			document.addEventListener('securitypolicyviolation', (event) => {
				const list = (window as unknown as Record<string, unknown[]>).__catmosCspViolations;
				list.push({
					violatedDirective: event.violatedDirective,
					effectiveDirective: event.effectiveDirective,
					blockedURI: event.blockedURI
				});
			});
		});

		page.on('pageerror', (err) => {
			pageErrors.push(err.stack || err.message);
		});
		page.on('console', (msg) => {
			if (msg.type() === 'error') {
				consoleErrors.push(msg.text());
			}
		});

		// Block external network requests to keep production preview smoke offline-safe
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

		const response = await page.goto('/', { waitUntil: 'load' });
		expect(response?.status()).toBe(200);

		// 1. Verify SvelteKit client hydration mounted the layout and applied preferences
		await expect(page.locator('a.skip-link')).toBeAttached();
		await expect(page.locator('#main-thread')).toBeVisible({ timeout: 15_000 });
		await page.waitForFunction(
			() => Boolean(document.documentElement.dataset.theme),
			null,
			{ timeout: 10_000 }
		);

		// 2. Verify compiled <meta http-equiv="content-security-policy"> matches src/lib/csp.ts
		const metaCsp = await page
			.locator('meta[http-equiv="content-security-policy"]')
			.first()
			.getAttribute('content');
		expect(metaCsp, 'Expected SvelteKit hashed CSP <meta> tag in production build').toBeTruthy();

		const parsed = parseCspDirectives(metaCsp!);
		const scriptSrc = parsed.get('script-src') ?? [];
		expect(scriptSrc).toContain("'self'");
		expect(scriptSrc).toContain("'wasm-unsafe-eval'");
		expect(scriptSrc.some((token) => /^'sha256-[A-Za-z0-9+/=]+'$/.test(token))).toBe(true);
		expect(scriptSrc).not.toContain("'unsafe-inline'");
		expect(scriptSrc).not.toContain("'unsafe-eval'");

		// Verify core directives from CATMOS_SVELTEKIT_CSP_DIRECTIVES are present
		for (const directive of [
			'default-src',
			'style-src',
			'img-src',
			'media-src',
			'font-src',
			'manifest-src',
			'worker-src',
			'connect-src',
			'object-src',
			'base-uri',
			'form-action'
		] as const) {
			const expectedTokens = CATMOS_SVELTEKIT_CSP_DIRECTIVES[directive];
			const actualTokens = parsed.get(directive) ?? [];
			expect(actualTokens.length, `Missing CSP directive ${directive}`).toBeGreaterThan(0);
			for (const token of expectedTokens as readonly string[]) {
				const formatted =
					token === 'self' || token === 'none' || token === 'unsafe-inline' || token === 'wasm-unsafe-eval'
						? `'${token}'`
						: token;
				expect(actualTokens, `Directive ${directive} missing ${formatted}`).toContain(formatted);
			}
		}

		// 3. Verify service worker registers and activates
		const swScriptUrl = await page.evaluate(async () => {
			if (!('serviceWorker' in navigator)) return null;
			const reg = await navigator.serviceWorker.ready;
			return reg.active?.scriptURL ?? reg.installing?.scriptURL ?? reg.waiting?.scriptURL ?? null;
		});
		expect(swScriptUrl).toMatch(/\/service-worker\.js$/);

		// 4. Verify zero runtime CSP violations, page errors, and console errors
		const recordedViolations = await page.evaluate(
			() =>
				(window as unknown as Record<string, typeof cspViolations>).__catmosCspViolations ?? []
		);
		expect(recordedViolations, 'Runtime CSP violations detected').toEqual([]);
		expect(pageErrors, 'Uncaught pageerror in production preview').toEqual([]);
		expect(consoleErrors, 'Console error in production preview').toEqual([]);
	});

	test('verifies static/_headers edge CSP and security headers in build output', () => {
		const staticHeadersPath = path.join(REPO_ROOT, 'static/_headers');
		const buildHeadersPath = path.join(REPO_ROOT, 'build/_headers');

		const staticHeaders = fs.readFileSync(staticHeadersPath, 'utf8');
		expect(fs.existsSync(buildHeadersPath), 'Expected build/_headers in static build output').toBe(true);
		const buildHeaders = fs.readFileSync(buildHeadersPath, 'utf8');
		expect(buildHeaders).toBe(staticHeaders);

		expect(buildHeaders).toContain(
			"Content-Security-Policy: frame-ancestors 'none'; object-src 'none'; base-uri 'self'; form-action 'self'"
		);
		expect(buildHeaders).toContain('X-Frame-Options: DENY');
		expect(buildHeaders).toContain('X-Content-Type-Options: nosniff');
		expect(buildHeaders).toContain('Referrer-Policy: no-referrer');
		expect(buildHeaders).toContain('Cross-Origin-Opener-Policy: same-origin');
	});

	test('does not activate DEV demo harness in production preview', async ({ page }) => {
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

		await page.goto('/?demo=inbox', { waitUntil: 'load' });
		await expect(page.locator('#main-thread')).toBeVisible({ timeout: 15_000 });

		const isDemoAttrSet = await page.evaluate(
			() => document.documentElement.dataset.catmosDemo === 'true'
		);
		expect(isDemoAttrSet).toBe(false);
	});
});
