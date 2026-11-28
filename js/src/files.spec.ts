/** an item's files read through the core */
import { expect, test } from "bun:test";
import "./load.js";
import * as blocks from "./blocks.js";
import { ContentEditError, ValidationError } from "./errors.js";
import {
  Content,
  DocumentContent,
  FolderContent,
  fileNameText,
  highlightsFileName,
  itemFileName,
  Metadata,
  PageData,
  PageHighlights,
  PageMetadata,
  pageFileName,
  pageMetadataFileName,
  parseFileName,
  Template,
  TemplateContent,
} from "./files.js";
import { pageTemplate } from "./template.js";
import { wasm } from "./wasm.js";

const encoder = new TextEncoder();

const notebook = {
  coverPageNumber: 0,
  documentMetadata: {},
  extraMetadata: {},
  fileType: "notebook",
  fontName: "",
  formatVersion: 2,
  lineHeight: -1,
  orientation: "portrait",
  pageCount: 1,
  textAlignment: "justify",
  textScale: 1,
  dummyDocument: false,
  redirectionPageMap: [0, -1],
  pages: ["11111111-2222-4333-8444-000000000001"],
  transform: { m11: 1, m22: 1, m33: 1, mine: "kept" },
  keyboardMetadata: { count: 2, timestamp: 1700000000000 },
  cPages: {
    lastOpened: { timestamp: "1:1", value: "" },
    original: { timestamp: "0:0", value: -1 },
    pages: [
      {
        id: "11111111-2222-4333-8444-000000000001",
        idx: { timestamp: "1:2", value: "ba" },
        template: { timestamp: "1:3", value: "P Lines small" },
        modifed: "1700000000000",
        mine: 7,
      },
    ],
    uuids: [{ first: "11111111-2222-4333-8444-555555555555", second: 1 }],
  },
};

test("reads a .content as the class its item's kind picks", () => {
  const bytes = encoder.encode(JSON.stringify(notebook));
  expect(Content.parse(bytes, "document")).toBeInstanceOf(DocumentContent);
  expect(Content.parse(encoder.encode("{}"), "folder")).toBeInstanceOf(
    FolderContent,
  );
});

test("keeps values it has no name for as the file spells them", () => {
  const content = DocumentContent.parse(
    encoder.encode(
      JSON.stringify({
        ...notebook,
        orientation: "square",
        textAlignment: "center",
        viewBackgroundFilter: "sepia",
        zoomMode: "fitToCorner",
      }),
    ),
  );
  expect(content.orientation).toBe("square");
  expect(content.textAlignment).toBe("center");
  expect(content.backgroundFilter).toBe("sepia");
  // a zoom mode the core has no name for reads as none
  expect(content.zoom).toBeUndefined();
  content.setOrientation(content.orientation).setTextAlignment("left");
  expect(content.toJSON()).toMatchObject({
    orientation: "square",
    textAlignment: "left",
  });
});

test("a document's page list names each page's template", () => {
  const content = DocumentContent.parse(
    encoder.encode(JSON.stringify(notebook)),
  );
  const list = content.pageList();
  expect(list?.lastOpened).toEqual({
    timestamp: { author: 1n, counter: 1n },
    value: "",
    extra: {},
  });
  expect(list?.original.value).toBe(-1);
  expect(list?.authors).toEqual([
    { uuid: "11111111-2222-4333-8444-555555555555", author: 1, extra: {} },
  ]);
  const [page] = list?.pages ?? [];
  expect(page?.id).toBe("11111111-2222-4333-8444-000000000001");
  expect(page?.idx.value).toBe("ba");
  expect(page?.template).toEqual({
    timestamp: { author: 1n, counter: 3n },
    value: "P Lines small",
    extra: {},
  });
  expect(page?.modified).toBe("1700000000000");
  expect(page?.extra).toEqual({ mine: 7 });
  expect(page?.redir).toBeUndefined();
  expect(pageTemplate(page?.template?.value ?? "")).toEqual({
    type: "builtIn",
    paper: "linesSmall",
  });
});

