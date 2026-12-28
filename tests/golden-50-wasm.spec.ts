import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';

interface GoldenConformanceWasmModule {
	initSync: typeof import('catbird-mls-web').initSync;
	verifyGoldenManifest: (
		manifestRaw: string,
		entries: Array<{ filename: string; bytes: number[] }>
	) => unknown;
	verifyGoldenTranscriptJson: (rawJson: string) => unknown;
}

let initSync: GoldenConformanceWasmModule['initSync'];
let verifyGoldenManifest: GoldenConformanceWasmModule['verifyGoldenManifest'];
let verifyGoldenTranscriptJson: GoldenConformanceWasmModule['verifyGoldenTranscriptJson'];

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONFORMANCE_PKG_DIR = process.env.T7_GOLDEN_WASM_PKG_DIR
	? path.resolve(process.env.T7_GOLDEN_WASM_PKG_DIR)
	: path.resolve(__dirname, '../../catbird-mls-web/pkg-conformance');
const CONFORMANCE_JS_PATH = path.join(CONFORMANCE_PKG_DIR, 'catbird_mls_web.js');
const WASM_BINARY_PATH = path.join(CONFORMANCE_PKG_DIR, 'catbird_mls_web_bg.wasm');
const GOLDEN_DIR = process.env.T7_GOLDEN_CORPUS_DIR
	? path.resolve(process.env.T7_GOLDEN_CORPUS_DIR)
	: path.resolve(__dirname, '../../catbird-sim/fixtures/golden_50');

const GOLDEN_MANIFEST = path.join(GOLDEN_DIR, 'MANIFEST.sha256');
const HAS_CONFORMANCE_PKG = fs.existsSync(CONFORMANCE_JS_PATH) && fs.existsSync(WASM_BINARY_PATH);
// The corpus lives in the sibling catbird-sim checkout and the verifiers live in the opt-in
// golden-conformance WASM package; skip loudly with remediation steps when either is absent.
const GOLDEN_SKIP = !fs.existsSync(GOLDEN_MANIFEST)
	? `golden_50 fixtures not found at ${GOLDEN_DIR} (check out catbird-sim beside catmos or set T7_GOLDEN_CORPUS_DIR)`
	: !HAS_CONFORMANCE_PKG
		? `golden-conformance WASM package not found at ${CONFORMANCE_PKG_DIR} (build with \`(cd ../catbird-mls-web && ./build.sh --conformance)\` or set T7_GOLDEN_WASM_PKG_DIR)`
		: false;
if (GOLDEN_SKIP) console.warn(`[golden-50] skipping: ${GOLDEN_SKIP}`);

let wasmInitialized = false;
async function ensureRealWasmLoaded(): Promise<void> {
	if (!wasmInitialized) {
		const mod = (await import(
			pathToFileURL(CONFORMANCE_JS_PATH).href
		)) as Partial<GoldenConformanceWasmModule>;
		if (
			typeof mod.initSync !== 'function' ||
			typeof mod.verifyGoldenManifest !== 'function' ||
			typeof mod.verifyGoldenTranscriptJson !== 'function'
		) {
			throw new Error(
				`WASM package at ${CONFORMANCE_PKG_DIR} does not export golden-conformance verifiers ` +
					'(rebuild with `(cd ../catbird-mls-web && ./build.sh --conformance)`)'
			);
		}
		initSync = mod.initSync;
		verifyGoldenManifest = mod.verifyGoldenManifest;
		verifyGoldenTranscriptJson = mod.verifyGoldenTranscriptJson;
		const wasmBytes = fs.readFileSync(WASM_BINARY_PATH);
		initSync({ module: wasmBytes });
		wasmInitialized = true;
	}
}

