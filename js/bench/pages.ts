/**
 * drawing on a page of the offline library, and listing an account: how long
 * each takes on the clock and on the processor, how many calls cross between
 * JavaScript and the core in each direction, and how large the core's memory
 * ends up
 *
 * Each scenario runs in a process of its own, since the core's memory only
 * ever grows. Nothing is waited for, and what the account takes to answer
 * comes off the times, so they are the work alone.
 *
 * `bun bench/pages.ts [out.json] [--only=<prefix>]`
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  Client,
  type Document,
  fetchPlatform,
  init,
  Library,
  MemoryStore,
  type NewStroke,
  type OpenPage,
  Page,
  type PageChanges,
  type Platform,
  POINT_FIELDS,
  SessionToken,
  type Store,
} from "../src/lazy.js";
import * as glue from "../wasm/rmapi_wasm.js";
import {
  BenchCloud,
  cloudMs,
  initCloud,
  sessionToken,
  testHosts,
} from "./cloud.js";

const args = process.argv.slice(2);
const out = args.find((arg) => !arg.startsWith("--"));
const option = (name: string): string | undefined =>
  args.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
const only = option("only") ?? "";
const one = option("scenario");
// where the driver put each drawn page, so a scenario's process never builds one
const drawnDir = option("pages") ?? "";
const repo = join(import.meta.dirname, "../..");
const TABLET = "495ba59f-c943-2b5c-b455-3682f6948906";
const PAGE = "0d2f1c3a-5b6e-4f70-8a91-b2c3d4e5f607";
const REPEAT = 7;

/** calls across the boundary, by direction */
interface Counts {
  /** JavaScript calling the core */
  down: number;
  /** the core calling its platform */
  up: number;
}

const counts: Counts = { down: 0, up: 0 };

/** counts every call of a method or getter of the core's exported classes */
function countCalls(): void {
  for (const exported of Object.values(glue)) {
    if (typeof exported !== "function" || exported.prototype === undefined) {
      continue;
    }
    const proto = exported.prototype as Record<string, unknown>;
    for (const name of Object.getOwnPropertyNames(proto)) {
      const described = Object.getOwnPropertyDescriptor(proto, name);
      if (name === "constructor" || described === undefined) {
        continue;
      }
      const { value, get } = described;
      if (typeof value === "function") {
        const inner = value as (...values: unknown[]) => unknown;
        proto[name] = function (this: unknown, ...values: unknown[]) {
          counts.down += 1;
          return inner.apply(this, values);
        };
      } else if (get !== undefined) {
        Object.defineProperty(proto, name, {
          ...described,
          get(this: unknown) {
            counts.down += 1;
            return get.call(this);
          },
        });
      }
    }
  }
}

function counted(cloud: BenchCloud): Platform {
  const held = new MemoryStore();
  const up =
    <Args extends unknown[], Value>(call: (...args: Args) => Value) =>
    (...args: Args): Value => {
      counts.up += 1;
      return call(...args);
    };
  const store: Store = {
    has: up((hashes) => held.has(hashes)),
    get: up((hash) => held.get(hash)),
    put: up((blobs) => held.put(blobs)),
    retain: up((keep) => held.retain(keep)),
  };
  const inner = fetchPlatform({ fetch: cloud.fetch, store });
  return {
    store,
    state: inner.state,
    sendMany: up((requests) => inner.sendMany(requests)),
    upload: up((request, source) => inner.upload(request, source)),
    download: up((request, received, signal) =>
      inner.download(request, received, signal),
    ),
    connect: up((request) => cloud.connect(request)),
    hash: up((source) => inner.hash(source)),
    keep: up((body) => inner.keep(body)),
  };
}

function client(cloud: BenchCloud): Client {
  return Client.fromSession(SessionToken.parse(sessionToken()), {
    ...testHosts(),
    platform: counted(cloud),
  });
}

/** one scenario's figures */
interface Figures {
  scenario: string;
  wall_ms: number;
  cpu_ms: number;
  /** calls from JavaScript into the core */
  down: number;
  /** calls from the core into its platform */
  up: number;
  /** the size of the core's memory once the scenario has run once */
  wasm_bytes: number;
}