test("a page list's timestamps keep counters past 2^53", () => {
  const content = DocumentContent.parse(
    encoder.encode(
      JSON.stringify({
        ...notebook,
        cPages: {
          ...notebook.cPages,
          lastOpened: { timestamp: "+2:09007199254740993", value: "" },
        },
      }),
    ),
  );
  expect(content.pageList()?.lastOpened.timestamp).toEqual({
    author: 2n,
    counter: 9007199254740993n,
  });
});

test("a document's older keys read as the file holds them", () => {
  const content = DocumentContent.parse(
    encoder.encode(JSON.stringify(notebook)),
  );
  expect(content.pages()).toEqual(["11111111-2222-4333-8444-000000000001"]);
  expect(content.redirectionPageMap()).toEqual([0, undefined]);
  expect(content.dummyDocument).toBe(false);
  expect(content.transform()).toEqual({
    m11: 1,
    m22: 1,
    m33: 1,
    extra: { mine: "kept" },
  });
  expect(content.keyboardMetadata()).toEqual({
    count: 2,
    timestamp: 1700000000000,
    extra: {},
  });
  const empty = DocumentContent.create("notebook");
  expect(empty.transform()).toBeUndefined();
  expect(empty.keyboardMetadata()).toBeUndefined();
  expect(empty.pages()).toBeUndefined();
});

test("a new item's metadata names it, its folder and its kind", () => {
  const metadata = Metadata.create("notes", "trash", "folder");
  expect([metadata.name, metadata.parent, metadata.kind]).toEqual([
    "notes",
    "trash",
    "folder",
  ]);
  expect(() => Metadata.create("notes", "nowhere", "folder")).toThrow(
    TypeError,
  );
});

test("tags read with when each was added, or bare from older firmware", () => {
  const structured = FolderContent.parse(
    encoder.encode(JSON.stringify({ tags: [{ name: "a", timestamp: 5 }] })),
  );
  expect(structured.tagList()).toEqual([{ name: "a", timestamp: new Date(5) }]);
  const legacy = FolderContent.parse(
    encoder.encode(JSON.stringify({ tags: ["b"] })),
  );
  expect(legacy.tagList()).toEqual([{ name: "b" }]);
});

test("a refused page list edit says why", () => {
  const content = DocumentContent.parse(
    encoder.encode(
      JSON.stringify({ ...notebook, cPages: undefined, pages: undefined }),
    ),
  );
  let thrown: unknown;
  try {
    content.addPage("end");
  } catch (error) {
    thrown = error;
  }
  expect(thrown).toBeInstanceOf(ContentEditError);
  expect(thrown).toMatchObject({ reason: "noPageList" });
});

const firstPage = "11111111-2222-4333-8444-000000000001";
const secondPage = "11111111-2222-4333-8444-000000000002";

function legacy(fileType: "pdf" | "epub"): DocumentContent {
  return DocumentContent.parse(
    encoder.encode(
      JSON.stringify({
        ...notebook,
        fileType,
        cPages: undefined,
        pages: [firstPage, secondPage],
        redirectionPageMap: [0, 1],
        pageCount: 2,
        originalPageCount: 2,
      }),
    ),
  );
}

