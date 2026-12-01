import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
	isDocumentFallback,
	isUsableAsset,
	pathExtension,
} from '../src/service-worker/cache-policy.ts';

function response(ok: boolean, contentType: string | null) {
	return {
		ok,
		headers: {
			get: (name: string) => (name.toLowerCase() === 'content-type' ? contentType : null),
		},
	};
}

test('pathExtension reads the last segment only', () => {
	assert.equal(pathExtension('/_app/immutable/nodes/2.DCsr4JPd.js'), 'js');
	assert.equal(
		pathExtension('/_app/immutable/workers/assets/catbird_mls_web_bg-DeaVwIkn.wasm'),
		'wasm',
	);
	assert.equal(pathExtension('/boot.css'), 'css');
	assert.equal(pathExtension('/settings/backup'), '');
	assert.equal(pathExtension('/'), '');
	assert.equal(pathExtension('/v1.2/route'), '');
	assert.equal(pathExtension('/.well-known'), '');
	assert.equal(pathExtension('/ICON.PNG'), 'png');
});

// The four entries found holding the app's HTML in a production browser cache on 2026-12-01.
for (const path of [
	'/_app/immutable/nodes/2.DCsr4JPd.js',
	'/_app/immutable/nodes/7.BfPNrYWK.js',
	'/_app/immutable/workers/assets/catbird_mls_web_bg-DeaVwIkn.wasm',
	'/boot.css',
]) {
	test(`HTML under ${path} is a document fallback and is not usable`, () => {
		assert.equal(isDocumentFallback(path, 'text/html; charset=utf-8'), true);
		assert.equal(isUsableAsset(path, response(true, 'text/html; charset=utf-8')), false);
	});
}

test('the real file types are usable', () => {
	assert.equal(
		isUsableAsset(
			'/_app/immutable/nodes/2.DCsr4JPd.js',
			response(true, 'application/javascript'),
		),
		true,
	);
	assert.equal(isUsableAsset('/x.wasm', response(true, 'application/wasm')), true);
	assert.equal(isUsableAsset('/boot.css', response(true, 'text/css; charset=utf-8')), true);
	assert.equal(isUsableAsset('/favicon.svg', response(true, 'image/svg+xml')), true);
	assert.equal(isUsableAsset('/icon-192.png', response(true, null)), true);
});

test('HTML is fine where HTML was asked for', () => {
	assert.equal(isDocumentFallback('/welcome.html', 'text/html'), false);
	assert.equal(isDocumentFallback('/settings/backup', 'text/html'), false);
	assert.equal(isDocumentFallback('/', 'TEXT/HTML'), false);
	assert.equal(isUsableAsset('/welcome.html', response(true, 'text/html')), true);
});

test('a failed response is never usable', () => {
	assert.equal(isUsableAsset('/boot.css', response(false, 'text/css')), false);
	assert.equal(isUsableAsset('/a.js', response(false, 'application/javascript')), false);
});
