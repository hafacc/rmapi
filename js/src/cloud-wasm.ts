import load from "../wasm-testing/rmapi_testing.js";
import type { WasmSource } from "./lazy.js";

let loading: Promise<void> | undefined;

/**
 * load the fake cloud's WebAssembly module, which every {@link FakeCloud}
 * needs first; calls after the first share its load
 *
 * @internal
 */
export function initCloud(source: WasmSource): Promise<void> {
  if (loading === undefined) {
    const pending = load({ module_or_path: source }).then(() => {});
    pending.catch(() => {
      if (loading === pending) {
        loading = undefined;
      }
    });
    loading = pending;
  }
  return loading;
}

export * as cloudWasm from "../wasm-testing/rmapi_testing.js";
