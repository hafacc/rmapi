/**
 * pages through wasm: what they show read from one buffer, every edit read
 * back as the change it made, and the client's calls that hold and write them
 */
import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  AlreadyOpenError,
  Client,
  Color,
  type DocumentRef,
  deviceScreens,
  displayRgb,
  FIRST_LAYER_NAME,
  isEraser,
  isHighlighter,
  type LayerId,
  type NewStroke,
  Page,
  type PageChanges,
  PageGeometry,
  type PageText,
  type PageTransform,
  type PageVersion,
  type PageView,
  Pen,
  penTool,
  pointSize,
  SessionToken,
  type StrokePoint,
  TextWidth,
} from "./index.js";
import {
  AUTH_HOST,
  FakeCloud,
  RAW_HOST,
  sessionToken,
  UPLOAD_HOST,
} from "./test-cloud.js";
import { strokeIds } from "./test-support.js";

const testdata = join(import.meta.dir, "../../testdata");
const install = "495ba59f-c943-4b61-a1b6-f2c49a4dbe0f";
const notebookId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000003";
const drawnPage = "cccccccc-dddd-4eee-8fff-000000000001";
const blankPage = "cccccccc-dddd-4eee-8fff-000000000002";

function committed(name: string): Uint8Array {
  return new Uint8Array(readFileSync(join(testdata, "rm", name)));
}

function failure(run: () => unknown): string {
  try {
    run();
    return "none";
  } catch (error) {
    return (error as Error).name;
  }
}

const curve: NewStroke = {
  pen: 17,
  color: 0,
  thicknessScale: 2,
  points: Float32Array.of(10, 20, 30, 40, 50, 60, 11.5, 21.25, 31, 41, 51, 61),
};

interface ShownLayer {
  label?: string;
  visible?: boolean;
  items: { kind: string; slot?: bigint; layer?: string }[];
}

/** what a reader of a page shows, kept in step by applying each change list */
class Mirror {
  layers = new Map<string, ShownLayer>();
  text: PageText | undefined;
  version: PageVersion | undefined;

  #layer(id: LayerId): ShownLayer {
    let layer = this.layers.get(String(id));
    if (layer === undefined) {
      layer = { items: [] };
      this.layers.set(String(id), layer);
    }
    return layer;
  }

  apply(changes: PageChanges): void {
    if (changes.reset) {
      this.layers.clear();
      this.text = undefined;
    }
    this.version = changes.version;
    for (const change of changes) {
      switch (change.kind) {
        case "layerAdd":
          this.#layer(change.parent).items.splice(change.index, 0, {
            kind: "layer",
            layer: String(change.layer),
          });
          break;
        case "layerSet": {
          const layer = this.#layer(change.layer);
          layer.label = change.label ?? layer.label;
          layer.visible = change.visible ?? layer.visible;
          break;
        }
        case "strokeAdd":
          this.#layer(change.layer).items.splice(change.index, 0, {
            kind: "stroke",
            slot: change.stroke.slot,
          });
          break;
        case "highlightAdd":
          this.#layer(change.layer).items.splice(change.index, 0, {
            kind: "highlight",
            slot: change.highlight.slot,
          });
          break;
        case "textItemAdd":
          this.#layer(change.layer).items.splice(change.index, 0, {
            kind: "text",
            slot: change.slot,
          });
          break;
        case "itemRemove":
          this.#layer(change.layer).items.splice(change.index, 1);
          break;
        case "layerReset":
          this.#layer(change.layer).items = change.items.map((item) => {
            switch (item.kind) {
              case "layer":
                return { kind: "layer", layer: String(item.layer) };
              case "stroke":
                return { kind: "stroke", slot: item.stroke.slot };
              case "highlight":
                return { kind: "highlight", slot: item.highlight.slot };
              default:
                return { kind: "text", slot: item.slot };
            }
          });
          break;
        case "textSplice":
          if (this.text !== undefined) {
            const { text } = this.text;
            this.text.text =
              text.slice(0, change.start) +
              change.inserted +
              text.slice(change.start + change.removed);
          }
          break;
        case "textReset":
          this.text = change.text;
          break;
        case "paragraphStyle":
          if (this.text !== undefined) {
            this.text.styles[change.paragraph] = change.style;
          }
          break;
        default:
          break;
      }
    }
  }

  follow(page: PageView): PageChanges {
    const changes = page.changesSince(this.version);
    this.apply(changes);
    return changes;
  }

  slots(layer: LayerId): bigint[] {
    return (this.layers.get(String(layer))?.items ?? []).flatMap((item) =>
      item.kind === "stroke" && item.slot !== undefined ? [item.slot] : [],
    );
  }
}

