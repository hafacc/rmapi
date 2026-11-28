/**
 * the page codec on every committed page: each writes back byte for byte,
 * shows what the decoder's fixture says, and resolves its strokes in order
 */
import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  type Highlight,
  Page,
  type PageChange,
  type PageChanges,
  type PageText,
  type Shown,
  type Stroke,
} from "./index.js";
import { strokeIds } from "./test-support.js";

const testdata = join(import.meta.dir, "../../testdata");
const committed = join(testdata, "rm");
const privatePages = join(testdata, "private/pages");

/** pages whose order differs from a sort without erased neighbors */
const erasedNeighbors = new Map<string, string[]>([
  ["compacted-tombstone.rm", ["1:18", "1:30", "1:23"]],
  ["tombstone-anchor.rm", ["1:1", "1:4", "2:3"]],
]);

function committedPages(): [string, Uint8Array][] {
  return readdirSync(committed)
    .filter((name) => name.endsWith(".rm"))
    .sort()
    .map((name) => [name, new Uint8Array(readFileSync(join(committed, name)))]);
}

function privatePagesPresent(): [string, Uint8Array][] {
  if (!existsSync(privatePages)) {
    return [];
  } else {
    return readdirSync(privatePages, { recursive: true, encoding: "utf8" })
      .filter((name) => name.endsWith(".rm"))
      .sort()
      .map((name): [string, Uint8Array] => [
        name,
        new Uint8Array(readFileSync(join(privatePages, name))),
      ]);
  }
}

function parsed(bytes: Uint8Array): Page | undefined {
  try {
    return Page.parse(bytes);
  } catch {
    return undefined;
  }
}

const view = new DataView(new ArrayBuffer(8));

function f32(value: number): string {
  view.setFloat32(0, value, true);
  return view.getUint32(0, true).toString(16).padStart(8, "0");
}

function f64(value: number): string {
  view.setFloat64(0, value, true);
  return view.getBigUint64(0, true).toString(16).padStart(16, "0");
}

function hex(text: string): string {
  return `x${[...new TextEncoder().encode(text)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("")}`;
}

function optional<T>(value: T | undefined, show: (value: T) => string): string {
  return value === undefined ? "-" : show(value);
}

function place(slot: bigint): bigint {
  return slot & 0xffff_ffffn;
}

function formats(codes: [number, number][]): string {
  return `[${codes.map(([offset, code]) => `${offset}:${code}`).join(" ")}]`;
}

function shown(item: Shown): string {
  switch (item.kind) {
    case "layer":
      return `layer ${item.layer}`;
    case "stroke":
      return `stroke ${place(item.stroke.slot)}`;
    case "highlight":
      return `highlight ${place(item.highlight.slot)}`;
    case "text":
      return `text ${place(item.slot)}`;
  }
}

function text(whole: PageText): string {
  const styles = whole.styles.map((style) => optional(style, String));
  return `${hex(whole.text)} ${formats(whole.formats)} [${styles.join(" ")}] ${f64(whole.x)} ${f64(whole.y)} ${f32(whole.width)}`;
}

/** a step as the decoder's fixtures write it */
function step(change: PageChange): string {
  switch (change.kind) {
    case "layerAdd":
      return `layerAdd ${change.parent} ${change.index} ${change.layer}`;
    case "layerSet":
      return `layerSet ${change.layer} ${optional(change.label, hex)} ${optional(change.visible, String)}`;
    case "strokeAdd":
      return `strokeAdd ${change.layer} ${change.index} ${place(change.stroke.slot)}`;
    case "highlightAdd":
      return `highlightAdd ${change.layer} ${change.index} ${place(change.highlight.slot)}`;
    case "textItemAdd":
      return `textItemAdd ${change.layer} ${change.index} ${place(change.slot)}`;
    case "itemRemove":
      return `itemRemove ${change.layer} ${change.index}`;
    case "layerReset":
      return `layerReset ${change.layer} [${change.items.map(shown).join(", ")}]`;
    case "textSplice":
      return `textSplice ${change.start} ${change.removed} ${hex(change.inserted)} ${formats(change.formats)}`;
    case "textReset":
      return `textReset ${optional(change.text, text)}`;
    case "paragraphStyle":
      return `paragraphStyle ${change.paragraph} ${optional(change.style, String)}`;
    case "scene":
      return `scene ${optional(change.currentLayer, String)} ${optional(change.backgroundVisible, String)} ${optional(change.rootDocumentVisible, String)} ${optional(change.paperSize, ([width, height]) => `${width}x${height}`)}`;
  }
}

