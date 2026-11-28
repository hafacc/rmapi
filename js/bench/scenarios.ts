/**
 * the benchmark scenarios, run in node, bun or a browser; see the
 * "Benchmarks" section of the README
 */
import type { ItemRef } from "../src/lazy.js";
import { BenchCloud, cloudMs } from "./cloud.js";
import type * as Core from "./core.js";

/** what the runtime offers for timing and memory */
export interface Platform {
  name: string;
  /** collects garbage as far as the runtime allows */
  gc(): Promise<void>;
  /** the runtime's memory figures, in bytes, by name */
  memory(): Record<string, number>;
  /** the real pages, in a fixed order */
  pages(): Promise<{ name: string; bytes: Uint8Array }[]>;
}

/** one scenario: what it needs set up, and one repetition of it */
interface Scenario {
  warmup: number;
  repeat: number;
  /** built once, outside the timings */
  setup(context: Context): Promise<unknown>;
  /** untimed, before each repetition; its result is what `run` gets */
  prepare?(
    context: Context,
    state: unknown,
    iteration: number,
  ): Promise<unknown>;
  /** one timed repetition; what it returns is held for the steady-state memory */
  run(context: Context, state: unknown, iteration: number): Promise<unknown>;
}

/** what a scenario runs with */
export interface Context {
  core: typeof Core;
  platform: Platform;
  pages: { name: string; bytes: Uint8Array }[];
  /** reads memory at a moment the scenario chooses, for the peak */
  sample: () => void;
}

const LISTING_SMALL = 1400;
const LISTING_LARGE = 5000;

async function accountOf(context: Context, items: number): Promise<BenchCloud> {
  const cloud = BenchCloud.seed({
    items,
    pages: context.pages.map(({ bytes }) => bytes),
  });
  cloud.onRequest = context.sample;
  return cloud;
}

/** the three largest real pages, largest first */
function largest(context: Context): Uint8Array[] {
  return [...context.pages]
    .sort((left, right) => right.bytes.length - left.bytes.length)
    .slice(0, 3)
    .map(({ bytes }) => bytes);
}

/**
 * a fixed amount of work outside the package, which `bench/compare.ts` measures every
 * other scenario against, as the core benchmarks' `calibration`
 */
const calibration: Scenario = {
  warmup: 3,
  repeat: 15,
  async setup() {
    return undefined;
  },
  async run() {
    let state = 0x9e37_79b9;
    const values = new Float64Array(200_000);
    for (let index = 0; index < values.length; index += 1) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      values[index] = state;
    }
    return values.sort();
  },
};

function codec(
  step: "parse" | "resolve" | "roundTrip",
  which: "all" | "largest",
): Scenario {
  return {
    warmup: 5,
    repeat: 30,
    async setup(context) {
      return which === "all"
        ? context.pages.map(({ bytes }) => bytes)
        : largest(context);
    },
    async run({ core, sample }, state) {
      const held: unknown[] = [];
      for (const bytes of state as Uint8Array[]) {
        held.push(core[step](bytes));
        sample();
      }
      return held;
    },
  };
}

function listing(items: number, withContent: boolean, warm: boolean): Scenario {
  return {
    warmup: items > LISTING_SMALL ? 1 : 2,
    repeat: items > LISTING_SMALL ? 5 : 10,
    async setup(context) {
      const cloud = await accountOf(context, items);
      if (warm) {
        const client = context.core.client(cloud);
        await readAll(client, withContent);
        return { cloud, client };
      } else {
        return { cloud, client: undefined };
      }
    },
    async run({ core }, state) {
      const { cloud, client } = state as {
        cloud: BenchCloud;
        client: ReturnType<typeof Core.client> | undefined;
      };
      const used = client ?? core.client(cloud);
      return [used, await readAll(used, withContent)];
    },
  };
}

function items(count: number, withContent: boolean): Scenario {
  return {
    warmup: count > LISTING_SMALL ? 1 : 2,
    repeat: count > LISTING_SMALL ? 5 : 10,
    async setup(context) {
      return await accountOf(context, count);
    },
    async run({ core }, state) {
      const client = core.client(state as BenchCloud);
      const listing = withContent
        ? await client.listItemsWithContent()
        : await client.listItems();
      return listing.items.map(({ item, metadata, content }) => [
        item.id,
        metadata.name,
        metadata.parent,
        content,
      ]);
    },
  };
}

async function readAll(
  client: ReturnType<typeof Core.client>,
  withContent: boolean,
): Promise<unknown[]> {
  const refs = await client.listRefs();
  return await Promise.all(
    refs.map(async (ref) =>
      withContent
        ? [await client.metadata(ref), await client.content(ref)]
        : await client.metadata(ref),
    ),
  );
}

