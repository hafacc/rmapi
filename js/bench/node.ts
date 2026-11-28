/**
 * one scenario, in node or bun, printed as one line of json
 *
 * `bun bench/node.ts <scenario> <time|memory>`, or the bundle
 * `bench/run.ts` builds of it under node (which needs `--expose-gc`)
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { type Platform, runScenario } from "./scenarios.js";

const [scenario = "", mode = "time"] = process.argv.slice(2);
const { RMAPI_REPO, RMAPI_BENCH_COMMITTED } = process.env;
const repo = resolve(RMAPI_REPO ?? join(import.meta.dirname, "../.."));
const pagesDir = join(repo, "testdata/private/pages");
const committedDir = join(repo, "testdata/rm");
const wasmPath = join(repo, "js/wasm/rmapi_wasm_bg.wasm");
const cloudPath = join(repo, "js/wasm-testing/rmapi_testing_bg.wasm");
const isBun = "Bun" in globalThis;

const platform: Platform = {
  name: isBun ? `bun ${process.versions.bun}` : `node ${process.version}`,
  async gc() {
    if (isBun) {
      (globalThis as unknown as { Bun: { gc(sync: boolean): void } }).Bun.gc(
        true,
      );
    } else {
      const gc = (globalThis as { gc?: () => void }).gc;
      if (gc === undefined) {
        throw new Error("run node with --expose-gc");
      }
      gc();
    }
    // lets finalizers free what they hold, such as wasm objects
    await new Promise((done) => setTimeout(done, 0));
  },
  memory() {
    const { rss, heapUsed, heapTotal, external, arrayBuffers } =
      process.memoryUsage();
    return {
      rss,
      heapUsed,
      heapTotal,
      external,
      arrayBuffers,
      maxRss: process.resourceUsage().maxRSS * 1024,
    };
  },
  async pages() {
    // the committed pages where the real ones are absent, as in CI, or asked for, as when
    // timing the baseline CI is compared with
    if (!existsSync(pagesDir) || RMAPI_BENCH_COMMITTED) {
      return readdirSync(committedDir)
        .filter((name) => name.endsWith(".rm"))
        .sort()
        .map((name) => ({
          name,
          bytes: new Uint8Array(readFileSync(join(committedDir, name))),
        }));
    }
    return (
      readdirSync(pagesDir, { withFileTypes: true })
        // a directory per document; loose pages beside them are the Rust tests' own
        .filter((entry) => entry.isDirectory())
        .map(({ name }) => name)
        .sort()
        .flatMap((document) =>
          readdirSync(join(pagesDir, document))
            .filter((name) => name.endsWith(".rm"))
            .sort()
            .map((name) => ({
              name: `${document}/${name}`,
              bytes: new Uint8Array(
                readFileSync(join(pagesDir, document, name)),
              ),
            })),
        )
    );
  },
};

const firstPage = (await platform.pages())[0]?.bytes ?? new Uint8Array();
const loadStart = performance.now();
const core = await import("./core.js");
await core.load(readFileSync(wasmPath));
const loaded = performance.now();
core.resolve(firstPage);
const firstCall = performance.now();
await core.loadCloud(readFileSync(cloudPath));

const result = await runScenario(scenario, mode as "time", core, platform);
console.log(
  JSON.stringify({
    ...result,
    load_ms: loaded - loadStart,
    first_call_ms: firstCall - loaded,
  }),
);