function median(values: number[]): number {
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.floor(sorted.length / 2)] ?? 0;
}

/**
 * times `run` over `repeat` rounds, each on what an untimed `prepare` made,
 * less what the cloud took to answer
 */
async function measure<State>(
  scenario: string,
  repeat: number,
  prepare: () => Promise<State>,
  run: (state: State) => Promise<unknown>,
  memory: () => number,
): Promise<Figures> {
  const walls: number[] = [];
  const cpus: number[] = [];
  let down = 0;
  let up = 0;
  let wasmBytes = 0;
  for (let round = 0; round < repeat; round += 1) {
    const state = await prepare();
    Bun.gc(true);
    counts.down = 0;
    counts.up = 0;
    const answered = cloudMs();
    const cpu = process.cpuUsage();
    const start = performance.now();
    await run(state);
    const wall = performance.now() - start;
    const { user, system } = process.cpuUsage(cpu);
    const cloud = cloudMs() - answered;
    walls.push(wall - cloud);
    cpus.push((user + system) / 1000 - cloud);
    ({ down, up } = counts);
    // after the first round, before what later rounds hold on to adds to it
    wasmBytes ||= memory();
  }
  return {
    scenario,
    wall_ms: median(walls),
    cpu_ms: median(cpus),
    down,
    up,
    wasm_bytes: wasmBytes,
  };
}

const POINTS = 100;

/** a hundred points along a short curve, as one pen stroke has them */
function stroke(): NewStroke {
  const points = new Float32Array(POINTS * POINT_FIELDS);
  for (let step = 0; step < POINTS; step += 1) {
    points.set(
      [100 + step, 200 + Math.sin(step / 10) * 20, 40, 16, 128, 204],
      step * POINT_FIELDS,
    );
  }
  return { pen: 17, color: 0, thicknessScale: 2, points };
}

/** a page of one layer holding `strokes` strokes, as bytes */
function drawn(strokes: number): Uint8Array {
  const page = Page.blank("RM110");
  const line = stroke();
  page
    .editAs(TABLET)
    .drawingLayer()
    .addStrokes(Array.from({ length: strokes }, () => line));
  return page.toBytes();
}

/** how many strokes the changes show, every point of them read */
function shown(changes: PageChanges): { strokes: number; sum: number } {
  let strokes = 0;
  let sum = 0;
  // as drawing it would: every point is read
  for (const stroke of changes.strokes) {
    strokes += 1;
    const points = stroke.storedPoints();
    for (let at = 0; at < points.length; at += POINT_FIELDS) {
      sum += points[at] ?? 0;
    }
  }
  return { strokes, sum };
}

/** a library synced with an account holding one notebook of one drawn page */
async function library(
  bytes: Uint8Array,
): Promise<{ backend: Library; doc: string }> {
  const cloud = BenchCloud.seed({ items: 10, pages: [] });
  const doc = cloud.addNotebook([[PAGE, bytes]]);
  const backend = await Library.load(client(cloud));
  await backend.sync();
  await backend.save();
  return { backend, doc };
}

type Run = (memory: () => number) => Promise<Figures>;

const PAGE_SIZES = [100, 5000];

