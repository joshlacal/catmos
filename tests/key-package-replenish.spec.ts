/**
 * Production showed `replenishKeyPackages returned HTTP 400 KeyPackageInventoryLimitReached`
 * about ten times per page load: every trigger uploaded a batch and warned. The gate in
 * `src/lib/key-package-replenish.ts` must coalesce, treat a full inventory as success, and back
 * off other failures with jitter and a cap.
 */
import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  createReplenishGate,
  FAILURE_BASE_MS,
  FAILURE_CAP_MS,
  INVENTORY_FULL_COOLDOWN_MS,
  SUCCESS_COOLDOWN_MS,
} from "../src/lib/key-package-replenish.ts";

const FULL = new Error(
  'Internal error: POST blue.catbird.chat.replenishKeyPackages returned HTTP 400: {"error":"KeyPackageInventoryLimitReached"}',
);

function harness(results: Array<number | Error | Promise<number>>) {
  let clock = 1_000_000;
  const warnings: unknown[][] = [];
  let calls = 0;
  const gate = createReplenishGate({
    run: async () => {
      const next = results[Math.min(calls, results.length - 1)];
      calls += 1;
      const value = await next;
      if (value instanceof Error) throw value;
      return value;
    },
    now: () => clock,
    random: () => 0.5,
    warn: (...args) => warnings.push(args),
  });
  return {
    gate,
    warnings,
    calls: () => calls,
    advance: (ms: number) => {
      clock += ms;
    },
  };
}

describe("key package replenish gate", () => {
  it("coalesces ten simultaneous triggers into one request", async () => {
    let release!: (n: number) => void;
    const h = harness([new Promise<number>((resolve) => (release = resolve))]);
    const asks = Array.from({ length: 10 }, () => h.gate.request());
    release(10);
    await Promise.all(asks);
    assert.equal(h.calls(), 1);
    await h.gate.request();
    assert.equal(h.calls(), 1, "success cooldown holds further asks");
    h.advance(SUCCESS_COOLDOWN_MS);
    await h.gate.request();
    assert.equal(h.calls(), 2);
  });

  it("treats KeyPackageInventoryLimitReached as success: no warning, long rest", async () => {
    const h = harness([FULL]);
    for (let i = 0; i < 10; i += 1) await h.gate.request();
    assert.equal(h.calls(), 1);
    assert.equal(h.warnings.length, 0);
    assert.equal(h.gate.consecutiveFailures, 0);
    h.advance(INVENTORY_FULL_COOLDOWN_MS - 1);
    await h.gate.request();
    assert.equal(h.calls(), 1);
    h.advance(1);
    await h.gate.request();
    assert.equal(h.calls(), 2);
  });

  it("treats zero packages added (full inventory from the WASM client) the same way", async () => {
    const h = harness([0]);
    await h.gate.request();
    await h.gate.request();
    assert.equal(h.calls(), 1);
    assert.equal(h.gate.nextAllowedAt, 1_000_000 + INVENTORY_FULL_COOLDOWN_MS);
  });

  it("backs off other failures exponentially with jitter, capped, and warns once each", async () => {
    const h = harness([
      new Error('POST x returned HTTP 503: {"error":"CapacityUnavailable"}'),
    ]);
    const delays: number[] = [];
    for (let i = 0; i < 12; i += 1) {
      const before = 1_000_000 + delays.reduce((a, b) => a + b, 0);
      await h.gate.request();
      await h.gate.request(); // inside the window: no call
      const wait = h.gate.nextAllowedAt - before;
      delays.push(wait);
      h.advance(wait);
    }
    assert.equal(h.calls(), 12);
    assert.equal(h.warnings.length, 12);
    assert.equal(delays[0], FAILURE_BASE_MS * 0.75);
    assert.equal(delays[1], FAILURE_BASE_MS * 2 * 0.75);
    assert.equal(Math.max(...delays), FAILURE_CAP_MS * 0.75);
  });

  it("reset reopens the gate and resets the failure streak", async () => {
    const h = harness([FULL, 10]);
    await h.gate.request();
    h.gate.reset();
    await h.gate.request();
    assert.equal(h.calls(), 2);
    assert.equal(h.gate.nextAllowedAt, 1_000_000 + SUCCESS_COOLDOWN_MS);
  });
});
