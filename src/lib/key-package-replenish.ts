/**
 * One browser-side gate in front of `replenishKeyPackages`. Activation, the 5-minute timer and
 * group creation all ask for a replenishment; without a gate each ask uploads a fresh batch,
 * and once the chat service's per-device inventory is full every ask fails with
 * `KeyPackageInventoryLimitReached` and logs a warning.
 *
 * - concurrent asks share one in-flight call;
 * - a full inventory (`0` packages added, or the service's `KeyPackageInventoryLimitReached`
 *   refusal from an older WASM build) is a success: no warning, no ask for
 *   `INVENTORY_FULL_COOLDOWN_MS` (`reset()` reopens the gate, e.g. on account change);
 * - a successful upload rests for `SUCCESS_COOLDOWN_MS`;
 * - any other failure warns once per attempt and backs off exponentially with jitter, capped.
 */

export const SUCCESS_COOLDOWN_MS = 4 * 60 * 1000;
export const INVENTORY_FULL_COOLDOWN_MS = 6 * 60 * 60 * 1000;
export const FAILURE_BASE_MS = 30 * 1000;
export const FAILURE_CAP_MS = 30 * 60 * 1000;

export function isInventoryFull(error: unknown): boolean {
  const text = error instanceof Error ? error.message : String(error);
  return text.includes("KeyPackageInventoryLimitReached");
}

export interface ReplenishGateOptions {
  /** Performs one replenishment; resolves to the number of packages the service accepted. */
  run: () => Promise<number | void>;
  now?: () => number;
  random?: () => number;
  warn?: (...args: unknown[]) => void;
}

export interface ReplenishGate {
  request(): Promise<void>;
  reset(): void;
  readonly nextAllowedAt: number;
  readonly consecutiveFailures: number;
}

export function createReplenishGate(
  options: ReplenishGateOptions,
): ReplenishGate {
  const now = options.now ?? Date.now;
  const random = options.random ?? Math.random;
  const warn = options.warn ?? ((...args: unknown[]) => console.warn(...args));
  let inFlight: Promise<void> | null = null;
  let nextAllowedAt = 0;
  let consecutiveFailures = 0;
  let generation = 0;

  async function attempt(owner: number): Promise<void> {
    try {
      const added = await options.run();
      if (owner !== generation) return;
      consecutiveFailures = 0;
      nextAllowedAt =
        now() +
        (added === 0 ? INVENTORY_FULL_COOLDOWN_MS : SUCCESS_COOLDOWN_MS);
    } catch (error) {
      if (owner !== generation) return;
      if (isInventoryFull(error)) {
        consecutiveFailures = 0;
        nextAllowedAt = now() + INVENTORY_FULL_COOLDOWN_MS;
        return;
      }
      consecutiveFailures += 1;
      const ceiling = Math.min(
        FAILURE_CAP_MS,
        FAILURE_BASE_MS * 2 ** (consecutiveFailures - 1),
      );
      nextAllowedAt = now() + ceiling / 2 + random() * (ceiling / 2);
      warn("[catmos] key package replenishment failed:", error);
    }
  }

  return {
    request() {
      if (inFlight) return inFlight;
      if (now() < nextAllowedAt) return Promise.resolve();
      const owner = generation;
      const call = attempt(owner).finally(() => {
        if (inFlight === call) inFlight = null;
      });
      inFlight = call;
      return call;
    },
    reset() {
      generation += 1;
      inFlight = null;
      nextAllowedAt = 0;
      consecutiveFailures = 0;
    },
    get nextAllowedAt() {
      return nextAllowedAt;
    },
    get consecutiveFailures() {
      return consecutiveFailures;
    },
  };
}
