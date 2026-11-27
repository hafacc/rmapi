/**
 * checks a benchmark run against `bench/baseline.json`, failing on a large regression, on a
 * baseline figure the run did not produce, and on a figure with no baseline
 *
 * Figures are relative, so a slower machine does not read as a regression: each benchmark
 * is divided by the `calibration` one from the same run.
 *
 * ```sh
 * cargo +nightly bench --manifest-path bench/core/Cargo.toml | tee core.txt
 * bun bench/compare.ts core core.txt [--out=core.json] [--write]
 * ```
 *
 * `--write` replaces the baseline with this run's figures instead of checking. A check also
 * fails when an edit on a larger page costs more than `SCALING` allows against the same edit
 * on a smaller one in the same run.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

interface Baseline {
  /** how many times its baseline a figure may grow before the check fails */
  tolerance: number;
  core: Record<string, number>;
}

const BASELINE = join(import.meta.dir, "baseline.json");
/**
 * pairs of core benchmarks of one edit on a smaller and a larger page, with how many times
 * the smaller one's figure the larger one's may be: an edit should cost about the same on a
 * page of any size, and deleting a run from its start a little more per character on a
 * longer one, whose benchmark deletes eight times as many; writing edited text ten times as
 * long should cost about ten times as much, not the hundred a sort of every character gave
 */
const SCALING: [string, string, number][] = [
  ["add_stroke_at_end_100", "add_stroke_at_end_5000", 3],
  ["add_stroke_in_middle_100", "add_stroke_in_middle_5000", 3],
  ["erase_gesture_of_50_on_100", "erase_gesture_of_50_on_5000", 3],
  ["add_stroke_and_pull_changes_100", "add_stroke_and_pull_changes_5000", 3],
  ["keystroke_on_500_characters", "keystroke_on_5000_characters", 3],
  ["delete_forward_of_2500_characters", "delete_forward_of_20000_characters", 64],
  [
    "to_bytes_of_edited_text_of_5000_characters",
    "to_bytes_of_edited_text_of_50000_characters",
    20,
  ],
];

const args = process.argv.slice(2);
const positional = args.filter((arg) => !arg.startsWith("--"));
const [kind = "", input = ""] = positional;
const option = (name: string): string | undefined =>
  args.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
const writing = args.includes("--write");

/**
 * every benchmark's time per iteration, in nanoseconds, by its name, from what
 * `cargo +nightly bench` printed: `test <name> ... bench: <ns> ns/iter (+/- <ns>)`
 */
function benchTimes(path: string): Record<string, number> {
  const line = /^test (\S+)\s+\.\.\. bench:\s+([\d,.]+) ns\/iter/;
  const times: Record<string, number> = {};
  for (const text of readFileSync(path, "utf8").split("\n")) {
    const [, name, time] = line.exec(text) ?? [];
    if (name !== undefined && time !== undefined) {
      times[name] = Number(time.replaceAll(",", ""));
    }
  }
  return times;
}

function coreFigures(path: string): Record<string, number> {
  const times = benchTimes(path);
  const calibration = times["calibration"];
  if (calibration === undefined) {
    throw new Error(`no calibration benchmark in ${path}`);
  }
  const figures: Record<string, number> = {};
  for (const [id, time] of Object.entries(times)) {
    if (id !== "calibration") {
      figures[id] = time / calibration;
    }
  }
  return figures;
}

/** the larger benchmark of each `SCALING` pair that grew past its allowance, or is missing */
function unscaledEdits(figures: Record<string, number>): string[] {
  const unscaled: string[] = [];
  for (const [small, large, allowed] of SCALING) {
    const [smallFigure, largeFigure] = [figures[small], figures[large]];
    const growth =
      smallFigure === undefined || largeFigure === undefined
        ? undefined
        : largeFigure / smallFigure;
    console.log(
      `${growth === undefined || growth > allowed ? "UNSCALED " : "ok       "} ${large}: ${
        growth === undefined ? "not measured" : `${growth.toFixed(2)}x ${small}`
      }, at most ${allowed}x`,
    );
    if (growth === undefined || growth > allowed) {
      unscaled.push(large);
    }
  }
  return unscaled;
}

if (kind !== "core" || input === "") {
  console.error("usage: bun bench/compare.ts core <bench output>");
  process.exit(2);
}

const figures = coreFigures(input);
const baseline = JSON.parse(readFileSync(BASELINE, "utf8")) as Baseline;

if (writing) {
  baseline[kind] = Object.fromEntries(
    Object.entries(figures)
      .sort(([left], [right]) => (left < right ? -1 : 1))
      .map(([id, value]) => [id, Number(value.toPrecision(4))]),
  );
  writeFileSync(BASELINE, `${JSON.stringify(baseline, null, 2)}\n`);
  console.log(`wrote ${Object.keys(figures).length} ${kind} figures to ${BASELINE}`);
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
  const unscaled = unscaledEdits(figures);
  if (unscaled.length > 0) {
    console.error(
      `these edits cost too much more on the larger page: ${unscaled.join(", ")}`,
    );
  }
  if (
    regressed > 0 ||
    unmeasured.length > 0 ||
    unknown.length > 0 ||
    unscaled.length > 0
  ) {
    process.exit(1);
  }
}
