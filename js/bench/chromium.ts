/**
 * runs every scenario in headless Chromium, a fresh browser
 * each, and writes the results as json
 *
 * Playwright is not a dependency of this package: install it anywhere and
 * name it with `PLAYWRIGHT`, which is imported as given.
 *
 * `PLAYWRIGHT=/some/dir/node_modules/playwright/index.mjs bun bench/chromium.ts [out.json] [--only=<prefix>]`
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { extname, join, normalize } from "node:path";
import { scenarios } from "./scenarios.js";

interface Page {
  goto(url: string): Promise<unknown>;
  waitForFunction(
    body: string,
    arg: unknown,
    options: object,
  ): Promise<unknown>;
  evaluate(body: string): Promise<unknown>;
}
interface Browser {
  newPage(): Promise<Page>;
  close(): Promise<void>;
}
interface Playwright {
  chromium: { launch(options: object): Promise<Browser> };
}

const args = process.argv.slice(2);
const out = args.find((arg) => !arg.startsWith("--")) ?? "bench-chromium.json";
const only =
  args.find((arg) => arg.startsWith("--only="))?.slice("--only=".length) ?? "";
const repo = join(import.meta.dir, "../..");
const pagesDir = join(repo, "testdata/private/pages");
const outdir = join(import.meta.dir, "dist/browser");

const built = await Bun.build({
  entrypoints: [join(import.meta.dir, "browser.ts")],
  outdir,
  target: "browser",
  format: "esm",
  splitting: true,
});
if (!built.success) {
  throw new AggregateError(built.logs, "the browser bundle did not build");
}

const pageNames = readdirSync(pagesDir, { withFileTypes: true })
  // a directory per document; loose pages beside them are the Rust tests' own
  .filter((entry) => entry.isDirectory())
  .map(({ name }) => name)
  .sort()
  .flatMap((document) =>
    readdirSync(join(pagesDir, document))
      .filter((name) => name.endsWith(".rm"))
      .sort()
      .map((name) => `${document}/${name}`),
  );
const types: Record<string, string> = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".json": "application/json",
  ".wasm": "application/wasm",
};

// cross-origin isolated, so the page may call measureUserAgentSpecificMemory
const server = createServer((request, response) => {
  const path = normalize(new URL(request.url ?? "/", "http://x").pathname);
  let body: Buffer | string;
  if (path === "/") {
    body = '<!doctype html><script type="module" src="browser.js"></script>';
  } else if (path === "/pages.json") {
    body = JSON.stringify(pageNames);
  } else if (path === "/rmapi_wasm_bg.wasm") {
    body = readFileSync(join(import.meta.dir, "../wasm/rmapi_wasm_bg.wasm"));
  } else if (path === "/rmapi_testing_bg.wasm") {
    body = readFileSync(
      join(import.meta.dir, "../wasm-testing/rmapi_testing_bg.wasm"),
    );
  } else if (path.startsWith("/pages/")) {
    body = readFileSync(join(pagesDir, path.slice("/pages/".length)));
  } else {
    body = readFileSync(join(outdir, path));
  }
  response.writeHead(200, {
    "content-type":
      path === "/"
        ? "text/html"
        : (types[extname(path)] ?? "application/octet-stream"),
    "cross-origin-opener-policy": "same-origin",
    "cross-origin-embedder-policy": "require-corp",
  });
  response.end(body);
});
await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

const { PLAYWRIGHT } = process.env;
const { chromium } = (await import(PLAYWRIGHT ?? "playwright")) as Playwright;
const results: unknown[] = [];
for (const scenario of Object.keys(scenarios)) {
  if (!scenario.startsWith(only)) {
    continue;
  }
  for (const mode of ["time", "memory"]) {
    const browser = await chromium.launch({
      args: ["--enable-precise-memory-info", "--js-flags=--expose-gc"],
    });
    try {
      const page = await browser.newPage();
      await page.goto(
        `${origin}/?scenario=${encodeURIComponent(scenario)}&mode=${mode}`,
      );
      await page.waitForFunction(
        "window.benchResult !== undefined || window.benchError !== undefined",
        undefined,
        { timeout: 600_000, polling: 100 },
      );
      const error = await page.evaluate("window.benchError");
      const result = (await page.evaluate("window.benchResult")) as {
        median_ms?: number;
      };
      if (error !== undefined) {
        console.error(`${scenario} ${mode} failed: ${error}`);
      } else {
        results.push(result);
        console.error(
          `chromium ${scenario} ${mode}`,
          result.median_ms?.toFixed(2) ?? "",
        );
      }
    } finally {
      await browser.close();
    }
  }
}
server.close();
writeFileSync(out, JSON.stringify(results, null, 2));
