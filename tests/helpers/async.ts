import assert from 'node:assert/strict';

export async function until(done: () => boolean, what: string): Promise<void> {
	for (let i = 0; i < 400; i += 1) {
		if (done()) return;
		await new Promise((resolve) => setTimeout(resolve, 5));
	}
	assert.fail(`timed out waiting for ${what}`);
}