function pageScenarios(strokes: number): Record<string, Run> {
  const fresh = () =>
    library(new Uint8Array(readFileSync(join(drawnDir, `${strokes}.rm`))));
  const openPage = async (backend: Library, doc: string): Promise<OpenPage> => {
    const document = backend.document(doc) as Document;
    const page = await document.page(PAGE);
    if (page === undefined) {
      throw new Error("the document has no such page");
    }
    return await page.open("RM110");
  };
  const opened = async (): Promise<{ backend: Library; page: OpenPage }> => {
    const { backend, doc } = await fresh();
    return { backend, page: await openPage(backend, doc) };
  };
  const line = stroke();
  const lines = Array.from({ length: 500 }, () => line);
  return {
    [`page.open.${strokes}`]: (memory) =>
      measure(
        `open a page of ${strokes} strokes and read every point`,
        REPEAT,
        fresh,
        async ({ backend, doc }) => {
          const page = await openPage(backend, doc);
          if (shown(page.changesSince()).strokes !== strokes) {
            throw new Error("the page did not open");
          }
        },
        memory,
      ),
    [`page.draw1.${strokes}`]: (memory) =>
      measure(
        `draw 1 stroke on a page of ${strokes}`,
        REPEAT,
        opened,
        async ({ backend, page }) => {
          page.edit().drawingLayer().addStrokes([line]);
          await backend.save();
        },
        memory,
      ),
    [`page.draw500.${strokes}`]: (memory) =>
      measure(
        `draw 500 strokes on a page of ${strokes}`,
        REPEAT,
        opened,
        async ({ backend, page }) => {
          page.edit().drawingLayer().addStrokes(lines);
          await backend.save();
        },
        memory,
      ),
    [`page.changes.${strokes}`]: (memory) =>
      measure(
        `read what 1 stroke changed on a page of ${strokes}`,
        REPEAT,
        async () => {
          const { page } = await opened();
          const seen = page.version;
          page.edit().drawingLayer().addStrokes([line]);
          return { page, seen };
        },
        async ({ page, seen }) => {
          if (shown(page.changesSince(seen)).strokes !== 1) {
            throw new Error("the stroke is not shown");
          }
        },
        memory,
      ),
  };
}

function listScenario(items: number): Run {
  return (memory) =>
    measure(
      `list ${items} items with metadata and read every name`,
      REPEAT,
      async () => client(BenchCloud.seed({ items, pages: [] })),
      async (api) => {
        let named = 0;
        for (const { metadata } of (await api.listItems()).items) {
          named += metadata.name.length > 0 ? 1 : 0;
        }
        if (named !== items) {
          throw new Error(`listed ${named} of ${items}`);
        }
      },
      memory,
    );
}

const scenarios: Record<string, Run> = {
  ...Object.assign({}, ...PAGE_SIZES.map(pageScenarios)),
  "list.1400": listScenario(1400),
  "list.5000": listScenario(5000),
};

const wasmPath = join(repo, "js/wasm/rmapi_wasm_bg.wasm");
const cloudPath = join(repo, "js/wasm-testing/rmapi_testing_bg.wasm");

if (one === undefined) {
  await init(readFileSync(wasmPath));
  const pages = mkdtempSync(join(tmpdir(), "rmapi-bench-"));
  for (const strokes of PAGE_SIZES) {
    writeFileSync(join(pages, `${strokes}.rm`), drawn(strokes));
  }
  const results: Figures[] = [];
  console.log(
    "| scenario | wall | cpu | calls down | calls up | core memory |",
  );
  console.log("|---|---|---|---|---|---|");
  for (const name of Object.keys(scenarios)) {
    if (!name.startsWith(only)) {
      continue;
    }
    const child = spawnSync(
      process.execPath,
      [import.meta.filename, `--scenario=${name}`, `--pages=${pages}`],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );
    if (child.status !== 0) {
      console.error(`${name} failed`);
      console.error(child.stderr);
      continue;
    }
    const figures = JSON.parse(child.stdout.trim()) as Figures;
    results.push(figures);
    console.log(
      `| ${figures.scenario} | ${figures.wall_ms.toFixed(2)} ms | ${figures.cpu_ms.toFixed(2)} ms | ${figures.down} | ${figures.up} | ${(figures.wasm_bytes / 1024 / 1024).toFixed(1)} MB |`,
    );
  }
  rmSync(pages, { recursive: true });
  if (out !== undefined) {
    writeFileSync(out, JSON.stringify(results, null, 2));
  }
} else {
  const run = scenarios[one];
  if (run === undefined) {
    throw new Error(`no scenario ${one}`);
  }
  await init(readFileSync(wasmPath));
  await initCloud(readFileSync(cloudPath));
  // loaded already, so this hands back the module's exports
  const { memory } = await glue.default();
  countCalls();
  console.log(JSON.stringify(await run(() => memory.buffer.byteLength)));
}
