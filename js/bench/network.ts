/**
 * the package over a simulated network: how many calls cross from the
 * core into the platform, how many requests go out, and how long each
 * operation takes on the clock and on the processor, less what the cloud takes
 * to answer
 *
 * The operations, the network and the number of requests each operation must
 * send are read from `bench/network.json` at the repository's root, which the
 * Rust network benchmark shares; a run fails when an operation sends any other
 * number. The account is the fake cloud's sample account. Its waits are real,
 * so a full run takes several minutes.
 *
 * `bun bench/network.ts [out.json] [--only=<name prefix>]`
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { BenchCloud, cloudMs, type Network } from "./cloud.js";
import { type Counts, client, library, load } from "./network-core.js";

/** one operation of `bench/network.json` */
interface Operation {
  name: string;
  run: "list" | "put" | "first_sync" | "renames" | "notification";
  items: number;
  megabytes?: number;
  renames?: number;
  /** the requests it must send */
  requests: number;
}

/** what `bench/network.json` holds */
interface Shared {
  network: {
    round_trip_ms: number;
    jitter: number;
    bytes_per_second: number;
    in_flight: number;
  };
  operations: Operation[];
}

const args = process.argv.slice(2);
const out = args.find((arg) => !arg.startsWith("--"));
const only =
  args.find((arg) => arg.startsWith("--only="))?.slice("--only=".length) ?? "";
const repo = join(import.meta.dirname, "../..");
const shared = JSON.parse(
  readFileSync(join(repo, "bench/network.json"), "utf8"),
) as Shared;
const network: Network = {
  roundTripMs: shared.network.round_trip_ms,
  jitter: shared.network.jitter,
  bandwidth: shared.network.bytes_per_second,
  concurrency: shared.network.in_flight,
};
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
  /** every other call into the platform: hashing and keeping bodies */
  other_calls: number;
  wall_ms: number;
  cpu_ms: number;
}

function fresh(): Counts {
  return { crossings: 0, store: 0, other: 0 };
}

/** times `operation` over the network, from a clean count, less what the cloud took to answer */
async function measure(
  name: string,
  cloud: BenchCloud,
  counts: Counts,
  operation: () => Promise<unknown>,
): Promise<Figures> {
  Object.assign(counts, fresh());
  cloud.cloud.resetTraffic();
  cloud.network = network;
  Bun.gc(true);
  const answered = cloudMs();
  const cpu = process.cpuUsage();
  const start = performance.now();
  await operation();
  const elapsed = performance.now() - start;
  const { user, system } = process.cpuUsage(cpu);
  const answering = cloudMs() - answered;
  cloud.network = undefined;
  return {
    operation: name,
    crossings: counts.crossings,
    requests: cloud.cloud.traffic().requests,
    store_calls: counts.store,
    other_calls: counts.other,
    wall_ms: elapsed - answering,
    cpu_ms: (user + system) / 1000 - answering,
  };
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

async function list({ name, items }: Operation): Promise<Figures> {
  const cloud = BenchCloud.seed({ items, pages });
  const counts = fresh();
  const api = client(cloud, counts);
  let listed = 0;
  const figures = await measure(name, cloud, counts, async () => {
    listed = (await api.listItems()).items.length;
  });
  if (listed !== items) {
    throw new Error(`listed ${listed} of ${items}`);
  }
  return figures;
}

async function put({
  name,
  items,
  megabytes = 0,
}: Operation): Promise<Figures> {
  const cloud = BenchCloud.seed({ items, pages });
  const counts = fresh();
  const api = client(cloud, counts);
  const body = pdfBytes(megabytes);
  const figures = await measure(name, cloud, counts, () =>
    api.createDocument("big", { kind: "pdf", body }),
  );
  cloud.cloud.forgetBlobsOver(1024 * 1024);
  return figures;
}

async function firstSync({ name, items }: Operation): Promise<Figures> {
  const cloud = BenchCloud.seed({ items, pages });
  const counts = fresh();
  const backend = await library(cloud, counts);
  return await measure(name, cloud, counts, () => backend.sync());
}

async function renames({
  name,
  items,
  renames = 0,
}: Operation): Promise<Figures> {
  const cloud = BenchCloud.seed({ items, pages });
  const counts = fresh();
  const backend = await library(cloud, counts);
  await backend.sync();
  const ids = backend
    .entries()
    .map(({ id }) => id)
    .slice(0, renames);
  return await measure(name, cloud, counts, async () => {
    for (const id of ids) {
      backend.entry(id)?.rename("renamed");
    }
    await backend.sync();
  });
}

async function notification({ name, items }: Operation): Promise<Figures> {
  const cloud = BenchCloud.seed({ items, pages });
  const counts = fresh();
  const listener = client(cloud, counts);
  const writer = client(cloud, fresh());
  const listening = listener.notifications()[Symbol.asyncIterator]();
  const figures = await measure(name, cloud, counts, async () => {
    const write = (async () => {
      // after the socket is open, as a write from another device would come
      await new Promise((resolve) => setTimeout(resolve, 500));
      await writer.createFolder("new");
    })();
    await Promise.all([listening.next(), write]);
    await listener.refresh();
    await listener.listRefs();
  });
  await listening.return?.();
  return figures;
}

const runs: Record<
  Operation["run"],
  (operation: Operation) => Promise<Figures>
> = {
  list,
  put,
  first_sync: firstSync,
  renames,
  notification,
};

await load(
  readFileSync(join(repo, "js/wasm/rmapi_wasm_bg.wasm")),
  readFileSync(join(repo, "js/wasm-testing/rmapi_testing_bg.wasm")),
);
console.log(
  "| operation | crossings | requests | store calls | other calls | wall | cpu |",
);
console.log("|---|---|---|---|---|---|---|");
const results: Figures[] = [];
const differing: string[] = [];
for (const operation of shared.operations) {
  if (operation.name.startsWith(only)) {
    const figures = await runs[operation.run](operation);
    results.push(figures);
    console.log(
      `| ${figures.operation} | ${figures.crossings} | ${figures.requests} | ${figures.store_calls} | ${figures.other_calls} | ${figures.wall_ms.toFixed(0)} ms | ${figures.cpu_ms.toFixed(0)} ms |`,
    );
    if (figures.requests !== operation.requests) {
      differing.push(
        `${operation.name}: ${figures.requests} requests, bench/network.json says ${operation.requests}`,
      );
    }
  }
}
if (out !== undefined) {
  writeFileSync(out, JSON.stringify(results, null, 2));
}
if (differing.length > 0) {
  console.error(
    `request counts differ from bench/network.json:\n${differing.join("\n")}`,
  );
  process.exit(1);
}
