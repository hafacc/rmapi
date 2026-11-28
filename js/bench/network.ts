/**
 * the package over a simulated network: how many calls cross from the
 * core into the platform, how many requests go out, and how long each
 * operation takes on the clock and on the processor
 *
 * The network is a home connection to a cloud bucket: 80 ms round trips with
 * 25% jitter, 50 Mbit/s, sixteen requests in flight. Its waits are real, so a
 * full run takes several minutes.
 *
 * `bun bench/network.ts [out.json] [--only=<prefix>]`
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { BenchCloud, HOME } from "./cloud.js";
import { type Counts, client, library, load } from "./network-core.js";

const args = process.argv.slice(2);
const out = args.find((arg) => !arg.startsWith("--"));
const only =
  args.find((arg) => arg.startsWith("--only="))?.slice("--only=".length) ?? "";
const repo = join(import.meta.dirname, "../..");
const pagesDir = join(repo, "testdata/rm");
const pages = readdirSync(pagesDir)
  .filter((name) => name.endsWith(".rm"))
  .sort()
  .map((name) => new Uint8Array(readFileSync(join(pagesDir, name))));

/** one operation's figures */
interface Figures {
  operation: string;
  /** calls into the platform that carry requests: batches, uploads, downloads, sockets */
  crossings: number;
  /** requests the account saw, however they were batched */
  requests: number;
  /** calls into the platform's store */
  store_calls: number;
  /** every other call into the platform: hashing, the clock, the timer, randomness */
  other_calls: number;
  wall_ms: number;
  cpu_ms: number;
}

const results: Figures[] = [];

async function seeded(items: number): Promise<BenchCloud> {
  return await BenchCloud.seed({ items, pages });
}

function fresh(): Counts {
  return { crossings: 0, store: 0, other: 0 };
}

/** times `operation` over the network, from a clean count */
async function measure<T>(
  name: string,
  cloud: BenchCloud,
  counts: Counts,
  operation: () => Promise<T>,
): Promise<T> {
  Object.assign(counts, fresh());
  cloud.requests = 0;
  cloud.network = HOME;
  Bun.gc(true);
  const cpu = process.cpuUsage();
  const start = performance.now();
  const value = await operation();
  const wall = performance.now() - start;
  const { user, system } = process.cpuUsage(cpu);
  cloud.network = undefined;
  const figures: Figures = {
    operation: name,
    crossings: counts.crossings,
    requests: cloud.requests,
    store_calls: counts.store,
    other_calls: counts.other,
    wall_ms: wall,
    cpu_ms: (user + system) / 1000,
  };
  results.push(figures);
  console.log(
    `| ${name} | ${figures.crossings} | ${figures.requests} | ${figures.store_calls} | ${figures.other_calls} | ${wall.toFixed(0)} ms | ${figures.cpu_ms.toFixed(0)} ms |`,
  );
  return value;
}

/** deterministic bytes that do not compress, starting like a pdf */
function pdfBytes(megabytes: number): Uint8Array {
  const bytes = new Uint8Array(megabytes * 1024 * 1024);
  let state = 0x9e3779b9;
  for (let index = 0; index < bytes.length; index += 1) {
    state ^= state << 13;
    state ^= state >>> 17;
    state ^= state << 5;
    bytes[index] = state & 0xff;
  }
  bytes.set(new TextEncoder().encode("%PDF-1.4\n"));
  return bytes;
}

async function list(items: number): Promise<void> {
  const cloud = await seeded(items);
  const counts = fresh();
  const api = client(cloud, counts);
  const read = await measure(
    `list ${items} items with metadata`,
    cloud,
    counts,
    async () => await api.listItems(),
  );
  if (read.length !== items) {
    throw new Error(`listed ${read.length} of ${items}`);
  }
}

async function put(megabytes: number): Promise<void> {
  const cloud = await seeded(1400);
  const counts = fresh();
  const api = client(cloud, counts);
  const body = pdfBytes(megabytes);
  await measure(`put a ${megabytes} MB pdf`, cloud, counts, () =>
    api.createDocument("big", { kind: "pdf", body }),
  );
}

async function sync(items: number): Promise<void> {
  const cloud = await seeded(items);
  const counts = fresh();
  const backend = await library(cloud, counts);
  await measure(`first sync of ${items} items`, cloud, counts, () =>
    backend.sync(),
  );
  const ids = backend
    .entries()
    .map(({ id }) => id)
    .slice(0, 20);
  await measure(
    `sync 20 renames of ${items} items`,
    cloud,
    counts,
    async () => {
      for (const id of ids) {
        backend.entry(id)?.rename("renamed");
      }
      await backend.sync();
    },
  );
}

async function notification(): Promise<void> {
  const cloud = await seeded(100);
  const counts = fresh();
  const listener = client(cloud, counts);
  const writer = client(cloud, fresh());
  const listening = listener.notifications()[Symbol.asyncIterator]();
  await measure(
    "hear another device's write, then read the new root",
    cloud,
    counts,
    async () => {
      const write = (async () => {
        // after the socket is open, as a write from another device would come
        await new Promise((resolve) => setTimeout(resolve, 500));
        await writer.createFolder("new");
      })();
      await Promise.all([listening.next(), write]);
      await listener.refresh();
      await listener.listRefs();
    },
  );
  await listening.return?.();
}

const scenarios: Record<string, () => Promise<void>> = {
  "list.1400": () => list(1400),
  "list.5000": () => list(5000),
  "put.5MB": () => put(5),
  "put.50MB": () => put(50),
  "sync.1400": () => sync(1400),
  notification,
};

await load(readFileSync(join(repo, "js/wasm/rmapi_wasm_bg.wasm")));
console.log(
  "| operation | crossings | requests | store calls | other calls | wall | cpu |",
);
console.log("|---|---|---|---|---|---|---|");
for (const [name, run] of Object.entries(scenarios)) {
  if (name.startsWith(only)) {
    await run();
  }
}
if (out !== undefined) {
  writeFileSync(out, JSON.stringify(results, null, 2));
}