const renames: Scenario = {
  warmup: 2,
  repeat: 7,
  async setup(context) {
    return await accountOf(context, LISTING_SMALL);
  },
  async run({ core }, state, iteration) {
    const cloud = state as BenchCloud;
    const client = core.client(cloud);
    const refs = await client.listRefs();
    const renamed: ItemRef[] = [];
    for (let index = 0; index < 100; index += 1) {
      const ref = refs[index * 7];
      if (ref !== undefined) {
        renamed.push(await client.rename(ref, `renamed ${iteration} ${index}`));
      }
    }
    return renamed;
  },
};

/** deterministic bytes that do not compress, starting like a pdf */
function pdfBytes(size: number): Uint8Array {
  const bytes = new Uint8Array(size);
  let state = 0x9e3779b9;
  for (let index = 0; index < size; index += 1) {
    state ^= state << 13;
    state ^= state >>> 17;
    state ^= state << 5;
    bytes[index] = state & 0xff;
  }
  bytes.set(new TextEncoder().encode("%PDF-1.4\n"));
  return bytes;
}

function putPdf(megabytes: number): Scenario {
  return {
    warmup: megabytes > 10 ? 1 : 2,
    repeat: megabytes > 10 ? 5 : 10,
    async setup(context) {
      return {
        cloud: await accountOf(context, LISTING_SMALL),
        bytes: pdfBytes(megabytes * 1024 * 1024),
      };
    },
    async run({ core }, state, iteration) {
      const { cloud, bytes } = state as {
        cloud: BenchCloud;
        bytes: Uint8Array;
      };
      const client = core.client(cloud);
      const ref = await client.createDocument(`big ${iteration}`, {
        kind: "pdf",
        body: bytes,
      });
      cloud.cloud.forgetBlobsOver(1024 * 1024);
      return ref;
    },
  };
}

const firstSync: Scenario = {
  warmup: 1,
  repeat: 5,
  async setup(context) {
    return await accountOf(context, LISTING_SMALL);
  },
  async run(context, state) {
    const library = await context.core.library(state as BenchCloud);
    await library.sync();
    await library.save();
    return library;
  },
};

/** a library after its first sync, with what the host saved of it */
async function synced(context: Context) {
  const { core } = context;
  const cloud = await accountOf(context, LISTING_SMALL);
  const blobs = new core.MemoryStore();
  const state = new core.MemoryState();
  const library = await core.library(cloud, state, blobs);
  await library.sync();
  await library.save();
  return { cloud, blobs, library, state };
}

const idleSync: Scenario = {
  warmup: 2,
  repeat: 10,
  setup: synced,
  async run(_, state) {
    const { library } = state as Awaited<ReturnType<typeof synced>>;
    await library.sync();
    await library.save();
    return library;
  },
};

async function offlineEdits(
  library: Awaited<ReturnType<typeof synced>>["library"],
  iteration: number,
): Promise<void> {
  const ids = library
    .entries()
    .map(({ id }) => id)
    .sort();
  for (let index = 0; index < 1000; index += 1) {
    const id = ids[index % ids.length];
    if (id !== undefined) {
      library.entry(id)?.rename(`offline ${iteration} ${index}`);
      await library.save();
    }
  }
}

const edits: Scenario = {
  warmup: 1,
  repeat: 5,
  async setup(context) {
    return await synced(context);
  },
  // a library of its own each time, so edits do not pile up across runs
  async prepare(context, state) {
    const { core } = context;
    const {
      cloud,
      blobs,
      state: saved,
    } = state as Awaited<ReturnType<typeof synced>>;
    return await core.library(cloud, await core.copyState(saved), blobs);
  },
  async run(_, library, iteration) {
    return await offlineEdits(
      library as Awaited<ReturnType<typeof synced>>["library"],
      iteration,
    );
  },
};

const reopen: Scenario = {
  warmup: 2,
  repeat: 10,
  async setup(context) {
    const prepared = await synced(context);
    await offlineEdits(prepared.library, 0);
    return prepared;
  },
  async prepare(context, state) {
    const { state: saved } = state as Awaited<ReturnType<typeof synced>>;
    return {
      ...(state as object),
      saved: await context.core.copyState(saved),
    };
  },
  async run(context, state) {
    const { cloud, blobs, saved } = state as Awaited<
      ReturnType<typeof synced>
    > & { saved: InstanceType<typeof Core.MemoryState> };
    const library = await context.core.library(cloud, saved, blobs);
    library.entries();
    return library;
  },
};