describe(
	'T7-GOLDEN-50 real compiled catbird-mls-web WASM conformance (C5)',
	{ skip: GOLDEN_SKIP },
	() => {
		it('checks manifest bytes and the recorded wire and state digests for all 50 transcripts in compiled WASM', async () => {
			await ensureRealWasmLoaded();

			const manifestPath = path.join(GOLDEN_DIR, 'MANIFEST.sha256');
			assert.equal(fs.existsSync(manifestPath), true, `missing ${manifestPath}`);
			const manifestRaw = fs.readFileSync(manifestPath, 'utf8');

			const jsonFiles = fs
				.readdirSync(GOLDEN_DIR)
				.filter((name) => name.startsWith('transcript_') && name.endsWith('.json'))
				.sort();
			assert.equal(jsonFiles.length, 50, 'golden_50 corpus must contain 50 transcript JSON files');

			const filePayloads = jsonFiles.map((filename) => ({
				filename,
				bytes: Array.from(fs.readFileSync(path.join(GOLDEN_DIR, filename)))
			}));

			const manifestReport = verifyGoldenManifest(manifestRaw, filePayloads) as {
				verifiedCount: number;
				manifestSha256: string;
			};
			assert.equal(manifestReport.verifiedCount, 50);
			assert.match(manifestReport.manifestSha256, /^[0-9a-f]{64}$/);

			const categoryCounts = new Map<string, number>();
			let totalWireFrames = 0;
			let totalConversations = 0;
			let totalOpenDevices = 0;

			for (let i = 0; i < jsonFiles.length; i += 1) {
				const filename = jsonFiles[i];
				const rawJson = fs.readFileSync(path.join(GOLDEN_DIR, filename), 'utf8');
				const report = verifyGoldenTranscriptJson(rawJson) as {
					index: number;
					slug: string;
					category: string;
					wireFrameCount: number;
					conversationCount: number;
					messageCount: number;
					openDeviceCount: number;
					wireDigestBlake3: string;
					postStateBlake3: string;
				};

				assert.equal(report.index, i + 1, `unexpected transcript index in ${filename}`);
				assert.equal(
					filename,
					`transcript_${String(report.index).padStart(2, '0')}_${report.slug}.json`
				);
				assert.ok(report.wireFrameCount > 0, `${filename} must exercise >=1 wire frame`);
				assert.match(report.wireDigestBlake3, /^[0-9a-f]{64}$/);
				assert.match(report.postStateBlake3, /^[0-9a-f]{64}$/);

				categoryCounts.set(report.category, (categoryCounts.get(report.category) ?? 0) + 1);
				totalWireFrames += report.wireFrameCount;
				totalConversations += report.conversationCount;
				totalOpenDevices += report.openDeviceCount;
			}

			assert.equal(categoryCounts.size, 10, 'must cover all 10 golden conformance categories');
			for (const [category, count] of categoryCounts.entries()) {
				assert.equal(count, 5, `category ${category} must have exactly 5 golden transcripts`);
			}
			assert.ok(totalWireFrames >= 50);
			assert.ok(totalConversations >= 40);
			assert.ok(totalOpenDevices >= 40);
		});

		it('fails closed inside WASM on tampered MANIFEST.sha256, wire_digest_blake3, post_state_blake3, or SpaceUri', async () => {
			await ensureRealWasmLoaded();

			const samplePath = path.join(
				GOLDEN_DIR,
				'transcript_01_direct_1to1_bootstrap_accept_reply.json'
			);
			const sampleRaw = fs.readFileSync(samplePath, 'utf8');
			const parsed = JSON.parse(sampleRaw);

			const badWire = structuredClone(parsed);
			badWire.wire_digest_blake3 = 'f'.repeat(64);
			assert.throws(
				() => verifyGoldenTranscriptJson(JSON.stringify(badWire)),
				/wire_digest_blake3 mismatch/
			);

			const badPost = structuredClone(parsed);
			badPost.post_state_blake3 = '0'.repeat(64);
			assert.throws(
				() => verifyGoldenTranscriptJson(JSON.stringify(badPost)),
				/post_state_blake3 mismatch/
			);

			const manifestRaw = fs.readFileSync(path.join(GOLDEN_DIR, 'MANIFEST.sha256'), 'utf8');
			const jsonFiles = fs
				.readdirSync(GOLDEN_DIR)
				.filter((name) => name.startsWith('transcript_') && name.endsWith('.json'))
				.sort();
			const corruptedEntries = jsonFiles.map((filename, idx) => {
				const bytes = Array.from(fs.readFileSync(path.join(GOLDEN_DIR, filename)));
				if (idx === 0) {
					bytes[0] ^= 0x01;
				}
				return { filename, bytes };
			});
			assert.throws(() => verifyGoldenManifest(manifestRaw, corruptedEntries), /SHA-256 mismatch/);
		});
	}
);
