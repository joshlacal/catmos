import assert from 'node:assert/strict';
import { it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import { resolveWorkspaceAdmissionTarget } from '../src/lib/workspaces.ts';

it('preserves admission provider selection without bundling the local gateway fixture', async (t) => {
	const overrides = {
		VITE_CATMOS_ADMISSION_ENDPOINT: 'https://admission.example/',
		VITE_CATMOS_ADMISSION_DID: 'did:web:gateway.example#local'
	};
	const fixture = {
		VITE_LOCAL_REQUEST_FIXTURE_ORIGIN: 'https://gateway-case.request-fixture.catbird.blue',
		VITE_LOCAL_REQUEST_FIXTURE_RUN_ID: '33333333-3333-4333-8333-333333333333'
	};
	const fallback = {
		CATMOS_ADMISSION_ENDPOINT: 'https://fallback.example',
		CATMOS_ADMISSION_DID: 'did:web:fallback.example'
	};
	for (const [key, value] of Object.entries({ ...overrides, ...fixture, ...fallback })) {
		const original = process.env[key];
		t.after(() => {
			if (original === undefined) delete process.env[key];
			else process.env[key] = original;
		});
		process.env[key] = value;
	}

	const result = await build({
		configFile: false,
		envDir: false,
		mode: 'production',
		logLevel: 'silent',
		build: {
			write: false,
			lib: {
				entry: fileURLToPath(new URL('../src/lib/workspaces.ts', import.meta.url)),
				formats: ['es']
			}
		}
	});
	const chunks = (Array.isArray(result) ? result : [result])
		.flatMap((bundle) => ('output' in bundle ? bundle.output : []))
		.flatMap((asset) => (asset.type === 'chunk' ? [asset.code] : []));
	assert.equal(chunks.length, 1);
	const [code] = chunks;

	// Run the compiled resolver without the original Vite variables. The browser
	// must keep its build-time provider even if a different Node fallback exists.
	for (const key of Object.keys(overrides)) delete process.env[key];
	const bundle = (await import(
		`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`
	)) as typeof import('../src/lib/workspaces.ts');
	const provider = {
		endpoint: 'https://admission.example',
		serviceDid: 'did:web:gateway.example',
		audience: 'did:web:gateway.example#local'
	};
	assert.deepEqual(bundle.resolveWorkspaceAdmissionTarget(), provider);
	assert.deepEqual(
		bundle.resolveWorkspaceAdmissionTarget({
			endpoint: ' https://other.example/ ',
			did: ' did:web:other.example '
		}),
		{
			endpoint: 'https://other.example',
			serviceDid: 'did:web:other.example',
			audience: 'did:web:other.example#atproto_gateway'
		}
	);
	assert.throws(
		() => bundle.resolveWorkspaceAdmissionTarget({ endpoint: 'not a URL' }),
		/endpoint/
	);
	assert.throws(() => bundle.resolveWorkspaceAdmissionTarget({ did: 'not a DID' }), /DID/);

	Object.assign(process.env, overrides);
	assert.deepEqual(resolveWorkspaceAdmissionTarget(), {
		endpoint: fallback.CATMOS_ADMISSION_ENDPOINT,
		serviceDid: fallback.CATMOS_ADMISSION_DID,
		audience: 'did:web:fallback.example#atproto_gateway'
	});
	for (const key of Object.keys(fallback)) delete process.env[key];
	assert.deepEqual(resolveWorkspaceAdmissionTarget(), provider);

	for (const [key, value] of Object.entries(overrides)) {
		assert.ok(code.includes(value), `Missing ${key} override`);
	}
	for (const [key, value] of Object.entries(fixture)) {
		assert.ok(!code.includes(key) && !code.includes(value), `Unexpected ${key} in bundle`);
	}
});