/** a mirror of everything shown, without the slots, which differ per reading */
function shape(mirror: Mirror): unknown {
  return [...mirror.layers.entries()].map(([id, { label, visible, items }]) => [
    id,
    label,
    visible,
    items.map(({ kind, layer }) => layer ?? kind),
  ]);
}

describe("reading a page", () => {
  test("shows layers, strokes and text as the page holds them", () => {
    const page = Page.parse(committed("crdt-example.rm"));
    const [layer] = page.layers();
    expect(layer).toMatchObject({ name: "Layer 1", visible: true });
    expect(String(layer?.id)).toBe("0:11");
    expect(strokeIds(page)).toEqual(["1:20", "1:21"]);
    const [stroke] = layer?.strokes() ?? [];
    expect(stroke).toMatchObject({ pen: 17, color: 0, encoding: "packed" });
    expect(page.stroke(stroke?.slot ?? 0n)?.slot).toBe(stroke?.slot);
    expect(layer?.contains(stroke?.slot ?? 0n)).toBe(true);
    expect(page.text()).toBeUndefined();
    expect(page.legacyVersion).toBeUndefined();
    expect(page.readOnly).toBe(false);

    const typed = Page.parse(committed("typed-width.rm"));
    expect(typed.text()?.text).toBeDefined();
    expect(typed.textWidth).toBe(TextWidth.Medium);
    expect(typed.paperSize).toEqual([1620, 2160]);
  });

  test("reads version 3 and 5 pages, which it cannot edit", () => {
    for (const name of ["version-3.rm", "version-5.rm"]) {
      const page = Page.parse(committed(name));
      expect(page.legacyVersion).toBe(name === "version-3.rm" ? 3 : 5);
      expect(page.readOnly).toBe(true);
      expect(strokeIds(page)).toEqual(["1:1"]);
      expect(failure(() => page.editAs(install).addLayer("x"))).toBe(
        "EditError",
      );
    }
  });

  test("places its points on the page as a reader shows it", () => {
    const page = Page.blank("RM110");
    expect(page.formatVersion).toBe(6);
    expect(page.screen).toEqual([1404, 1872]);
    expect(Page.blank("RM02A").screen).toEqual([1620, 2160]);
    const size = page.size("landscape");
    expect([size.width, size.height, size.pageHeight]).toEqual([
      1872, 1404, 1404,
    ]);
    const notebook = page.frame("portrait", "notebook") as PageTransform;
    expect(notebook.point(0, 100)).toEqual([702, 100]);
    expect(notebook.width(2)).toBe(2);
    const letter = page.frame("portrait", {
      width: 612,
      height: 792,
    }) as PageTransform;
    const [x, y] = letter.point(227, 227);
    expect(x).toBeCloseTo(378, 3);
    expect(y).toBeCloseTo(72, 3);
    const covered = letter.rectangle({
      x: 0,
      y: 227,
      width: -227,
      height: 227,
    });
    expect(covered.minX).toBeCloseTo(234, 3);
    expect(covered.maxY).toBeCloseTo(144, 3);
    const marked = letter.highlightRect({ x: 0, y: 0, width: 1404, height: 0 });
    expect(marked.maxX).toBeCloseTo(612, 3);
    const blank = PageGeometry.blank("RM110");
    expect(blank.formatVersion).toBe(6);
    expect(blank.screen).toEqual(page.geometry().screen);
    expect(blank.frame("portrait", "notebook")?.point(0, 100)).toEqual([
      702, 100,
    ]);
    expect(blank.size("portrait").pageHeight).toBe(1872);
    expect(page.frame("portrait", { width: 0, height: 792 })).toBeUndefined();

    const older = Page.parse(committed("version-5.rm"));
    expect(older.formatVersion).toBe(5);
    const turned = older.frame("landscape", "notebook") as PageTransform;
    const [turnedX, turnedY] = turned.point(0, 0);
    expect(turnedX).toBeCloseTo(0, 3);
    expect(turnedY).toBeCloseTo(older.screen[0], 3);
  });

  test("follows a page to the same thing a reset shows", () => {
    const page = Page.parse(committed("crdt-example.rm"));
    const mirror = new Mirror();
    expect(mirror.follow(page).reset).toBe(true);
    expect(page.changesSince(page.version).isEmpty).toBe(true);
    const editor = page.editAs(install);
    const layer = editor.addLayer("second");
    layer.addStrokes([curve, curve]);
    editor.layer(page.layers()[0]?.id as LayerId)?.rename("first");
    const changes = mirror.follow(page);
    expect(changes.reset).toBe(false);
    const fresh = new Mirror();
    fresh.apply(page.changesSince());
    expect(shape(mirror)).toEqual(shape(fresh));
  });

  test("names each failure", () => {
    expect(failure(() => Page.parse(new Uint8Array(4)))).toBe("ReadError");
    const live = (side: string) =>
      Page.parse(committed(`merge-live-values-${side}.rm`));
    const kept = live("ours");
    const before = kept.toBytes();
    expect(failure(() => kept.merge(live("theirs")))).toBe("MergeError");
    expect(kept.toBytes()).toEqual(before);
    const ours = committed("merge-compacted-run-ours.rm");
    const theirs = Page.parse(committed("merge-compacted-run-theirs.rm"));
    const merged = Page.parse(ours);
    merged.merge(theirs);
    expect(merged.toBytes()).toEqual(ours);
  });
});

