/**
 * runs every scenario, each in a process of its own, under
 * bun and node, and writes the results as json
 *
 * `bun bench/run.ts [out.json] [--runtimes=bun,node] [--only=<prefix>]`
 */
import { spawnSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { scenarios } from "./scenarios.js";

const args = process.argv.slice(2);
const out = args.find((arg) => !arg.startsWith("--")) ?? "bench-results.json";
const option = (name: string): string | undefined =>
  args.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
const runtimes = (option("runtimes") ?? "bun,node").split(",");
const only = option("only") ?? "";
const repo = join(import.meta.dir, "../..");

const built = await Bun.build({
  entrypoints: [join(import.meta.dir, "node.ts")],
  outdir: join(import.meta.dir, "dist"),
  target: "node",
  format: "esm",
  splitting: true,
});
if (!built.success) {
  throw new AggregateError(built.logs, "the bench bundle did not build");
}
const bundle = join(import.meta.dir, "dist/node.js");

const commands: Record<string, string[]> = {
  bun: [process.execPath, bundle],
  node: ["node", "--expose-gc", bundle],
};

const results: unknown[] = [];
for (const runtime of runtimes) {
  for (const scenario of Object.keys(scenarios)) {
    if (!scenario.startsWith(only)) {
      continue;
    }
    for (const mode of ["time", "memory"]) {
      const [command = "", ...rest] = commands[runtime] ?? [];
      const child = spawnSync(command, [...rest, scenario, mode], {
        encoding: "utf8",
        env: { ...process.env, RMAPI_REPO: repo },
        maxBuffer: 64 * 1024 * 1024,
      });
      if (child.status !== 0) {
        console.error(`${runtime} ${scenario} ${mode} failed`);
        console.error(child.stderr);
        continue;
      }
      const line = child.stdout.trim();
      if (line) {
        const result = JSON.parse(line) as { median_ms?: number };
        results.push(result);
        console.error(
          `${runtime} ${scenario} ${mode}`,
          result.median_ms?.toFixed(2) ?? "",
        );
      }
    }
  }
}
writeFileSync(out, JSON.stringify(results, null, 2));