test("the raw setters write their keys", () => {
  const content = DocumentContent.create("notebook");
  const tagged = new Date(5);
  const pageList = DocumentContent.parse(
    encoder.encode(JSON.stringify(notebook)),
  ).pageList();
  content
    .setFileType("epub")
    .setBookInfo({ title: "a book" })
    .setExtraMetadata({ LastTool: "Fineliner" })
    .setTags([{ name: "read", timestamp: tagged }])
    .setPageTags([{ name: "star", pageId: firstPage, timestamp: tagged }])
    .setFormatVersion(3)
    .setLastOpenedPage(1)
    .setRawPageCount(4)
    .setOriginalPageCount(2)
    .setRawPages([firstPage])
    .setRedirectionPageMap([0, -1])
    .setSizeInBytes("123")
    .setDummyDocument(true)
    .setTransform({ m11: 2, extra: { mine: "kept" } })
    .setKeyboardMetadata({ count: 3, timestamp: 9, extra: {} })
    .setPageList(pageList);
  expect(content.toJSON()).toMatchObject({
    fileType: "epub",
    documentMetadata: { title: "a book" },
    extraMetadata: { LastTool: "Fineliner" },
    tags: [{ name: "read", timestamp: 5 }],
    pageTags: [{ name: "star", pageId: firstPage, timestamp: 5 }],
    formatVersion: 3,
    lastOpenedPage: 1,
    pageCount: 4,
    originalPageCount: 2,
    pages: [firstPage],
    redirectionPageMap: [0, -1],
    sizeInBytes: "123",
    dummyDocument: true,
    transform: { m11: 2, mine: "kept" },
    keyboardMetadata: { count: 3, timestamp: 9 },
    cPages: notebook.cPages,
  });
  expect(content.pageList()).toEqual(pageList);
  content.setRawPages(null).setTransform(undefined).setPageList(undefined);
  const json = content.toJSON();
  expect(json).toHaveProperty("pages", null);
  expect(json).not.toHaveProperty("transform");
  expect(json).not.toHaveProperty("cPages");
  content.setRawPages(undefined).setTags([{ name: "bare" }]);
  expect(content.toJSON()).not.toHaveProperty("pages");
  expect(content.toJSON()).toHaveProperty("tags", ["bare"]);
  expect(() => content.setRawPageCount(1.5)).toThrow(RangeError);
});

test("setExtra sets a key the core reads, refusing a value of the wrong type", () => {
  const content = DocumentContent.create("pdf");
  content.setExtra("margins", 80).setExtra("mine", [1]);
  expect(content.margins).toBe(80);
  expect(content.extra()).toEqual({ mine: [1] });
  expect(() => content.setExtra("margins", "wide")).toThrow(ValidationError);
  expect(content.margins).toBe(80);
  content.setExtra("lineHeight", 150).removeExtra("lineHeight");
  expect(content.lineHeight).toBeUndefined();
  content.removeExtra("mine");
  expect(content.extra()).toEqual({});
});

test("setPages writes the ids with their map and counts", () => {
  const content = DocumentContent.parse(
    encoder.encode(
      JSON.stringify({
        ...notebook,
        fileType: "pdf",
        cPages: undefined,
        pages: undefined,
      }),
    ),
  );
  content.setPages([firstPage, secondPage]);
  expect(content.pages()).toEqual([firstPage, secondPage]);
  expect(content.redirectionPageMap()).toEqual([0, 1]);
  expect([content.pageCount, content.originalPageCount]).toEqual([2, 2]);
  let thrown: unknown;
  try {
    content.setPages([firstPage, firstPage]);
  } catch (error) {
    thrown = error;
  }
  expect(thrown).toBeInstanceOf(ContentEditError);
  expect(thrown).toMatchObject({ reason: "duplicatePage", page: firstPage });
  const listed = DocumentContent.parse(
    encoder.encode(JSON.stringify(notebook)),
  );
  expect(() => listed.setPages([firstPage])).toThrow(
    expect.objectContaining({ reason: "hasPageList" }),
  );
});

for (const fileType of ["pdf", "epub"] as const) {
  test(`page edits of a ${fileType} without cPages edit its pages list`, () => {
    const content = legacy(fileType);
    const added = content.addPage("start");
    expect(content.pages()).toEqual([added, firstPage, secondPage]);
    expect(content.redirectionPageMap()).toEqual([undefined, 0, 1]);
    expect(content.pageCount).toBe(3);
    const after = content.addPage({ after: firstPage });
    expect(content.pages()).toEqual([added, firstPage, after, secondPage]);
    expect(content.redirectionPageMap()).toEqual([undefined, 0, undefined, 1]);
    content.movePage(secondPage, "start").movePage(added, { after: after });
    expect(content.pages()).toEqual([secondPage, firstPage, after, added]);
    expect(content.redirectionPageMap()).toEqual([1, 0, undefined, undefined]);
    content.deletePage(firstPage);
    expect(content.pages()).toEqual([secondPage, after, added]);
    expect(content.redirectionPageMap()).toEqual([1, undefined, undefined]);
    expect([content.pageCount, content.originalPageCount]).toEqual([3, 2]);
    expect(content.pageList()).toBeUndefined();
  });
}

