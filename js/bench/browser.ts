/**
 * one scenario in a browser page, reading its parameters from
 * the page's query and leaving the result on `window.benchResult`; driven by
 * `bench/chromium.ts`
 */
import { type Platform, type Result, runScenario } from "./scenarios.js";

interface ChromeMemory {
  usedJSHeapSize: number;
  totalJSHeapSize: number;
}

const query = new URLSearchParams(location.search);
const scenario = query.get("scenario") ?? "";
const mode = (query.get("mode") ?? "time") as "time" | "memory";

const platform: Platform = {
  name: `chromium ${/Chrome\/([\d.]+)/.exec(navigator.userAgent)?.[1] ?? ""}`,
  async gc() {
    (globalThis as { gc?: () => void }).gc?.();
    await new Promise((done) => setTimeout(done, 0));
  },
  memory() {
    const memory = (performance as { memory?: ChromeMemory }).memory;
    return {
      jsHeap: memory?.usedJSHeapSize ?? 0,
      jsHeapTotal: memory?.totalJSHeapSize ?? 0,
    };
  },
  async pages() {
    const names = (await (await fetch("pages.json")).json()) as string[];
    return await Promise.all(
      names.map(async (name) => ({
        name,
        bytes: new Uint8Array(
          await (await fetch(`pages/${name}`)).arrayBuffer(),
        ),
      })),
    );
  },
};

async function main(): Promise<Result> {
  const pages = await platform.pages();
  const loadStart = performance.now();
  const core = await import("./core.js");
  await core.load(new URL("rmapi_wasm_bg.wasm", location.href));
  const loaded = performance.now();
  core.resolve(pages[0]?.bytes ?? new Uint8Array());
  const firstCall = performance.now();
  await core.loadCloud(new URL("rmapi_testing_bg.wasm", location.href));
  const result = await runScenario(scenario, mode, core, platform);
  if (mode === "memory") {
    const measure = (
      performance as {
        measureUserAgentSpecificMemory?: () => Promise<{ bytes: number }>;
      }
    ).measureUserAgentSpecificMemory;
    // headless Chromium can refuse it even when cross-origin isolated
    const bytes = await measure
      ?.call(performance)
      .then(({ bytes }) => bytes)
      .catch(() => undefined);
    if (bytes !== undefined) {
      result.memory_steady = { ...result.memory_steady, uaSpecific: bytes };
    }
  }
  return {
    ...result,
    load_ms: loaded - loadStart,
    first_call_ms: firstCall - loaded,
  };
}

const target = globalThis as { benchResult?: unknown; benchError?: string };
main().then(
  (result) => {
    target.benchResult = result;
  },
  (error: unknown) => {
    target.benchError = String(error);
  },
);
