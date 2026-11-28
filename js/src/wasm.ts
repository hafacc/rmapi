import load, { deviceScreens, setHooks } from "../wasm/rmapi_wasm.js";
import { fillScreens } from "./devices.js";
import { makeError } from "./errors.js";
import { type ItemKind, makeRef } from "./refs.js";

/** where {@link init} reads the core's WebAssembly module from */
export type WasmSource =
  | string
  | URL
  | Request
  | Response
  | BufferSource
  | WebAssembly.Module;

let loading: Promise<void> | undefined;

/**
 * load the core's WebAssembly module, which every other export needs first
 *
 * Only `rmapi-js/lazy` needs this; `rmapi-js` calls it on import. Calls after
 * the first share its load, and a load that failed can be tried again.
 *
 * @param source - the `.wasm` file, as a url to fetch or its bytes; the
 *   package ships it as `rmapi-js/wasm`
 */
export function init(source: WasmSource): Promise<void> {
  if (loading === undefined) {
    const pending = load({ module_or_path: source }).then(() => {
      setHooks(makeError, (id: string, hash: string, kind?: ItemKind) =>
        makeRef(id, hash, kind),
      );
      fillScreens(deviceScreens());
    });
    pending.catch(() => {
      if (loading === pending) {
        loading = undefined;
      }
    });
    loading = pending;
  }
  return loading;
}

export * as wasm from "../wasm/rmapi_wasm.js";