test("an index's file names read as the file they name, and back", () => {
  const item = "11111111-2222-4333-8444-000000000009";
  const page = "11111111-2222-4333-8444-000000000001";
  for (const [name, file] of [
    [`${item}.content`, { type: "content" }],
    [`${item}.pdf`, { type: "pdf" }],
    [`${item}/${page}.rm`, { type: "page", page }],
    [`${item}/${page}-metadata.json`, { type: "pageMetadata", page }],
    [`${item}.highlights/${page}.json`, { type: "highlights", page }],
    [
      `${item}.thumbnails/${page}.png`,
      { type: "other", name: `${item}.thumbnails/${page}.png` },
    ],
  ] as const) {
    expect(parseFileName(item, name)).toEqual(file);
    expect(fileNameText(item, file)).toBe(name);
  }
});

test("file names are built as the core builds them", () => {
  const item = "11111111-2222-4333-8444-000000000009";
  const page = "11111111-2222-4333-8444-000000000001";
  for (const type of [
    "content",
    "metadata",
    "pagedata",
    "pdf",
    "epub",
    "template",
  ] as const) {
    expect(itemFileName(item, type)).toBe(wasm.fileNameText(item, type));
  }
  expect(pageFileName(item, page)).toBe(wasm.fileNameText(item, "page", page));
  expect(pageMetadataFileName(item, page)).toBe(
    wasm.fileNameText(item, "pageMetadata", page),
  );
  expect(highlightsFileName(item, page)).toBe(
    wasm.fileNameText(item, "highlights", page),
  );
  const upper = "AAAAAAAA-BBBB-4CCC-8DDD-000000000001";
  for (const build of [
    () => itemFileName(upper, "content"),
    () => pageFileName(item, upper),
    () => pageMetadataFileName(upper, page),
    () => highlightsFileName(item, "not an id"),
    () => itemFileName(item, "thumbnail" as "content"),
  ]) {
    expect(build).toThrow(TypeError);
  }
  expect(() => wasm.fileNameText(upper, "content")).toThrow(TypeError);
});

test("each JSON file reads back from its toJSON", () => {
  const at = new Date(1_700_000_000_000);
  const document = DocumentContent.parse(
    encoder.encode(JSON.stringify(notebook)),
    at,
  );
  expect(DocumentContent.fromJSON(document.toJSON(), at).toJSON()).toEqual(
    document.toJSON(),
  );
  for (const file of [
    Metadata.create("a name", "", "document"),
    FolderContent.parse(encoder.encode("{}")),
    TemplateContent.parse(encoder.encode("{}")),
    Template.create("checks", "portrait"),
    PageMetadata.create([{ name: "Layer 1" }]),
    PageHighlights.create(),
  ]) {
    const Class = file.constructor as unknown as {
      fromJSON(value: ReturnType<typeof file.toJSON>): typeof file;
    };
    expect(Class.fromJSON(file.toJSON()).toJSON()).toEqual(file.toJSON());
  }
  const copied: unknown = structuredClone(document.toJSON());
  expect(DocumentContent.fromJSON(copied, at).toJSON()).toEqual(
    document.toJSON(),
  );
  for (const notAnObject of [null, [], "{}", 3]) {
    expect(() => DocumentContent.fromJSON(notAnObject)).toThrow(TypeError);
  }
});

test("a page's sidecars read and write on their own", () => {
  const layers = [{ name: "Layer 1" }];
  const metadata = PageMetadata.create(layers);
  expect(PageMetadata.parse(metadata.toBytes()).layers()).toEqual(layers);
  expect(metadata.toJSON()).toEqual({ layers });
  const highlights = [
    [
      {
        text: "a",
        color: 3,
        start: 0,
        length: 1,
        rects: [{ x: 1, y: 2, width: 3, height: 4 }],
      },
    ],
  ];
  const highlighted = PageHighlights.create().setHighlights(highlights);
  expect(PageHighlights.parse(highlighted.toBytes()).highlights()).toEqual(
    highlights,
  );
  const templates = ["Blank", "P Lines small"];
  expect(
    PageData.parse(PageData.create(templates).toBytes()).templates(),
  ).toEqual(templates);
  expect(() => PageData.create(["two\nlines"])).toThrow(TypeError);
  expect(() => PageMetadata.parse(encoder.encode("{"))).toThrow();
});