describe("editing a page", () => {
  test("gives the rectangle everything on the page reaches", () => {
    const page = Page.blank("RM110");
    expect(page.contentBounds).toBeUndefined();
    page
      .editAs(install)
      .addLayer("ink")
      .addStrokes([
        {
          ...curve,
          points: Float32Array.of(0, 3000, 0, 40, 0, 0, 40, 100, 0, 40, 0, 0),
        },
      ]);
    expect(page.contentBounds).toEqual({
      minX: -5,
      minY: 95,
      maxX: 45,
      maxY: 3005,
    });
  });

  test("draws many strokes in one call and says where each shows", () => {
    const page = Page.blank("RM110");
    const editor = page.editAs(install);
    const mirror = new Mirror();
    mirror.follow(page);

    const layer = editor.addLayer("Layer 2");
    expect([...mirror.follow(page)].map(({ kind }) => kind)).toEqual([
      "layerSet",
      "layerAdd",
    ]);
    expect(mirror.layers.get(String(layer.id))?.label).toBe("Layer 2");

    const floats: NewStroke = {
      pen: 15,
      color: 6,
      encoding: "float",
      startingLength: 3.5,
      colorRgba: 0xff12_3456,
      points: Float32Array.of(1.5, 2.5, 3.5, 4.5, 5.5, 6.5),
    };
    const slots = layer.addStrokes([curve, floats, curve]);
    expect(new Set(slots).size).toBe(3);
    const drawn = mirror.follow(page);
    expect(
      [...drawn].map((change) => [
        change.kind,
        "index" in change && change.index,
      ]),
    ).toEqual([
      ["strokeAdd", 0],
      ["strokeAdd", 1],
      ["strokeAdd", 2],
    ]);
    expect([...drawn.strokes].map(({ slot }) => slot)).toEqual(slots);
    const [first, second] = page.layer(layer.id)?.strokes() ?? [];
    expect(first).toMatchObject({
      pen: 17,
      color: 0,
      thicknessScale: 2,
      startingLength: 0,
      encoding: "packed",
      pointCount: 2,
      colorRgba: undefined,
      bounds: { minX: 10, minY: 20, maxX: 11.5, maxY: 21.25 },
    });
    expect([...(first?.storedPoints() ?? [])]).toEqual([...curve.points]);
    expect(first?.pointBytes()).toHaveLength(2 * pointSize("packed"));
    expect(second).toMatchObject({
      pen: 15,
      color: 6,
      thicknessScale: 1,
      startingLength: 3.5,
      encoding: "float",
      colorRgba: 0xff12_3456,
    });
    expect([...(second?.storedPoints() ?? [])]).toEqual([...floats.points]);
    const [x, y, speed, width, direction, pressure] = floats.points;
    expect(second?.points()[0]).toEqual({
      x,
      y,
      speed,
      width,
      direction,
      pressure,
    } as StrokePoint);
    const floatBytes = second?.pointBytes() as Uint8Array;
    expect(floatBytes).toHaveLength(
      (second?.pointCount ?? 0) * pointSize("float"),
    );
    expect(new DataView(floatBytes.buffer).getFloat32(0, true)).toBe(
      floats.points[0] as number,
    );
    expect(String(first?.id)).toBe(`${install}:${first?.id?.counter}`);
    expect(first?.id?.install).toBe(install);

    // a packed point holds integers within its type's range
    const packed = layer.addStroke(
      { ...curve, points: Float32Array.of(1, 2, 70000, -5, 300.9, 12.7) },
      "start",
    );
    const [shown] = mirror.follow(page).strokes;
    expect(shown?.slot).toBe(packed);
    expect([...(shown?.storedPoints() ?? [])]).toEqual([
      1, 2, 65535, 0, 255, 12,
    ]);
    // and reads in real units: speed and width in quarters, direction and
    // pressure out of 255
    const [point] = shown?.points() ?? [];
    expect(point?.x).toBe(1);
    expect(point?.speed).toBe(65535 / 4);
    expect(point?.width).toBe(0);
    expect(point?.direction).toBeCloseTo(2 * Math.PI, 5);
    expect(point?.pressure).toBeCloseTo(12 / 255, 6);

    const between = layer.addStroke(curve, { after: slots[0] as bigint });
    mirror.follow(page);
    const [one, two, three] = slots as [bigint, bigint, bigint];
    expect(mirror.slots(layer.id)).toEqual([packed, one, between, two, three]);
    expect(
      Page.parse(page.toBytes())
        .layer(layer.id)
        ?.strokes()
        .map(({ id }) => String(id)),
    ).toEqual(
      page
        .layer(layer.id)
        ?.strokes()
        .map(({ id }) => String(id)),
    );
  });

  test("erases, highlights and sets layers", () => {
    const page = Page.blank("RM110");
    const editor = page.editAs(install);
    const first = editor.drawingLayer();
    const layer = editor.addLayer("Layer 2");
    const [kept, erased] = layer.addStrokes([curve, curve]);
    const mirror = new Mirror();
    mirror.follow(page);

    layer.erase([erased as bigint]);
    expect([...mirror.follow(page)]).toEqual([
      { kind: "itemRemove", layer: layer.id, index: 1 },
    ]);
    expect(mirror.slots(layer.id)).toEqual([kept as bigint]);
    expect(page.layer(layer.id)?.contains(erased as bigint)).toBe(true);

    const highlight = layer.addHighlight({
      start: 4,
      length: 6,
      color: 3,
      text: "marked",
      rectangles: [
        { x: 1, y: 2, width: 3, height: 4 },
        { x: 5, y: 6, width: 7, height: 8 },
      ],
    });
    const [marked] = [...mirror.follow(page)];
    const shown =
      marked?.kind === "highlightAdd" ? marked.highlight : undefined;
    expect(shown).toMatchObject({
      slot: highlight,
      start: 4,
      length: 6,
      color: 3,
      text: "marked",
      colorRgba: undefined,
      erased: false,
    });
    expect(shown?.rectangles()).toEqual([
      { x: 1, y: 2, width: 3, height: 4 },
      { x: 5, y: 6, width: 7, height: 8 },
    ]);
    expect(page.highlight(highlight)?.text).toBe("marked");

    layer.rename("sketch");
    layer.setVisible(false);
    const second = editor.addLayer("Layer 3");
    second.makeCurrent();
    expect([...mirror.follow(page)].at(-1)).toMatchObject({
      kind: "scene",
      currentLayer: second.id,
    });
    expect(
      page
        .layers()
        .map(({ id, name, visible, current }) => [
          String(id),
          name,
          visible,
          current,
        ]),
    ).toEqual([
      [String(first.id), "Layer 1", true, false],
      [String(layer.id), "sketch", false, false],
      [String(second.id), "Layer 3", true, true],
    ]);
    expect(editor.drawingLayer().id.equals(second.id)).toBe(true);

    // a stroke shown and erased within one list is marked, and holds nothing
    const seen = page.version;
    const gone = second.addStroke(curve);
    second.erase([gone]);
    const both = page.changesSince(seen);
    expect([...both].map(({ kind }) => kind)).toEqual([
      "strokeAdd",
      "itemRemove",
    ]);
    expect(both.strokes.at(0)).toMatchObject({ slot: gone, erased: true });
  });

  test("types, deletes and formats text", () => {
    const page = Page.blank("RM110");
    const editor = page.editAs(install);
    const mirror = new Mirror();
    mirror.follow(page);
    expect(editor.text()).toBeUndefined();

    const text = editor.textOrCreate("RM02A");
    expect([...mirror.follow(page)].at(-1)).toEqual({
      kind: "textReset",
      text: {
        text: "",
        formats: [],
        styles: [undefined],
        x: -468,
        y: 234,
        width: 936,
      },
    });

    text.setWidth(TextWidth.Narrow);
    expect(page.textWidth).toBe(TextWidth.Narrow);
    expect([...mirror.follow(page)].at(-1)).toMatchObject({
      kind: "textReset",
      text: { x: -370, width: 740 },
    });
    text.setWidth(9);
    expect(Page.parse(page.toBytes()).textWidth).toBe(9);
    text.setWidth(TextWidth.Wide);
    expect(page.textWidth).toBe(TextWidth.Wide);
    mirror.follow(page);

    text.insert(0, "hello wörld 📓\nsecond");
    expect([...mirror.follow(page)]).toEqual([
      {
        kind: "textSplice",
        start: 0,
        removed: 0,
        inserted: "hello wörld 📓\nsecond",
        formats: [],
      },
    ]);
    text.replace(6, 11, "there");
    text.erase(0, 1);
    mirror.follow(page);
    expect(mirror.text?.text).toBe("ello there 📓\nsecond");

    text.insertFormat(4, 1);
    text.setParagraphStyle(14, 2);
    expect([...mirror.follow(page)].at(-1)).toEqual({
      kind: "paragraphStyle",
      paragraph: 1,
      style: 2,
    });
    text.insertFormatted(20, " bold", "bold");
    text.insertFormatted(25, "", "italic");
    text.insert(25, "!");
    mirror.follow(page);
    expect(mirror.text?.text).toBe("ello there 📓\nsecond bold!");
    expect(page.text()).toEqual({
      text: "ello there 📓\nsecond bold!",
      formats: [
        [4, 1],
        [20, 1],
        [25, 2],
      ],
      styles: [undefined, 2],
      x: -468,
      y: 234,
      width: 936,
    });
    expect(mirror.text?.styles).toEqual([undefined, 2]);
    expect(editor.text()).toBeDefined();

    // inside the surrogate pair of the notebook
    expect(failure(() => text.insert(12, "x"))).toBe("TextError");
  });

  test("refuses what the page cannot take, and changes nothing", () => {
    const page = Page.blank("RM110");
    const editor = page.editAs(install);
    const layer = editor.drawingLayer();
    const version = page.version;
    expect(
      failure(() =>
        layer.addStrokes([{ ...curve, points: new Float32Array(7) }]),
      ),
    ).toBe("TypeError");
    expect(failure(() => layer.addStroke(curve, { after: 12345n }))).toBe(
      "LayerError",
    );
    expect(failure(() => layer.erase([12345n]))).toBe("LayerError");
    expect(failure(() => editor.textOrCreate("RM110").insert(1, "x"))).toBe(
      "TextError",
    );
    expect(failure(() => page.editAs("not an install"))).toBe("TypeError");
    expect(layer.addStrokes([])).toEqual([]);
    expect(page.layers()).toHaveLength(1);
    expect(page.version.number).toBeGreaterThanOrEqual(version.number);
  });

  test("refuses an offset or code that is not a count, before the page sees it", () => {
    const page = Page.blank("RM110");
    const text = page.editAs(install).textOrCreate("RM110");
    text.insert(0, "words");
    expect(failure(() => text.insert(-1, "x"))).toBe("RangeError");
    expect(failure(() => text.insert(1.5, "x"))).toBe("RangeError");
    expect(failure(() => text.erase(0, Number.NaN))).toBe("RangeError");
    expect(failure(() => text.replace(2 ** 32, 2 ** 32, "x"))).toBe(
      "RangeError",
    );
    expect(failure(() => text.insertFormatted(-1, "x", "bold"))).toBe(
      "RangeError",
    );
    expect(failure(() => text.insertFormat(0, -1))).toBe("RangeError");
    expect(failure(() => text.setParagraphStyle(0, 256))).toBe("RangeError");
    expect(failure(() => text.insert("0" as never, "x"))).toBe("TypeError");
    expect(failure(() => text.setWidth(256))).toBe("RangeError");
    expect(page.text()?.text).toBe("words");
  });

  test("copies a page, which edits of the first leave alone", () => {
    const page = Page.blank("RM110");
    const copy = page.clone();
    page.editAs(install).drawingLayer().addStroke(curve);
    expect(strokeIds(page)).toHaveLength(1);
    expect(strokeIds(copy)).toEqual([]);
    copy.editAs(install).addLayer("mine");
    expect(page.layers()).toHaveLength(1);
    expect(copy.layers()).toHaveLength(2);
  });
});