function stroke(read: Stroke): string[] {
  if (read.erased) {
    return [`stroke ${place(read.slot)} erased`];
  } else {
    const bounds = optional(read.bounds, ({ minX, minY, maxX, maxY }) =>
      [minX, minY, maxX, maxY].map(f32).join(","),
    );
    const head = `stroke ${place(read.slot)} ${read.id} ${read.pen} ${read.color} ${optional(read.colorRgba, (rgba) => rgba.toString(16).padStart(8, "0"))} ${f64(read.thicknessScale)} ${f32(read.startingLength)} ${read.encoding === "float" ? 1 : 2} ${bounds} ${read.pointCount}`;
    const points = read.storedPoints();
    const lines = [head];
    for (let at = 0; at < points.length; at += 6) {
      lines.push(` ${[...points.subarray(at, at + 6)].map(f32).join(" ")}`);
    }
    return lines;
  }
}

function highlight(read: Highlight): string {
  if (read.erased) {
    return `highlight ${place(read.slot)} erased`;
  } else {
    const rectangles = read
      .rectangles()
      .map(({ x, y, width, height }) =>
        [x, y, width, height].map(f64).join(","),
      );
    return `highlight ${place(read.slot)} ${read.id} ${read.color} ${optional(read.colorRgba, (rgba) => rgba.toString(16).padStart(8, "0"))} ${optional(read.start, String)} ${optional(read.length, String)} ${hex(read.text)} [${rectangles.join(" ")}]`;
  }
}

/** changes as the text of a decoder fixture */
function fixture(changes: PageChanges): string {
  const lines = [
    `page ${changes.version.number} ${changes.reset}`,
    ...[...changes].map(step),
    ...[...changes.strokes].flatMap(stroke),
    ...[...changes.highlights].map(highlight),
  ];
  return `${lines.join("\n")}\n`;
}

describe("committed pages", () => {
  for (const [name, bytes] of committedPages()) {
    const page = parsed(bytes);
    if (page === undefined) {
      continue;
    }

    test(`${name} writes back byte for byte`, () => {
      expect(page.toBytes()).toEqual(bytes);
    });

    if (page.legacyVersion === undefined) {
      test(`${name} shows what its decoder fixture says`, () => {
        const stem = name.slice(0, -".rm".length);
        const expected = readFileSync(
          join(testdata, "views", `${stem}.txt`),
          "utf8",
        );
        expect(fixture(page.changesSince())).toBe(expected);
      });
    }

    const expected = erasedNeighbors.get(name);
    if (expected !== undefined) {
      test(`${name} orders strokes beside erased neighbors`, () => {
        expect(strokeIds(page)).toEqual(expected);
      });
    }
  }

  test("enough of them read", () => {
    expect(
      committedPages().filter(([, bytes]) => parsed(bytes) !== undefined)
        .length,
    ).toBeGreaterThan(20);
  });
});

const real = privatePagesPresent();
describe.skipIf(real.length === 0)("private pages", () => {
  test("every page that reads writes back byte for byte", () => {
    let read = 0;
    for (const [name, bytes] of real) {
      const page = parsed(bytes);
      if (page !== undefined) {
        expect(page.toBytes(), name).toEqual(bytes);
        read += 1;
      }
    }
    expect(read).toBeGreaterThan(0);
  });
});
