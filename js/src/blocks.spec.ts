/**
 * the low-level page: blocks written back byte for byte, what they resolve
 * to, version 3 and 5 pages, and the structured errors of a damaged page
 */
import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  AuthorError,
  blocks,
  EditError,
  LayerError,
  LegacyPage,
  MAX_BLOCKS,
  MAX_NESTING,
  MAX_TEXT_CHARS,
  MergeError,
  Page,
  ReadError,
  ResolveError,
  TextError,
} from "./index.js";
import { wasm } from "./wasm.js";

const rm = join(import.meta.dir, "../../testdata/rm");
const install = "495ba59f-c943-4b61-a1b6-f2c49a4dbe0f";

function committed(name: string): Uint8Array {
  return new Uint8Array(readFileSync(join(rm, name)));
}

const version6 = readdirSync(rm).filter(
  (name) => name.endsWith(".rm") && !name.startsWith("version-"),
);

function thrown(run: () => unknown): unknown {
  try {
    run();
  } catch (error) {
    return error;
  }
  throw new Error("nothing thrown");
}

describe("blocks", () => {
  test("every committed page reads as blocks and writes back as it was", () => {
    expect(version6.length).toBeGreaterThan(20);
    for (const name of version6) {
      const bytes = committed(name);
      const page = blocks.BlocksPage.read(bytes);
      expect(page.header.length).toBe(blocks.HEADER_LENGTH);
      expect(page.toBytes()).toEqual(bytes);
      expect(Page.parse(bytes).toBlocks().toBytes()).toEqual(bytes);
      const copied = new blocks.BlocksPage(
        structuredClone(page.blocks),
      ).toBytes();
      expect(copied.subarray(blocks.HEADER_LENGTH)).toEqual(
        bytes.subarray(
          blocks.HEADER_LENGTH,
          bytes.length - page.trailing.length,
        ),
      );
    }
  });

  test("a scene shows the strokes the page shows", () => {
    const bytes = committed("crdt-example.rm");
    const page = Page.parse(bytes);
    const scene = blocks.BlocksPage.read(bytes).resolve();
    const layers = scene.layers();
    expect(layers.map((layer) => layer.label)).toEqual(
      page.layers().map((layer) => layer.name),
    );
    const strokes = page
      .layers()
      .reduce((sum, layer) => sum + layer.strokes().length, 0);
    expect([...scene.strokes()].length).toBe(strokes);
    expect(
      blocks.BlocksPage.read(bytes).sequence(blocks.ROOT).length,
    ).toBeGreaterThanOrEqual(layers.length);
  });

  test("a paragraph's formats are at numbered characters of its text", () => {
    const scene = blocks.BlocksPage.read(
      committed("tablet-formats.rm"),
    ).resolve();
    const formats = scene.text?.paragraphs.flatMap(({ text, formats }) =>
      formats.map(([before, code]) => [text.slice(0, before).length, code]),
    );
    expect(formats).toEqual([
      [1, 1],
      [5, 2],
      [10, 3],
      [16, 4],
    ]);
  });

  test("a stroke's points change through its blocks", () => {
    const page = blocks.BlocksPage.read(committed("crdt-example.rm"));
    const stroke = page.blocks.find(
      (block) =>
        block.body.type === "stroke" &&
        block.body.value.item.value !== undefined,
    );
    if (stroke?.body.type !== "stroke") throw new Error("no stroke");
    const value = stroke.body.value.item.value;
    if (value === undefined) throw new Error("an erased stroke");
    value.points.value[0]!.x = -0;
    value.pen = 17;
    const moved = Page.fromBlocks(page);
    expect(moved.toBytes()).toEqual(page.toBytes());
    const again = blocks.BlocksPage.read(moved.toBytes());
    const read = again.blocks.find(
      (block) =>
        block.body.type === "stroke" &&
        block.body.value.item.value !== undefined,
    );
    if (read?.body.type !== "stroke") throw new Error("no stroke");
    expect(Object.is(read.body.value.item.value?.points.value[0]?.x, -0)).toBe(
      true,
    );
    expect(read.body.value.item.value?.pen).toBe(17);
  });

  test("an author table row names its install", () => {
    const row = blocks.authorId(install, 3);
    expect(row.author).toBe(3);
    expect(blocks.authorInstall(row)).toBe(install);
  });

  test("a page spells out the core's limits", () => {
    expect([MAX_NESTING, MAX_BLOCKS, MAX_TEXT_CHARS]).toEqual(
      Array.from(wasm.pageLimits()),
    );
  });
});

