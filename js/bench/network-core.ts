/** the library as `network.ts` drives it, counting every call into its platform */
import {
  Client,
  fetchPlatform,
  init,
  Library,
  MemoryStore,
  type Platform,
  SessionToken,
  type Store,
  type WasmSource,
} from "../src/lazy.js";
import {
  type BenchCloud,
  initCloud,
  sessionToken,
  testHosts,
} from "./cloud.js";

/** how often the core called into its platform */
export interface Counts {
  /** calls that carry requests: batches, uploads, downloads, sockets */
  crossings: number;
  /** calls to the store */
  store: number;
  /** every other call: hashing and keeping bodies */
  other: number;
}

export async function load(
  source: WasmSource,
  cloud: WasmSource,
): Promise<void> {
  await init(source);
  await initCloud(cloud);
}

function counted(cloud: BenchCloud, counts: Counts): Platform {
  const held = new MemoryStore();
  const store: Store = {
    has(hashes) {
      counts.store += 1;
      return held.has(hashes);
    },
    get(hash) {
      counts.store += 1;
      return held.get(hash);
    },
    put(blobs) {
      counts.store += 1;
      return held.put(blobs);
    },
    retain(keep) {
      counts.store += 1;
      return held.retain(keep);
    },
  };
  const inner = fetchPlatform({ fetch: cloud.fetch, store });
  return {
    store,
    state: inner.state,
    sendMany(requests) {
      counts.crossings += 1;
      return inner.sendMany(requests);
    },
    upload(request, source) {
      counts.crossings += 1;
      return inner.upload(request, source);
    },
    download(request, received, signal) {
      counts.crossings += 1;
      return inner.download(request, received, signal);
    },
    connect(request) {
      counts.crossings += 1;
      return cloud.connect(request);
    },
    hash(source) {
      counts.other += 1;
      return inner.hash(source);
    },
    keep(body) {
      counts.other += 1;
      return inner.keep(body);
    },
  };
}

/** a fresh client over the cloud, with a cold cache */
export function client(cloud: BenchCloud, counts: Counts): Client {
  return Client.fromSession(SessionToken.parse(sessionToken()), {
    ...testHosts(),
    platform: counted(cloud, counts),
  });
}

/** an offline library over the cloud that has never synced */
export async function library(
  cloud: BenchCloud,
  counts: Counts,
): Promise<Library> {
  return await Library.load(client(cloud, counts));
}
