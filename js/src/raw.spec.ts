/** the protocol operations, and the indexes and blobs they read and write */
import { describe, expect, setSystemTime, test } from "bun:test";
import {
  Client,
  type ClientOptions,
  type ItemFile,
  ItemIndex,
  ItemRef,
  OtherDeviceError,
  PageHighlights,
  PageMetadata,
  RawClient,
  RootIndex,
  SessionToken,
  ValidationError,
} from "./index.js";
import {
  AUTH_HOST,
  DEVICE_ID,
  FakeCloud,
  RAW_HOST,
  sessionToken,
  UPLOAD_HOST,
} from "./test-cloud.js";
import { failure, sha256 } from "./test-support.js";

const folderId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000001";
const pdfId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
const pdfBytes = new TextEncoder().encode("%PDF-1.4 a small pdf");
const encoder = new TextEncoder();
const decoder = new TextDecoder();

function seed(): FakeCloud {
  const cloud = new FakeCloud();
  cloud
    .seeding()
    .folder(folderId, "a folder")
    .pdf(pdfId, "a pdf", pdfBytes)
    .put();
  return cloud;
}

function options(cloud: FakeCloud): ClientOptions {
  return {
    authHost: AUTH_HOST,
    rawHost: RAW_HOST,
    uploadHost: UPLOAD_HOST,
    fetch: cloud.fetch,
  };
}

function raw(cloud: FakeCloud): RawClient {
  return RawClient.fromSession(
    SessionToken.parse(sessionToken()),
    options(cloud),
  );
}

/** a schema 4 root index of `lines`, each `hash:0:name:subfiles:size` */
function rootIndexText(lines: string[]): Uint8Array {
  const size = lines.reduce(
    (total, line) => total + Number(line.split(":")[4]),
    0,
  );
  return encoder.encode(
    `${["4", `0:.:${lines.length}:${size}`, ...lines].join("\n")}\n`,
  );
}

describe("the root index", () => {
  const hash = "a".repeat(64);
  const unknown = `${"b".repeat(64)}:0:not-an-item:0:7`;

  test("keeps the lines that name no item, and writes them back", async () => {
    const index = RootIndex.parse(
      rootIndexText([`${hash}:0:${pdfId}:3:10`, unknown]),
    );
    expect(index.items()).toEqual([
      { id: pdfId, hash, subfiles: 3, size: 10n },
    ]);
    expect(index.other()).toEqual([
      {
        kind: "file",
        hash: "b".repeat(64),
        name: "not-an-item",
        subfiles: 0,
        size: 7n,
      },
    ]);

    const cloud = seed();
    const client = raw(cloud);
    const staged = client.stageRootIndex(index);
    expect(staged.name).toEqual({ type: "rootIndex" });
    expect(staged.itemFile).toBeUndefined();
    await client.upload(staged);
    const sent = cloud.blob(staged.hash);
    expect(sent === undefined ? "" : decoder.decode(sent)).toContain(unknown);
    expect(RootIndex.parse(sent ?? new Uint8Array()).other()).toEqual(
      index.other(),
    );
  });

  test("lists, replaces and drops items", () => {
    const index = RootIndex.create([
      { id: pdfId, hash, subfiles: 1, size: 2n },
    ]);
    expect(index.get(pdfId)?.size).toBe(2n);
    expect(index.get(folderId)).toBeUndefined();
    expect(index.lists(new ItemRef(pdfId, hash))).toBe(true);
    expect(
      index.insert({ id: folderId, hash, subfiles: 0, size: 0n }),
    ).toBeUndefined();
    expect(
      index.insert({ id: pdfId, hash, subfiles: 4, size: 5n }),
    ).toMatchObject({ subfiles: 1 });
    expect(index.refs().map(({ id }) => id)).toEqual([folderId, pdfId]);
    index.retain(({ id }) => id === pdfId);
    expect(index.items().map(({ id }) => id)).toEqual([pdfId]);
    expect(index.remove(pdfId)?.subfiles).toBe(4);
    expect(index.items()).toEqual([]);
  });

  test("refuses counts that are not whole and in range", () => {
    for (const [subfiles, size] of [
      [-1, 0n],
      [1.5, 0n],
      [Number.NaN, 0n],
      [2 ** 32, 0n],
      [1, -1],
      [1, 2 ** 53],
    ] as const) {
      expect(() =>
        RootIndex.create([
          { id: pdfId, hash, subfiles, size } as unknown as Parameters<
            typeof RootIndex.create
          >[0][number],
        ]),
      ).toThrow(TypeError);
    }
    expect(
      RootIndex.create([
        { id: pdfId, hash, subfiles: 1, size: 3 as never },
      ]).get(pdfId)?.size,
    ).toBe(3n);
  });

  test("refuses bytes that are not one", () => {
    expect(() => RootIndex.parse(encoder.encode("not an index"))).toThrow(
      ValidationError,
    );
  });
});