describe("damage", () => {
  test("a stroke placed twice is a page that shows nothing, and says why", () => {
    const page = blocks.BlocksPage.read(committed("crdt-example.rm"));
    const index = page.blocks.findIndex(
      (block) => block.body.type === "stroke",
    );
    const stroke = page.blocks[index]!;
    page.blocks.splice(index, 0, structuredClone(stroke));
    if (stroke.body.type !== "stroke") throw new Error("no stroke");
    const { parentId, item } = stroke.body.value;

    const error = thrown(() => page.resolve());
    expect(error).toBeInstanceOf(ResolveError);
    const resolve = error as ResolveError;
    expect(resolve.reason).toBe("duplicateItem");
    expect(resolve.sequence).toEqual({ kind: "node", node: parentId });
    expect(resolve.item).toEqual(item.itemId);

    const damaged = Page.fromBlocks(page);
    expect(damaged.readOnly).toBe(true);
    expect(damaged.damage).toBeInstanceOf(ResolveError);
    expect(damaged.damage?.reason).toBe("duplicateItem");
    expect(damaged.damage?.item).toEqual(item.itemId);
    const edit = thrown(() => damaged.editAs(install).drawingLayer());
    expect(edit).toBeInstanceOf(EditError);
    expect((edit as EditError).reason).toBe("readOnly");
  });

  test("a read names what it found", () => {
    const notRm = thrown(() => Page.parse(new Uint8Array(50).fill(104)));
    expect(notRm).toBeInstanceOf(ReadError);
    expect((notRm as ReadError).reason).toBe("notRm");
    expect((notRm as ReadError).header).toEqual(new Uint8Array(43).fill(104));
    const header = new TextEncoder().encode(
      "reMarkable .lines file, version=9".padEnd(43),
    );
    const unsupported = thrown(() => Page.parse(header)) as ReadError;
    expect(unsupported.reason).toBe("unsupportedVersion");
    expect(unsupported.version).toBe("9");
  });

  test("a merge names the item, the part or the author it cannot merge", () => {
    const merge = (name: string) =>
      thrown(() =>
        Page.parse(committed(`merge-${name}-ours.rm`)).merge(
          Page.parse(committed(`merge-${name}-theirs.rm`)),
        ),
      ) as MergeError;
    const values = merge("live-values");
    expect(values).toBeInstanceOf(MergeError);
    expect(values.reason).toBe("values");
    expect(values.sequence?.kind).toBe("node");
    expect(values.item).toEqual({ author: 1, counter: 14n });
    expect(merge("unknown-block").part).toEqual({ kind: "unknown" });
    expect(merge("scene-info-tail").part).toEqual({ kind: "sceneInfo" });
    const moved = merge("moved-author");
    expect(moved.reason).toBe("authors");
    expect(moved.error).toBeInstanceOf(AuthorError);
    expect((moved.error as AuthorError).reason).toBe("moved");
    expect(typeof (moved.error as AuthorError).uuid).toBe("string");
    expect(moved.cause).toBe(moved.error);
  });

  test("an edit names its slot and range", () => {
    const page = Page.blank("RM110");
    const editor = page.editAs(install);
    const layer = thrown(() => editor.drawingLayer().erase([987654321n]));
    expect(layer).toBeInstanceOf(LayerError);
    expect((layer as LayerError).reason).toBe("slotNotFound");
    expect((layer as LayerError).slot).toBe(987654321n);
    const text = editor.textOrCreate("RM110");
    text.insert(0, "abc");
    const range = thrown(() => text.erase(2, 9)) as TextError;
    expect(range).toBeInstanceOf(TextError);
    expect(range.reason).toBe("badTextRange");
    expect([range.start, range.end, range.endOfText]).toEqual([2, 9, 3]);
  });
});

describe("legacy", () => {
  test("a version 3 or 5 page reads as its layers and writes back as it was", () => {
    for (const [name, version] of [
      ["version-3.rm", 3],
      ["version-5.rm", 5],
    ] as const) {
      const bytes = committed(name);
      const page = Page.parse(bytes);
      const legacy = page.legacy();
      expect(legacy?.version).toBe(version);
      expect(legacy?.toBytes()).toEqual(bytes);
      expect(page.toBlocks().blocks).toEqual([]);
    }
    expect(Page.blank("RM110").legacy()).toBeUndefined();
  });

  test("a page made new reads back with its strokes", () => {
    const made = new LegacyPage(5, [
      {
        strokes: [
          {
            pen: 2,
            color: 0,
            reserved: 0,
            width: 2,
            reservedV5: 7,
            points: [
              { x: 1, y: 2, speed: 3, direction: 4, width: 5, pressure: 0.5 },
            ],
          },
        ],
      },
    ]);
    const read = Page.parse(made.toBytes());
    expect(read.legacyVersion).toBe(5);
    expect(read.legacy()?.layers).toEqual(made.layers);
    expect(read.layers()[0]?.strokes().length).toBe(1);
  });

  test("hands out copies of a page's header and trailing bytes", () => {
    const page = blocks.BlocksPage.read(Page.blank("RM110").toBytes());
    const bytes = page.toBytes();
    page.header.fill(0);
    page.trailing.fill(0);
    expect(page.header).not.toEqual(new Uint8Array(page.header.length));
    expect(page.toBytes()).toEqual(bytes);
  });
});
