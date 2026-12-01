/** the package as the scenarios drive it, over the WebAssembly module `load` loads */
import {
  Client,
  init,
  Library,
  MemoryState,
  MemoryStore,
  Page,
  SessionToken,
  type WasmSource,
} from "../src/lazy.js";
import loadWasm, { type InitOutput } from "../wasm/rmapi_wasm.js";
import {
  type BenchCloud,
  initCloud,
  sessionToken,
  testHosts,
} from "./cloud.js";

let exports: InitOutput | undefined;

export async function load(source: WasmSource): Promise<void> {
  await init(source);
  // loaded already, so this hands back the module's exports
  exports = await loadWasm();
}

/** load the fake cloud's module, apart from the core's so its load is not timed */
export async function loadCloud(source: WasmSource): Promise<void> {
  await initCloud(source);
}

function api(
  cloud: BenchCloud,
  store: MemoryStore = new MemoryStore(),
  state: MemoryState = new MemoryState(),
): Client {
  globalThis.fetch = cloud.fetch as typeof fetch;
  return Client.fromSession(SessionToken.parse(sessionToken()), {
    ...testHosts(),
    store,
    state,
  });
}

/** reads a page, keeping what a caller would hold */
export function parse(bytes: Uint8Array): unknown {
  return Page.parse(bytes);
}

/** reads a page and resolves its layers and strokes in order */
export function resolve(bytes: Uint8Array): unknown {
  const page = Page.parse(bytes);
  return page.layers().map((layer) => [layer, layer.strokes()]);
}

/** reads a page and writes it back to bytes */
export function roundTrip(bytes: Uint8Array): Uint8Array {
  return Page.parse(bytes).toBytes();
}

/** a fresh client over the cloud's `fetch`, with a cold cache */
export function client(cloud: BenchCloud): Client {
  return api(cloud);
}

/** the size of the WebAssembly linear memory */
export function wasmBytes(): number {
  return exports?.memory.buffer.byteLength ?? 0;
}

/** the offline library over the cloud, from what `state` holds */
export async function library(
  cloud: BenchCloud,
  state: MemoryState = new MemoryState(),
  blobs: MemoryStore = new MemoryStore(),
): Promise<Library> {
  return await Library.load(api(cloud, blobs, state));
}

/** a copy of what `state` holds, to load a library from without changing it */
export async function copyState(state: MemoryState): Promise<MemoryState> {
  const { snapshot, records } = await state.load();
  const copy = new MemoryState();
  if (snapshot !== undefined) {
    await copy.replace(snapshot);
  }
  await copy.append(records);
  return copy;
}

export { MemoryState, MemoryStore };