function seed(): FakeCloud {
  const cloud = new FakeCloud();
  cloud
    .seeding()
    .notebook(notebookId, "a notebook", [
      { id: drawnPage, rm: committed("crdt-example.rm") },
      { id: blankPage },
    ])
    .put();
  return cloud;
}

function open(cloud: FakeCloud): Client {
  return Client.fromSession(SessionToken.parse(sessionToken()), {
    authHost: AUTH_HOST,
    rawHost: RAW_HOST,
    uploadHost: UPLOAD_HOST,
    fetch: cloud.fetch,
  });
}

async function notebook(api: Client): Promise<DocumentRef> {
  const found = (await api.listItems()).items.find(
    ({ item }) => item.id === notebookId,
  );
  return found?.item as DocumentRef;
}

async function rejection(run: () => Promise<unknown>): Promise<unknown> {
  return run().then(
    () => undefined,
    (error: unknown) => error,
  );
}

describe("the client's pages", () => {
  test("holds a page once at a time, until it is let go", async () => {
    const api = open(seed());
    const document = await notebook(api);
    expect(await api.page(document, blankPage)).toBeUndefined();
    const held = await api.page(document, drawnPage);
    expect([held?.item.id, held?.id]).toEqual([notebookId, drawnPage]);
    expect(strokeIds(held as PageView)).toEqual(["1:20", "1:21"]);
    expect(await rejection(() => api.page(document, drawnPage))).toBeInstanceOf(
      AlreadyOpenError,
    );
    held?.[Symbol.dispose]();
    expect(failure(() => held?.version)).toBe("TypeError");
    {
      using again = await api.page(document, drawnPage);
      expect(again?.layers()).toHaveLength(1);
    }
    const [item, id, kept] =
      (await api.page(document, drawnPage))?.intoInner() ?? [];
    expect(item?.equals(document)).toBe(true);
    expect(id).toBe(drawnPage);
    expect(kept?.layers()).toHaveLength(1);
    (await api.page(document, drawnPage))?.[Symbol.dispose]();
  });

  test("writes pages the client holds and pages on their own", async () => {
    const cloud = seed();
    const api = open(cloud);
    let document = await notebook(api);
    const held = await api.page(document, drawnPage);
    held?.edit().drawingLayer().addStroke(curve);
    document = await api.putPage(document, drawnPage, held as never);
    held?.[Symbol.dispose]();

    const blank = api.blankPage(document, blankPage, "RM110");
    expect(failure(() => api.blankPage(document, blankPage, "RM110"))).toBe(
      "AlreadyOpenError",
    );
    blank.edit().addLayer("drawn").addStroke(curve);
    const alone = Page.parse(committed("crdt-example.rm"));
    document = await api.putManyPages(document, [
      [blankPage, blank],
      [drawnPage, alone],
    ]);
    blank[Symbol.dispose]();

    const reader = open(cloud);
    const read = await notebook(reader);
    expect(read.hash).toBe(document.hash);
    expect(
      strokeIds((await reader.accountPage(read, drawnPage)) as Page),
    ).toEqual(["1:20", "1:21"]);
    const pages = await reader.allPages(read);
    expect([...pages.keys()].sort()).toEqual([drawnPage, blankPage].sort());
    expect(
      pages
        .get(blankPage)
        ?.layers()
        .map(({ name }) => name),
    ).toEqual(["Layer 1", "drawn"]);
    for (const page of pages.values()) {
      page[Symbol.dispose]();
    }

    const reading = await reader.page(read, drawnPage);
    expect(failure(() => reader.adopt(read, drawnPage, alone))).toBe(
      "AlreadyOpenError",
    );
    expect(failure(() => reader.adopt(read, "not a page id", alone))).toBe(
      "TypeError",
    );
    expect(strokeIds(alone)).toEqual(["1:20", "1:21"]);
    reading?.[Symbol.dispose]();
    const editor = alone.editAs(install);
    const layer = editor.drawingLayer();
    const adopted = reader.adopt(read, drawnPage, alone);
    expect(failure(() => alone.layers())).toBe("TypeError");
    expect(failure(() => editor.drawingLayer())).toBe("TypeError");
    expect(failure(() => editor.addLayer("late"))).toBe("TypeError");
    expect(failure(() => layer.addStroke(curve))).toBe("TypeError");
    expect(strokeIds(adopted)).toEqual(["1:20", "1:21"]);
    expect(
      failure(() => reader.adopt(read, drawnPage, Page.blank("RM110"))),
    ).toBe("AlreadyOpenError");
    const account = (await reader.accountPage(read, drawnPage)) as Page;
    adopted.merge(account);
    expect(strokeIds(adopted)).toEqual(["1:20", "1:21"]);
    adopted[Symbol.dispose]();
  });

  test("keeps a push that went through when the page is let go during it", async () => {
    const cloud = seed();
    const api = open(cloud);
    const document = await notebook(api);
    const held = await api.page(document, drawnPage);
    held?.edit().drawingLayer().addStroke(curve);
    const pushing = held?.push() as Promise<DocumentRef>;
    held?.[Symbol.dispose]();
    const pushed = await pushing;
    expect(pushed.equals(document)).toBe(false);
    expect((await notebook(api)).equals(pushed)).toBe(true);
    using again = await api.page(pushed, drawnPage);
    expect(strokeIds(again as PageView)).toHaveLength(3);
  });
});

test("a pen code names its tool", () => {
  expect(penTool(Pen.Ballpoint2)).toBe("ballpoint");
  expect(penTool(Pen.Ballpoint)).toBe("ballpoint");
  expect(penTool(Pen.EraseArea)).toBe("eraseArea");
  expect(penTool(99)).toBeUndefined();
  expect(isEraser("eraseArea")).toBe(true);
  expect(isEraser("pencil")).toBe(false);
  expect(isHighlighter("highlighter")).toBe(true);
  expect(displayRgb(Color.Red)).toBe(0xd62828);
  expect(displayRgb(Color.Highlight)).toBe(displayRgb(Color.Yellow));
  expect(displayRgb(99)).toBe(0);
  expect(() => displayRgb(-1)).toThrow(RangeError);
  expect(FIRST_LAYER_NAME).toBe("Layer 1");
});

test("every model's screen comes from the core", () => {
  expect(Object.keys(deviceScreens).sort()).toEqual([
    "RM02A",
    "RM03A",
    "RM100",
    "RM102",
    "RM110",
  ]);
  expect(deviceScreens.RM110).toEqual({
    name: "reMarkable 2",
    width: 1404,
    height: 1872,
    dpi: 226,
  });
});
