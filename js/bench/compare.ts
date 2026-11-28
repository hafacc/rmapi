/**
 * checks a run of `bench/run.ts` against `bench/baseline.json`, failing on a large
 * regression, on a baseline figure the run did not produce, and on a figure with no baseline
 *
 * Figures are relative, so a slower machine does not read as a regression: each scenario is
 * divided by the `calibration` scenario on the same runtime.
 *
 * ```sh
 * bun bench/run.ts results.json
 * bun bench/compare.ts js results.json [--out=js.json] [--write]
 * ```
 *
 * `--write` replaces the baseline with this run's figures instead of checking.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

interface Baseline {
  /** how many times its baseline a figure may grow before the check fails */
  tolerance: number;
  js: Record<string, number>;
}

interface Row {
  platform: string;
  scenario: string;
  mode: string;
  median_ms?: number;
}

const BASELINE = join(import.meta.dir, "baseline.json");

const args = process.argv.slice(2);
const positional = args.filter((arg) => !arg.startsWith("--"));
const [kind = "", input = ""] = positional;
const option = (name: string): string | undefined =>
  args.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
const writing = args.includes("--write");

function jsFigures(path: string): Record<string, number> {
  const rows = JSON.parse(readFileSync(path, "utf8")) as Row[];
  const times = rows.filter(
    (row) => row.mode === "time" && row.median_ms !== undefined,
  );
  const runtime = (platform: string): string => platform.split(" ")[0] ?? "";
  const median = (platform: string, scenario: string) =>
    times.find((row) => row.platform === platform && row.scenario === scenario)
      ?.median_ms;
  const figures: Record<string, number> = {};
  for (const row of times) {
    const calibration = median(row.platform, "calibration");
    if (
      row.scenario !== "calibration" &&
      calibration !== undefined &&
      calibration > 0 &&
      row.median_ms !== undefined
    ) {
      figures[`${runtime(row.platform)} ${row.scenario}`] =
        row.median_ms / calibration;
    }
  }
  return figures;
}

if (kind !== "js" || input === "") {
  console.error("usage: bun bench/compare.ts js <results.json>");
  process.exit(2);
}

const figures = jsFigures(input);
const baseline = JSON.parse(readFileSync(BASELINE, "utf8")) as Baseline;

if (writing) {
  baseline[kind] = Object.fromEntries(
    Object.entries(figures)
      .sort(([left], [right]) => (left < right ? -1 : 1))
      .map(([id, value]) => [id, Number(value.toPrecision(4))]),
  );
  writeFileSync(BASELINE, `${JSON.stringify(baseline, null, 2)}\n`);
  console.log(
    `wrote ${Object.keys(figures).length} ${kind} figures to ${BASELINE}`,
  );
} else {
  const report: Record<
    string,
    { value: number; baseline?: number; growth?: number; regressed: boolean }
  > = {};
  let regressed = 0;
  for (const [id, value] of Object.entries(figures).sort()) {
    const expected = baseline[kind][id];
    const growth = expected === undefined ? undefined : value / expected;
    const worse = growth !== undefined && growth > baseline.tolerance;
    regressed += worse ? 1 : 0;
    report[id] = { value, baseline: expected, growth, regressed: worse };
    console.log(
      `${worse ? "REGRESSED" : growth === undefined ? "NEW      " : "ok       "} ${id}: ${value.toFixed(3)}${
        growth === undefined
          ? " (no baseline)"
          : ` against ${expected?.toFixed(3)}, ${growth.toFixed(2)}x`
      }`,
    );
  }
  const out = option("out");
  if (out !== undefined) {
    writeFileSync(out, `${JSON.stringify(report, null, 2)}\n`);
  }
  const unmeasured = Object.keys(baseline[kind])
    .filter((id) => figures[id] === undefined)
    .sort();
  const unknown = Object.keys(figures)
    .filter((id) => baseline[kind][id] === undefined)
    .sort();
  if (regressed > 0) {
    console.error(
      `${regressed} ${kind} figures grew more than ${baseline.tolerance}x their baseline`,
    );
  }
  if (unmeasured.length > 0) {
    console.error(
      `the run has no figure for these in the baseline: ${unmeasured.join(", ")}`,
    );
  }
  if (unknown.length > 0) {
    console.error(
      `the baseline has no figure for these; add them with --write: ${unknown.join(", ")}`,
    );
  }
  if (regressed > 0 || unmeasured.length > 0 || unknown.length > 0) {
    process.exit(1);
  }
}