test("an index, count or date the core cannot hold throws before it reaches the core", () => {
  const data = PageData.create([]);
  expect(() => data.setTemplate(-1, "Lines")).toThrow(RangeError);
  expect(() => data.setTemplate(1.5, "Lines")).toThrow(RangeError);
  expect(() => data.setTemplate(2 ** 32, "Lines")).toThrow(RangeError);
  expect(() => data.setTemplate("1" as never, "Lines")).toThrow(TypeError);
  expect(() => data.setTemplate(1, "Lines")).toThrow(RangeError);
  expect(data.setTemplate(0, "").setTemplate(1, "Lines").templates()).toEqual([
    "",
    "Lines",
  ]);
  expect(() => data.setTemplate(3, "Lines")).toThrow(RangeError);
  expect(data.templates()).toEqual(["", "Lines"]);
  const layers = PageMetadata.create([]);
  expect(() => layers.setLayer(-1, { name: "x" })).toThrow(RangeError);
  expect(layers.setLayer(0, { name: "x" }).layers()).toEqual([{ name: "x" }]);

  const metadata = Metadata.create("a pdf", "", "document");
  expect(() => metadata.setLastOpenedPage(-1)).toThrow(RangeError);
  expect(() => metadata.setLastOpenedPage(1.7)).toThrow(RangeError);
  expect(() => metadata.setLastModified(new Date(Number.NaN))).toThrow(
    RangeError,
  );
  expect(() => metadata.setLastModified(new Date(-1))).toThrow(RangeError);
  expect(() => metadata.setLastOpened(1000 as never)).toThrow(TypeError);
  expect(metadata.hasEdits).toBe(false);
  expect(metadata.setLastModified(new Date(5000)).lastModified).toEqual(
    new Date(5000),
  );

  const content = DocumentContent.parse(
    encoder.encode(JSON.stringify(notebook)),
  );
  expect(() => content.setMargins(-3)).toThrow(RangeError);
  expect(() => content.setMargins(1.5)).toThrow(RangeError);
  expect(() => content.setMargins("3" as never)).toThrow(TypeError);
  expect(() => content.setLastOpenedPage(-1)).toThrow(RangeError);
  expect(() => content.setLineHeight(Number.NaN)).toThrow(RangeError);
  expect(() => content.setRedirectionPageMap([0, 0.5])).toThrow(RangeError);
  expect(() =>
    content.setTags([{ name: "t", timestamp: new Date("x") }]),
  ).toThrow(RangeError);
  expect(() =>
    DocumentContent.parse(encoder.encode("{}"), new Date(Number.NaN)),
  ).toThrow(RangeError);
  expect(content.setMargins(3).margins).toBe(3);
  expect(() =>
    blocks.authorId("495ba59f-c943-4b61-a1b6-f2c49a4dbe0f", 0x10000),
  ).toThrow(RangeError);
});

test("a sidecar merges in place, keeping each side's edits", () => {
  const read = PageMetadata.create([{ name: "Layer 1" }]).toBytes();
  const mine = PageMetadata.parse(read).setLayer(0, { name: "Ink" });
  const theirs = PageMetadata.parse(read).setLayer(1, { name: "Notes" });
  expect(mine.merge(theirs)).toEqual([]);
  expect(mine.layers()).toEqual([{ name: "Ink" }, { name: "Notes" }]);

  const data = PageData.parse(PageData.create(["Blank"]).toBytes());
  const newer = PageData.parse(data.toBytes()).setTemplate(1, "Lines");
  data.setTemplate(0, "Grid");
  data.merge(newer);
  expect(data.templates()).toEqual(["Grid", "Lines"]);
});