describe("an item's index", () => {
  test("names its files and finds them by name or role", () => {
    const content: ItemFile = {
      id: pdfId,
      name: { type: "content" },
      hash: "c".repeat(64),
      size: 3n,
    };
    const index = ItemIndex.create([content]);
    expect(index.role("content")).toEqual(content);
    expect(index.get({ type: "pdf" })).toBeUndefined();
    const page: ItemFile = {
      id: pdfId,
      name: { type: "page", page: "cccccccc-dddd-4eee-8fff-000000000001" },
      hash: "d".repeat(64),
      size: 1n,
    };
    expect(index.insert(page)).toBeUndefined();
    expect(index.get(page.name)).toEqual(page);
    expect(index.insert({ ...content, size: 4n })).toEqual(content);
    expect(index.files()).toHaveLength(2);
    expect(index.other()).toEqual([]);
  });
});

describe("the raw client", () => {
  test("reads the root, the indexes and the blobs", async () => {
    const cloud = seed();
    const client = raw(cloud);
    expect(client.deviceId).toBe(DEVICE_ID);
    const root = await client.root();
    const index = await client.rootIndex(root.hash);
    const entry = index.get(pdfId);
    expect(entry).toBeDefined();
    const item = new ItemRef(pdfId, entry?.hash ?? "");
    const files = await client.itemIndex(item);
    const pdf = files.role("pdf");
    expect(pdf).toMatchObject({ id: pdfId, name: { type: "pdf" } });
    if (pdf !== undefined) {
      expect(await client.blob(pdf)).toEqual(pdfBytes);
    }
    const indexBytes = await client.blob(item);
    expect(sha256(indexBytes)).toBe(item.hash);
    expect(ItemIndex.parse(pdfId, indexBytes).files()).toEqual(files.files());
    expect(await client.missing(files.files())).toEqual([]);
  });

  test("stages files and indexes, uploads them, and moves the root", async () => {
    const cloud = seed();
    const client = raw(cloud);
    const root = await client.root();
    const index = await client.rootIndex(root.hash);
    const pdf = new ItemRef(pdfId, index.get(pdfId)?.hash ?? "");
    const files = await client.itemIndex(pdf);

    const staged = client.stagePageMetadata(
      pdfId,
      { type: "pageMetadata", page: "cccccccc-dddd-4eee-8fff-000000000001" },
      PageMetadata.create([{ name: "Layer 1" }]),
    );
    const file = staged.itemFile;
    expect(file).toBeDefined();
    if (file === undefined) {
      return;
    }
    expect(await client.missing([file])).toEqual([file]);
    files.insert(file);
    const { entry, blob } = client.stageItemIndex(
      pdfId,
      files,
      root.schemaVersion,
    );
    expect(blob.name).toEqual({ type: "itemIndex", id: pdfId });
    index.insert(entry);
    const rootBlob = client.stageRootIndex(index);
    await client.uploadMany([staged, blob, rootBlob, staged]);
    expect(await client.missing([file])).toEqual([]);
    const update = await client.putRoot(
      rootBlob.hash,
      root.generation,
      "silent",
    );
    expect(update.hash).toBe(rootBlob.hash);
    expect(cloud.isWhole()).toBe(true);
    expect(
      cloud
        .fileNames(pdfId)
        .includes(
          `${pdfId}/cccccccc-dddd-4eee-8fff-000000000001-metadata.json`,
        ),
    ).toBe(true);
  });

  test("hashes and sends a body", async () => {
    const cloud = seed();
    const client = raw(cloud);
    const bytes = encoder.encode("a body");
    const hashes = await client.hashBody(bytes);
    expect(hashes).toMatchObject({ sha256: sha256(bytes), size: 6 });
    await client.sendBody(pdfId, { type: "epub" }, bytes, hashes);
    expect(cloud.blob(hashes.sha256)).toEqual(bytes);
    const staged = client.stageFile(pdfId, { type: "epub" }, bytes);
    expect(staged.hash).toBe(hashes.sha256);
    expect(staged.size).toBe(6n);
  });

  test("takes a session of its own device only", async () => {
    const client = raw(seed());
    const error = await failure(() =>
      client.setSession(
        SessionToken.parse(
          sessionToken("aaaaaaaa-0000-4000-8000-000000000000"),
        ),
      ),
    );
    expect(error).toBeInstanceOf(OtherDeviceError);
    client.setSession(SessionToken.parse(sessionToken()));
  });

  test("lists every item from the client", async () => {
    const cloud = seed();
    const client = Client.fromSession(
      SessionToken.parse(sessionToken()),
      options(cloud),
    );
    const index = await client.rootIndex();
    expect(index.items().map(({ id }) => id)).toEqual([folderId, pdfId]);
  });

  test("stamps edits with the time `Date.now()` gives", async () => {
    const cloud = seed();
    const client = Client.fromSession(
      SessionToken.parse(sessionToken()),
      options(cloud),
    );
    setSystemTime(new Date(1_700_000_000_123));
    try {
      const made = await client.createFolder("timed");
      expect(cloud.metadata(made.id)?.lastModified.getTime()).toBe(
        1_700_000_000_123,
      );
    } finally {
      setSystemTime();
    }
  });

  test("stages highlights as highlights whatever keys they carry", () => {
    const client = raw(seed());
    const name = {
      type: "highlights",
      page: "cccccccc-dddd-4eee-8fff-000000000001",
    } as const;
    const highlights = PageHighlights.create().setExtra("layers", [
      { name: "Layer 1" },
    ]);
    const staged = client.stagePageHighlights(pdfId, name, highlights);
    const text = decoder.decode(highlights.toBytes());
    expect(staged.hash).toBe(client.stageText(pdfId, name, text).hash);
  });
});