export const scenarios: Record<string, Scenario> = {
  calibration,
  "codec.parse.all": codec("parse", "all"),
  "codec.resolve.all": codec("resolve", "all"),
  "codec.roundTrip.all": codec("roundTrip", "all"),
  "codec.parse.largest3": codec("parse", "largest"),
  "codec.resolve.largest3": codec("resolve", "largest"),
  "codec.roundTrip.largest3": codec("roundTrip", "largest"),
  "list.metadata.1400": listing(LISTING_SMALL, false, false),
  "list.metadata+content.1400": listing(LISTING_SMALL, true, false),
  "list.metadata+content.1400.warm": listing(LISTING_SMALL, true, true),
  "list.metadata.5000": listing(LISTING_LARGE, false, false),
  "list.items.1400": items(LISTING_SMALL, false),
  "list.items+content.1400": items(LISTING_SMALL, true),
  "list.items.5000": items(LISTING_LARGE, false),
  "list.metadata+content.5000": listing(LISTING_LARGE, true, false),
  "edit.rename100": renames,
  "edit.putPdf.5MB": putPdf(5),
  "edit.putPdf.50MB": putPdf(50),
  "offline.firstSync.1400": firstSync,
  "offline.idleSync.1400": idleSync,
  "offline.edits1000+save": edits,
  "offline.reopen.snapshot+1000log": reopen,
};

/** a scenario's timings or memory, as one result row */
export interface Result {
  platform: string;
  scenario: string;
  mode: "time" | "memory";
  times_ms?: number[];
  median_ms?: number;
  p10_ms?: number;
  p90_ms?: number;
  /** the runtime's figures before the run, after it at the peak, and held after */
  memory_before?: Record<string, number>;
  memory_peak?: Record<string, number>;
  memory_steady?: Record<string, number>;
  load_ms?: number;
  first_call_ms?: number;
}

function quantile(sorted: readonly number[], at: number): number {
  const position = (sorted.length - 1) * at;
  const low = Math.floor(position);
  const high = Math.ceil(position);
  return (
    (sorted[low] ?? 0) +
    ((sorted[high] ?? 0) - (sorted[low] ?? 0)) * (position - low)
  );
}

/**
 * runs one scenario: warm-up and timed repetitions, less what the cloud took
 * to answer, or one sampled run for memory
 */
export async function runScenario(
  name: string,
  mode: "time" | "memory",
  core: typeof Core,
  platform: Platform,
): Promise<Result> {
  const scenario = scenarios[name];
  if (scenario === undefined) {
    throw new Error(`no scenario ${name}`);
  }
  const peak: Record<string, number> = {};
  const read = (): Record<string, number> => ({
    ...platform.memory(),
    wasm: core.wasmBytes(),
  });
  const sample =
    mode === "memory"
      ? () => {
          for (const [key, value] of Object.entries(read())) {
            peak[key] = Math.max(peak[key] ?? 0, value);
          }
        }
      : () => {};
  const context: Context = {
    core,
    platform,
    pages: await platform.pages(),
    sample,
  };
  const state = await scenario.setup(context);
  const base = {
    platform: platform.name,
    scenario: name,
  };
  if (mode === "time") {
    for (let index = 0; index < scenario.warmup; index += 1) {
      const input =
        (await scenario.prepare?.(context, state, -1 - index)) ?? state;
      await scenario.run(context, input, -1 - index);
    }
    const times: number[] = [];
    for (let index = 0; index < scenario.repeat; index += 1) {
      const input = (await scenario.prepare?.(context, state, index)) ?? state;
      await platform.gc();
      const answered = cloudMs();
      const start = performance.now();
      await scenario.run(context, input, index);
      times.push(performance.now() - start - (cloudMs() - answered));
    }
    const sorted = [...times].sort((left, right) => left - right);
    return {
      ...base,
      mode,
      times_ms: times,
      median_ms: quantile(sorted, 0.5),
      p10_ms: quantile(sorted, 0.1),
      p90_ms: quantile(sorted, 0.9),
    };
  } else {
    const input = (await scenario.prepare?.(context, state, 0)) ?? state;
    await platform.gc();
    const before = read();
    Object.assign(peak, before);
    const timer = setInterval(sample, 1);
    const held = await scenario.run(context, input, 0);
    sample();
    clearInterval(timer);
    await platform.gc();
    const steady = read();
    // keeps what the run returned alive through the steady-state reading
    (globalThis as { benchHeld?: unknown }).benchHeld = held;
    return {
      ...base,
      mode,
      memory_before: before,
      memory_peak: peak,
      memory_steady: steady,
    };
  }
}
