/** the client's commands and the fetch platform */
import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import loadWasm from "../wasm/rmapi_wasm.js";
import {
  AccountId,
  bodyMime,
  Client,
  ClientDocumentContent,
  type ClientOptions,
  connectWebSocket,
  DEFAULT_ARCHIVE_MAX_BYTES,
  DeviceToken,
  DocumentContent,
  type DocumentRef,
  FileTwiceError,
  FolderRef,
  fetchPlatform,
  type GenerationConflictError,
  HashChangedError,
  hashBytes,
  IndexedDbState,
  IndexedDbStore,
  ItemRef,
  isFileHash,
  isId,
  MemoryState,
  MemoryStore,
  Metadata,
  mintId,
  type NewStroke,
  NotFoundError,
  OtherClientError,
  PageData,
  PageHighlights,
  PageMetadata,
  type PlatformResponse,
  type PlatformSocket,
  PutRunningError,
  removeSocketAuthorization,
  SessionToken,
  SocketAuthorization,
  type StateStore,
  type Store,
  StoreError,
  Template,
  TemplateRef,
  UnauthorizedError,
  UnavailableError,
} from "./index.js";
import {
  ACCOUNT_ID,
  AUTH_HOST,
  checksumHeader,
  DEVICE_ID,
  deviceToken,
  FakeCloud,
  RAW_HOST,
  sessionToken,
  UPLOAD_HOST,
} from "./test-cloud.js";
import { failure, sha256 } from "./test-support.js";

const hosts = {
  authHost: AUTH_HOST,
  rawHost: RAW_HOST,
  uploadHost: UPLOAD_HOST,
};
const folderId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000001";
const pdfId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
const notebookId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000003";
const drawnPage = "cccccccc-dddd-4eee-8fff-000000000001";
const blankPage = "cccccccc-dddd-4eee-8fff-000000000002";
const pdfBytes = new TextEncoder().encode("%PDF-1.4 a small pdf");
const curve: NewStroke = {
  pen: 17,
  color: 0,
  thicknessScale: 2,
  points: Float32Array.of(10, 20, 30, 40, 50, 60, 11.5, 21.25, 31, 41, 51, 61),
};
const drawn = new Uint8Array(
  readFileSync(join(import.meta.dir, "../../testdata/rm/crdt-example.rm")),
);

function seed(): FakeCloud {
  const cloud = new FakeCloud();
  cloud
    .seeding()
    .folder(folderId, "a folder")
    .pdf(pdfId, "a pdf", pdfBytes)
    .notebook(notebookId, "a notebook", [
      { id: drawnPage, rm: drawn },
      { id: blankPage },
    ])
    .put();
  return cloud;
}

function session(token: string, options: ClientOptions = {}): Client {
  return Client.fromSession(SessionToken.parse(token), options);
}

function open(cloud: FakeCloud, options: ClientOptions = {}): Client {
  return session(sessionToken(), {
    ...hosts,
    fetch: cloud.fetch,
    ...options,
  });
}

async function ref(api: Client, id: string) {
  const listing = await api.listItems();
  const found = listing.items.find(({ item }) => item.id === id);
  if (found === undefined) {
    throw new Error(`no item ${id}`);
  }
  return found.item;
}

describe("signing in", () => {
  test("registers, and exchanges the device token for a session", async () => {
    const cloud = seed();
    const fetcher = cloud.fetch as typeof fetch;
    const token = await DeviceToken.register("abcdefgh", {
      authHost: AUTH_HOST,
      description: "desktop-macos",
      fetch: fetcher,
    });
    expect(token.toString()).toBe(deviceToken());
    expect(token.account.toString()).toBe(ACCOUNT_ID);
    expect(token.deviceId).toBe(DEVICE_ID);
    expect(token.account.storageName).toBe(
      "6e0f8229c0e6841157c570e028b4514a73b6dcdd50510bd309458fd657289077",
    );
    const [registered] = cloud.requests();
    const body = JSON.parse(new TextDecoder().decode(registered?.body)) as {
      deviceDesc: string;
      deviceID: string;
    };
    expect(body.deviceDesc).toBe("desktop-macos");
    expect(body.deviceID).toMatch(/^[0-9a-f-]{36}$/);
    const fetched = await SessionToken.fetch(token, {
      authHost: AUTH_HOST,
      fetch: fetcher,
    });
    expect(fetched.toString()).toBe(sessionToken());
    expect(fetched.deviceId).toBe(DEVICE_ID);
    const api = new Client(token, { ...hosts, fetch: fetcher });
    expect(api.deviceId).toBe(DEVICE_ID);
    expect(cloud.requests().length).toBe(2);
    await api.refresh();
    expect(
      cloud
        .requests()
        .slice(2)
        .map(({ url }) => new URL(url).pathname),
    ).toEqual(["/token/json/2/user/new", "/sync/v4/root"]);
  });

  test("names what went wrong", async () => {
    const fetcher = seed().fetch as typeof fetch;
    const short = await failure(() =>
      DeviceToken.register("abc", { authHost: AUTH_HOST, fetch: fetcher }),
    );
    expect(short).toMatchObject({ name: "ConnectCodeError", found: 3 });
    const refused = await failure(() =>
      SessionToken.fetch(DeviceToken.parse(deviceToken("someone")), {
        authHost: AUTH_HOST,
        fetch: fetcher,
      }),
    );
    expect(refused).toBeInstanceOf(UnauthorizedError);
    expect(refused).toMatchObject({ status: 401, body: "unauthorized" });
    const described = await failure(() =>
      DeviceToken.register("abcdefgh", {
        authHost: AUTH_HOST,
        description: "a toaster" as "remarkable",
        fetch: fetcher,
      }),
    );
    expect(described.name).toBe("TypeError");
    expect((await failure(() => SessionToken.parse("not a jwt"))).name).toBe(
      "TokenError",
    );
    expect(await failure(() => DeviceToken.parse("not a jwt"))).toMatchObject({
      name: "TokenError",
      reason: "notAJwt",
    });
    // {"device-id":"a-device"}, which names no account
    const unowned = "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.device";
    expect(await failure(() => DeviceToken.parse(unowned))).toMatchObject({
      name: "TokenError",
      message: "the device token has no auth0-userid claim",
      reason: "noAccount",
    });
  });
});

describe("commands", () => {
  test("creates and reads documents", async () => {
    const cloud = seed();
    const api = open(cloud);
    const root = await api.refresh();
    expect(root).toEqual({
      hash: cloud.rootHash,
      generation: BigInt(cloud.generation),
      schemaVersion: 4,
    });
    const folder = await api.checkKind(
      new ItemRef(folderId, (await ref(api, folderId)).hash),
      "folder",
    );
    expect(folder).toBeInstanceOf(FolderRef);
    const epub = await api.createDocument(
      "a book",
      { kind: "epub", body: pdfBytes },
      folder,
      {
        lineHeight: 150,
        zoom: {
          scale: 1.5,
          centerX: 0,
          centerY: 0,
          pageWidth: 1404,
          pageHeight: 1872,
          orientation: "portrait",
        },
        tags: ["read"],
      },
    );
    expect(await api.body(epub)).toEqual({ kind: "epub", bytes: pdfBytes });
    const content = await api.content(epub);
    expect(content).toBeInstanceOf(ClientDocumentContent);
    expect(content.lineHeight).toBe(150);
    expect(content.zoom).toMatchObject({ scale: 1.5, pageWidth: 1404 });
    expect(content.tags()).toEqual(["read"]);
    expect(content.toJSON()).toMatchObject({ lineHeight: 150 });
    expect((await api.metadata(epub)).parent).toBe(folderId);
    expect(
      (
        await failure(() =>
          api.createDocument(
            "a book",
            { kind: "epub", body: pdfBytes },
            "root",
            {
              zoom: "customFit" as "bestFit",
            },
          ),
        )
      ).name,
    ).toBe("TypeError");
    const uploaded = await api.raw().ingest("uploaded", "pdf", pdfBytes);
    expect(cloud.file(uploaded.id, `${uploaded.id}.pdf`)).toEqual(pdfBytes);
    await api.raw().ingest("uploaded", "epub", pdfBytes);
    expect(cloud.isWhole()).toBe(true);
  });

  test("sends and reads a body without it entering the module", async () => {
    const { memory } = await loadWasm();
    const cloud = seed();
    const size = 16 * 1024 * 1024;
    const api = open(cloud);
    const body = new Uint8Array(size).fill(7);
    body.set(new TextEncoder().encode("%PDF"));
    const before = memory.buffer.byteLength;
    const put = await api.createDocument("large", { kind: "pdf", body });
    const epub = await api.createDocument("large too", { kind: "epub", body });
    await api.raw().ingest("uploaded", "pdf", body);
    expect(memory.buffer.byteLength - before).toBeLessThan(size / 4);
    expect((await api.body(put)).bytes).toEqual(body);
    expect((await api.body(epub, "epub")).bytes).toEqual(body);
    expect(cloud.isWhole()).toBe(true);
  });

  test("takes a body as bytes, a blob, with its hashes, or from the store", async () => {
    const cloud = seed();
    const store = new MemoryStore();
    const api = open(cloud, { store });
    const body = new Uint8Array(200_000).map((_, index) => index * 31);
    const hashes = await hashBytes(body);
    expect(hashes.sha256).toBe(sha256(body));
    const packed = new Uint8Array(4);
    new DataView(packed.buffer).setUint32(0, hashes.crc32c, false);
    expect(`crc32c=${btoa(String.fromCharCode(...packed))}`).toBe(
      checksumHeader(body),
    );

    const fromBlob = await api.createDocument("a blob", {
      kind: "pdf",
      body: new Blob([body]),
    });
    const stored = await api.storeBody(fromBlob);
    expect([stored.sha256, stored.kind, stored.size]).toEqual([
      hashes.sha256,
      "pdf",
      BigInt(body.length),
    ]);
    expect(await store.get(hashes.sha256)).toEqual(body);
    const hashed = await api.createDocument("hashed", {
      kind: "epub",
      body: { body, hashes },
    });
    expect((await api.body(hashed)).bytes).toEqual(body);
    const again = await api.createDocument("stored", stored);
    expect((await api.body(again)).bytes).toEqual(body);
    expect(cloud.isWhole()).toBe(true);
  });

  test("a stored body the store no longer holds is unavailable, not a store failure", async () => {
    const cloud = seed();
    const store = new MemoryStore();
    const api = open(cloud, { store });
    const made = await api.createDocument("a pdf", {
      kind: "pdf",
      body: pdfBytes,
    });
    const stored = await api.storeBody(made);
    await store.retain([]);
    const error = await failure(() => api.createDocument("a copy", stored));
    expect(error).toBeInstanceOf(UnavailableError);
    expect(error).not.toBeInstanceOf(StoreError);
    expect((error as UnavailableError).hash).toBe(stored.sha256);
    expect(error.cause).toBeUndefined();
  });

  test("moves, trashes and purges in bulk", async () => {
    const cloud = seed();
    const api = open(cloud);
    const folder = (await ref(api, folderId)) as FolderRef;
    const refs = [await ref(api, pdfId), await ref(api, notebookId)];
    const moved = await api.moveMany(refs, folder);
    expect(moved.done.map(({ id }) => id)).toEqual(refs.map(({ id }) => id));
    expect(moved.notFound).toEqual([]);
    const stale = await api.trashMany(refs);
    expect(stale.changed.map(({ id }) => id)).toEqual(refs.map(({ id }) => id));
    const trashed = await api.trashMany(moved.done);
    expect(trashed.done).toHaveLength(2);
    const [pdf] = trashed.done;
    const purged = await api.purgeMany([pdf as ItemRef]);
    expect(purged.done).toHaveLength(1);
    expect(await api.purgeTrash()).toHaveLength(1);
    expect(cloud.items().map(({ id }) => id)).toEqual([folderId]);
  });

  test("edits files with recorded edits", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const [, metadata] = (await api.metadata(pdf)).intoInner();
    expect(metadata.setName("renamed").setStarred(true).hasEdits).toBe(true);
    const renamed = await api.putMetadata(pdf, metadata);
    expect(renamed.kind).toBe("document");
    expect(metadata.hasEdits).toBe(false);
    const read = await api.metadata(renamed);
    expect([read.name, read.starred]).toEqual(["renamed", true]);
    const [, content] = (await api.content(renamed)).intoInner();
    content.addTag("tagged").setMargins(50);
    const tagged = await api.putContent(renamed, content);
    const reread = await api.content(tagged);
    expect([reread.tags(), reread.margins]).toEqual([["tagged"], 50]);

    const [, older] = (await api.metadata(tagged)).intoInner();
    const moved = await api.rename(tagged, "theirs");
    await Bun.sleep(5);
    older.setName("mine");
    const [, newer] = (await api.metadata(moved)).intoInner();
    expect(older.merge(newer)).toEqual(["visibleName"]);
    expect(older.name).toBe("mine");
    expect(older.hasEdits).toBe(true);
  });

  test("merges a held file in place, as the plain file merges", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    expect(metadata).toBeInstanceOf(Metadata);
    const [, newer] = (
      await api.metadata(await api.rename(pdf, "theirs"))
    ).intoInner();
    await Bun.sleep(5);
    metadata.setName("mine");
    expect(metadata.merge(newer)).toEqual(["visibleName"]);
    expect(metadata.name).toBe("mine");
    expect(metadata.item.equals(pdf)).toBe(true);
  });

  test("records edits to a page's sidecars, and merges them", async () => {
    const cloud = seed();
    const api = open(cloud);
    const notebook = (await ref(api, notebookId)) as DocumentRef;
    const layers = await api.pageMetadata(notebook, drawnPage);
    expect(layers).toBeInstanceOf(PageMetadata);
    expect(layers.id).toBe(drawnPage);
    layers.setLayer(0, { name: "Ink" });
    expect(layers.hasEdits).toBe(true);
    const other = await api.pageMetadata(notebook, drawnPage);
    other.setExtra("zoom", 2);
    const written = await other.push();
    const [, page, newer] = (
      await api.pageMetadata(written, drawnPage)
    ).intoInner();
    expect(page).toBe(drawnPage);
    expect(layers.merge(newer)).toEqual([]);
    expect(layers.layers()).toEqual([{ name: "Ink" }]);
    expect(layers.extra()).toEqual({ zoom: 2 });

    const data = await api.pageData(notebook);
    expect(data).toBeInstanceOf(PageData);
    expect(() => data.setTemplate(2, "Lines")).toThrow(RangeError);
    data.setTemplates(["", ""]).setTemplate(2, "Lines");
    expect(data.templates()).toEqual(["", "", "Lines"]);
    expect(() => data.setTemplate(0, "a\nb")).toThrow(TypeError);

    const fragment = {
      text: "passage",
      color: 3,
      start: 0,
      length: 7,
      rects: [{ x: 1, y: 2, width: 3, height: 4 }],
    };
    const mine = PageHighlights.create().addHighlight([fragment]);
    const theirs = PageHighlights.parse(
      PageHighlights.create()
        .addHighlight([{ ...fragment, text: "other", start: 9 }])
        .toBytes(),
    );
    mine.merge(theirs);
    expect(mine.highlights().map(([first]) => first?.text)).toEqual(
      expect.arrayContaining(["passage", "other"]),
    );
    mine.removeHighlight([fragment]);
    expect(mine.highlights()).toHaveLength(1);
  });

  test("refuses one page file or one page listed twice in a put of many", async () => {
    const cloud = seed();
    const api = open(cloud);
    const notebook = (await ref(api, notebookId)) as DocumentRef;
    const other = "aaaaaaaa-bbbb-4ccc-8ddd-0000000000ff";
    const layers = PageMetadata.create([{ name: "Ink" }]);
    const before = cloud.rootHash;
    const twice = await failure(() =>
      api.putManyPageMetadata(notebook, [
        [drawnPage, layers],
        [other, layers],
      ]),
    );
    expect(twice).toBeInstanceOf(FileTwiceError);
    expect((twice as FileTwiceError).id).toBe(notebookId);
    expect((twice as FileTwiceError).file).toEqual({
      type: "pageMetadata",
      page: other,
    });
    const marks = PageHighlights.create();
    const again = await failure(() =>
      api.putManyHighlights(notebook, [
        [drawnPage, marks],
        [drawnPage, marks],
      ]),
    );
    expect((again as FileTwiceError).file).toEqual({
      type: "highlights",
      page: drawnPage,
    });
    const samePage = await failure(() =>
      api.putManyPageMetadata(notebook, [
        [drawnPage, layers],
        [drawnPage, PageMetadata.create([{ name: "Ink" }])],
      ]),
    );
    expect(samePage).toBeInstanceOf(FileTwiceError);
    expect((samePage as FileTwiceError).id).toBe(notebookId);
    expect((samePage as FileTwiceError).file).toEqual({
      type: "pageMetadata",
      page: drawnPage,
    });
    const sameMarks = await failure(() =>
      api.putManyHighlights(notebook, [
        [drawnPage, marks],
        [drawnPage, PageHighlights.create()],
      ]),
    );
    expect((sameMarks as FileTwiceError).file).toEqual({
      type: "highlights",
      page: drawnPage,
    });
    expect(layers.hasEdits).toBe(true);
    expect(cloud.rootHash).toBe(before);
    await api.putPageMetadata(notebook, drawnPage, layers);
    expect(layers.hasEdits).toBe(false);
  });

  test("moves page files a flat put wrote on to what it wrote", async () => {
    const cloud = seed();
    const api = open(cloud);
    const notebook = (await ref(api, notebookId)) as DocumentRef;
    const [, , layers] = (
      await api.pageMetadata(notebook, drawnPage)
    ).intoInner();
    const [, data] = (await api.pageData(notebook)).intoInner();
    layers.setLayer(0, { name: "Ink" });
    data.setTemplate(0, "Lines");
    await api.putManyPageMetadata(notebook, [[drawnPage, layers]]);
    expect(layers.hasEdits).toBe(false);
    expect(layers.layers()).toEqual([{ name: "Ink" }]);
    // only the file's own hash is checked, so the older reference still puts it
    const written = await api.putPageData(notebook, data);
    expect(data.hasEdits).toBe(false);
    expect(data.templates()[0]).toBe("Lines");
    layers.setLayer(0, { name: "Pen" });
    const again = await api.putPageMetadata(written, drawnPage, layers);
    expect(layers.hasEdits).toBe(false);
    expect((await api.pageMetadata(again, drawnPage)).layers()).toEqual([
      { name: "Pen" },
    ]);
    expect((await api.pageData(again)).templates()[0]).toBe("Lines");
  });

  test("refuses a push of one file read twice, or through another client", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const first = await api.metadata(pdf);
    const second = await api.metadata(pdf);
    first.setStarred(true);
    const before = cloud.rootHash;
    const twice = await failure(() => api.pushAll([first, second]));
    expect(twice).toBeInstanceOf(FileTwiceError);
    expect((twice as FileTwiceError).id).toBe(pdfId);
    expect((twice as FileTwiceError).file).toEqual({ type: "metadata" });
    expect(first.starred).toBe(true);
    expect(first.item.equals(pdf)).toBe(true);

    const other = await open(cloud).metadata(pdf);
    const foreign = await failure(() => api.pushAll([first, other]));
    expect(foreign).toBeInstanceOf(OtherClientError);
    expect(cloud.rootHash).toBe(before);
    await first.push();
  });

  test("fails a push onto a newer copy, leaving the file and its reference", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    await api.rename(pdf, "theirs");
    metadata.setStarred(true);
    const stale = await failure(() => metadata.push());
    expect(stale).toBeInstanceOf(HashChangedError);
    expect(metadata.item.equals(pdf)).toBe(true);
    expect([metadata.hasEdits, metadata.starred]).toEqual([true, true]);
    expect(metadata.name).toBe("a pdf");
  });

  test("merges a push onto a newer copy, keeping both sides' edits", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    const content = await api.content(pdf);
    const theirs = await api.content(pdf);
    theirs.setMargins(50);
    const renamed = await api.rename(await theirs.push(), "theirs");

    metadata.setStarred(true);
    const starred = await metadata.push("merge");
    expect(starred.kind).toBe("document");
    expect(metadata.item.equals(starred)).toBe(true);
    expect(metadata.hasEdits).toBe(false);
    const read = await api.metadata(starred);
    expect([read.name, read.starred]).toEqual(["theirs", true]);

    content.addTag("mine");
    expect(content.item.equals(pdf)).toBe(true);
    const tagged = await content.push("merge");
    expect(tagged.equals(renamed)).toBe(false);
    const reread = await api.content(tagged);
    expect([reread.tags(), reread.margins]).toEqual([["mine"], 50]);
    expect(content.margins).toBe(50);
  });

  test("pulls the account's copy under a file's edits", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    const renamed = await api.rename(pdf, "theirs");
    metadata.setStarred(true);
    await metadata.pull();
    expect(metadata.item.equals(renamed)).toBe(true);
    expect([metadata.name, metadata.starred]).toEqual(["theirs", true]);
    expect(metadata.hasEdits).toBe(true);
    const pushed = await metadata.push();
    expect((await api.metadata(pushed)).starred).toBe(true);
  });

  test("refuses edits while a push runs", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    metadata.setName("mine");
    const pushing = metadata.push();
    expect(() => metadata.setName("again")).toThrow(PutRunningError);
    await expect(metadata.pull()).rejects.toThrow(PutRunningError);
    const pushed = await pushing;
    expect(metadata.item.equals(pushed)).toBe(true);
  });

  test("gives a held file back, to put raw or merge into another", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const held = await api.content(pdf);
    held.addTag("raw");
    const [item, content] = held.intoInner();
    expect(item.equals(pdf)).toBe(true);
    expect(content).toBeInstanceOf(DocumentContent);
    expect(() => held.tags()).toThrow(TypeError);
    const put = await api.putContent(pdf, content);
    expect((await api.content(put)).tags()).toEqual(["raw"]);

    const metadata = await api.metadata(pdf);
    const [, newer] = (
      await api.metadata(await api.rename(put, "theirs"))
    ).intoInner();
    metadata.setStarred(true);
    metadata.merge(newer);
    expect([metadata.name, metadata.starred]).toEqual(["theirs", true]);
    expect(metadata.item.equals(pdf)).toBe(true);
    const pushed = await metadata.push();
    const read = await api.metadata(pushed);
    expect([read.name, read.starred]).toEqual(["theirs", true]);
  });

  test("pushes many files in one write, all or none", async () => {
    const cloud = seed();
    const api = open(cloud);
    const notebook = (await ref(api, notebookId)) as DocumentRef;
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const content = await api.content(notebook);
    const added = content.addPage("end");
    const page = api.blankPage(notebook, added, "RM110");
    page.edit().drawingLayer().addStroke(curve);
    const layers = await api.pageMetadata(notebook, drawnPage);
    layers.setLayers([{ name: "Ink" }]);
    const metadata = await api.metadata(pdf);
    metadata.setStarred(true);
    const before = cloud.rootHash;

    const stale = await api.metadata(pdf);
    await api.rename(pdf, "theirs");
    const renamedRoot = cloud.rootHash;
    stale.setName("mine");
    const failed = await failure(() =>
      api.pushAll([content, page, layers, stale]),
    );
    expect(failed).toBeInstanceOf(HashChangedError);
    expect(cloud.rootHash).toBe(renamedRoot);
    expect(content.item.equals(notebook)).toBe(true);
    expect(content.pageOrder()).toContain(added);
    expect(page.item.equals(notebook)).toBe(true);
    expect(stale.name).toBe("mine");
    expect(before).not.toBe(renamedRoot);

    await api.pushAll([content, page, layers, metadata], "merge");
    expect(content.item.equals(page.item)).toBe(true);
    expect(content.item.equals(layers.item)).toBe(true);
    expect(content.hasEdits).toBe(false);
    const read = await api.content(content.item);
    expect(read.pageOrder()).toContain(added);
    const reread = await api.accountPage(content.item, added);
    expect(reread?.layers()[0]?.strokes()).toHaveLength(1);
    expect((await api.pageMetadata(content.item, drawnPage)).layers()).toEqual([
      { name: "Ink" },
    ]);
    expect((await api.metadata(metadata.item)).starred).toBe(true);
    page[Symbol.dispose]();
  });

  test("pulls many files from one read of the root", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const notebook = (await ref(api, notebookId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    const data = await api.pageData(notebook);
    const highlights = await api.highlights(notebook, drawnPage);
    expect(highlights.highlights()).toEqual([]);
    const renamed = await api.rename(pdf, "theirs");
    const other = await api.pageData(notebook);
    other.setTemplates(["Blank", "Lines"]);
    const written = await other.push();
    metadata.setStarred(true);

    await api.pullAll([metadata, data, highlights]);
    expect(metadata.item.equals(renamed)).toBe(true);
    expect([metadata.name, metadata.starred]).toEqual(["theirs", true]);
    expect(data.item.equals(written)).toBe(true);
    expect(data.templates()).toEqual(["Blank", "Lines"]);
    expect(highlights.item.equals(written)).toBe(true);

    await api.purge(written);
    const lost = await failure(() => api.pullAll([metadata, data]));
    expect(lost).toBeInstanceOf(NotFoundError);
    expect(metadata.item.equals(renamed)).toBe(true);
    expect(data.item.equals(written)).toBe(true);
    expect(data.templates()).toEqual(["Blank", "Lines"]);
  });

  test("adds files to a batch, refusing a copy or another client's at once", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const notebook = (await ref(api, notebookId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    const copy = await api.metadata(pdf);
    const content = await api.content(notebook);
    const data = await api.pageData(notebook);
    const other = await open(cloud).metadata(notebook);
    const batch = api.batch().add(metadata);

    const twice = (() => {
      try {
        batch.add(copy);
      } catch (error) {
        return error;
      }
    })();
    expect(twice).toBeInstanceOf(FileTwiceError);
    expect((twice as FileTwiceError).id).toBe(pdfId);
    expect((twice as FileTwiceError).file).toEqual({ type: "metadata" });
    expect(() => batch.add(metadata)).toThrow(FileTwiceError);
    expect(() => batch.add(other)).toThrow(OtherClientError);
    expect(() => batch.extend([content, data, other])).toThrow(
      OtherClientError,
    );

    metadata.setStarred(true);
    content.addTag("batched");
    data.setTemplates(["Lines"]);
    const before = cloud.rootHash;
    await batch.extend([content, data]).push();
    expect(cloud.rootHash).not.toBe(before);
    expect((await api.metadata(metadata.item)).starred).toBe(true);
    expect((await api.content(content.item)).tags()).toEqual(["batched"]);
    expect(content.item.equals(data.item)).toBe(true);
    await expect(batch.pull()).rejects.toThrow(TypeError);
    expect(() => batch.add(copy)).toThrow(TypeError);

    const renamed = await api.rename(metadata.item, "theirs");
    await api.batch().add(metadata).pull();
    expect(metadata.item.equals(renamed)).toBe(true);
    expect(metadata.name).toBe("theirs");
  });

  test("refuses the same file object twice in pushAll as two copies", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    metadata.setStarred(true);
    const before = cloud.rootHash;
    const twice = await failure(() => api.pushAll([metadata, metadata]));
    expect(twice).toBeInstanceOf(FileTwiceError);
    expect(cloud.rootHash).toBe(before);
    metadata.setName("still editable");
    expect((await api.metadata(await metadata.push())).starred).toBe(true);
  });

  test("names a changed file in pushAll by the kind of its reference", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const folder = (await ref(api, folderId)) as FolderRef;
    const metadata = await api.metadata(pdf);
    const content = await api.content(folder);
    await api.rename(pdf, "theirs");
    metadata.setStarred(true);
    content.addTag("mine");
    const stale = await failure(() => api.pushAll([content, metadata]));
    expect(stale).toBeInstanceOf(HashChangedError);
    const current = (stale as HashChangedError).current;
    expect([current.id, current.kind]).toEqual([pdfId, "document"]);
  });

  test("names a changed item by any typed file of it in pushAll", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(new ItemRef(pdf.id, pdf.hash));
    const content = await api.content(pdf);
    await api.rename(pdf, "theirs");
    metadata.setStarred(true);
    content.addTag("mine");
    const stale = await failure(() => api.pushAll([metadata, content]));
    expect(stale).toBeInstanceOf(HashChangedError);
    expect((stale as HashChangedError).current.kind).toBe("document");
  });

  test("refuses an unknown onConflict before lending the file", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    metadata.setStarred(true);
    await expect(metadata.push(5 as never)).rejects.toThrow(TypeError);
    await expect(api.pushAll([metadata], "Merge" as never)).rejects.toThrow(
      TypeError,
    );
    await expect(
      api
        .batch()
        .add(metadata)
        .push(undefined as never),
    ).resolves.toBeUndefined();
    metadata.setName("again");
    await metadata.push("merge");
    expect((await api.metadata(metadata.item)).name).toBe("again");
  });

  test("puts a held file raw, which stays held", async () => {
    const cloud = seed();
    const api = open(cloud);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const metadata = await api.metadata(pdf);
    metadata.setName("put");
    const put = await api.putMetadata(pdf, metadata);
    expect(metadata.hasEdits).toBe(false);
    expect(metadata.item.equals(pdf)).toBe(true);
    metadata.setStarred(true);
    const pushed = await metadata.push("merge");
    const read = await api.metadata(pushed);
    expect([read.name, read.starred]).toEqual(["put", true]);
    expect(put.equals(pdf)).toBe(false);

    const content = await api.content(pushed);
    content.addTag("put");
    await api.putContent(pushed, content);
    expect(content.item.equals(pushed)).toBe(true);
    content.addTag("pushed");
    const tagged = await content.push("merge");
    expect((await api.content(tagged)).tags()).toEqual(["put", "pushed"]);
  });

  test("checks counts and dates before they reach the core", async () => {
    const cloud = seed();
    expect(() => open(cloud, { maxCacheChars: Number.NaN })).toThrow(
      RangeError,
    );
    expect(() => open(cloud, { maxGenerationRetries: -1 })).toThrow(RangeError);
    expect(() => open(cloud, { maxSessionRenewals: "1" as never })).toThrow(
      TypeError,
    );
    expect(() => fetchPlatform({ requestTimeoutMs: Number.NaN })).toThrow(
      RangeError,
    );
    const api = open(cloud);
    await expect(
      api.createDocument("a pdf", { kind: "pdf", body: pdfBytes }, "root", {
        margins: -3,
      }),
    ).rejects.toThrow(RangeError);
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const content = await api.content(pdf);
    expect(() => content.setCover(1.5)).toThrow(RangeError);
    const before = cloud.rootHash;
    await expect(content.setPageCount(-1)).rejects.toThrow(RangeError);
    content.addTag("still");
    await content.push();
    expect(cloud.rootHash).not.toBe(before);
  });

  test("sets an epub's page count, refusing a document with a pdf", async () => {
    const cloud = seed();
    const api = open(cloud);
    const epub = await api.createDocument("a book", {
      kind: "epub",
      body: pdfBytes,
    });
    const content = await api.content(epub);
    expect(await content.setPageCount(3)).toBe(content);
    const pages = content.pages() ?? [];
    expect(pages).toHaveLength(3);
    expect(content.redirectionPageMap()).toEqual([0, 1, 2]);
    expect([content.pageCount, content.originalPageCount]).toEqual([3, 3]);
    const put = await content.push();
    expect((await api.content(put)).pages()).toEqual(pages);
    await expect(content.setPageCount(1.5)).rejects.toThrow(RangeError);

    const pdf = (await ref(api, pdfId)) as DocumentRef;
    const pdfContent = await api.content(pdf);
    pdfContent.setFileType("epub");
    expect(await failure(() => pdfContent.setPageCount(2))).toMatchObject({
      name: "ContentEditError",
      reason: "hasPdf",
    });
    expect(pdfContent.pages()).toBeUndefined();
  });

  test("creates a template from its definition", async () => {
    const cloud = seed();
    const api = open(cloud);
    const folder = (await ref(api, folderId)) as FolderRef;
    const definition = Template.create("checks", "portrait").setAuthor("me");
    const made = await api.createTemplate(definition, folder);
    expect(made).toBeInstanceOf(TemplateRef);
    expect(cloud.item(made.id)).toMatchObject({
      kind: "template",
      name: "checks",
      parent: folderId,
    });
    expect(
      new TextDecoder().decode(cloud.file(made.id, `${made.id}.content`)),
    ).toBe("null");
    const read = await api.template(made);
    expect([read.name, read.author]).toEqual(["checks", "me"]);
    read.setAuthor("you");
    const pushed = await read.push();
    expect(read.item.equals(pushed)).toBe(true);
    expect((await api.template(pushed)).author).toBe("you");

    // a .metadata and a definition pushed together may not name it two ways
    const metadata = await api.metadata(pushed);
    const again = await api.template(pushed);
    metadata.setName("one name");
    again.setName("another");
    expect(
      await failure(() => api.batch().add(metadata).add(again).push()),
    ).toMatchObject({ name: "TwoNamesError", id: made.id });
  });

  test("names each failure", async () => {
    const cloud = seed();
    const api = open(cloud, { maxGenerationRetries: 0 });
    const pdf = (await ref(api, pdfId)) as DocumentRef;
    expect((await failure(() => api.body(pdf, "epub"))).name).toBe(
      "NoBodyError",
    );
    const nowhere = new ItemRef(
      "aaaaaaaa-bbbb-4ccc-8ddd-00000000dead",
      "0".repeat(64),
    );
    expect(
      (await failure(() => api.moveTo(pdf, nowhere as unknown as FolderRef)))
        .name,
    ).toBe("TypeError");
    // the first loss, against the root the client holds, reads the root and goes again
    cloud.stealRaces(2);
    const raced = await failure(() => api.rename(pdf, "raced"));
    expect(raced.name).toBe("GenerationConflictError");
    expect(typeof (raced as GenerationConflictError).sent).toBe("bigint");
    const renamed = await api.rename(pdf, "renamed");
    const stale = await failure(() => api.rename(pdf, "stale"));
    expect(stale).toBeInstanceOf(HashChangedError);
    expect((stale as HashChangedError).current.equals(renamed)).toBe(true);
    expect((await api.metadata(renamed)).name).toBe("renamed");
    expect(() => new ItemRef("nope", "x")).toThrow(TypeError);
    expect(
      await failure(() =>
        api.createDocumentFromArchive(new Uint8Array([1, 2, 3])),
      ),
    ).toMatchObject({ name: "ArchiveError", reason: "unreadable" });
  });

  test("checks and mints ids, and names a body's media type", () => {
    const minted = mintId();
    expect(isId(minted)).toBe(true);
    expect(isId(minted.toUpperCase())).toBe(false);
    expect(isFileHash("0".repeat(64))).toBe(true);
    expect(isFileHash("0".repeat(63))).toBe(false);
    expect(bodyMime("epub")).toBe("application/epub+zip");
    expect(DEFAULT_ARCHIVE_MAX_BYTES).toBe(1073741824n);
  });

  test("lists every item in one call, as item by item", async () => {
    const cloud = seed();
    const api = open(cloud);
    await api.rename(await ref(api, pdfId), "Grüße 📓");
    const folder = (await ref(api, folderId)) as FolderRef;
    await api.moveTo(await ref(api, pdfId), folder);
    const refs = await api.listRefs();
    const listing = await api.listItems();
    const named = listing.items;
    expect(named.length).toBe(refs.length);
    expect(named.map(({ item }) => item.id)).toEqual(refs.map(({ id }) => id));
    expect(named.at(-1)).toBeUndefined();
    expect(named.at(refs.length)).toBeUndefined();
    expect(listing.unreadable()).toEqual([]);
    for (const listed of named) {
      const metadata = await api.metadata(listed.item);
      expect(listed.metadata.toJSON()).toEqual(metadata.toJSON());
      for (const key of [
        "name",
        "parent",
        "starred",
        "kind",
        "lastModified",
        "createdTime",
        "lastOpened",
        "lastOpenedPage",
        "deleted",
        "metadataModified",
        "modified",
        "synced",
        "isNew",
        "source",
        "version",
      ] as const) {
        expect(listed.metadata[key]).toEqual(metadata[key]);
      }
      expect(listed.item.kind).toBe(metadata.kind);
      expect(listed.content).toBeUndefined();
    }
    expect(named.map(({ metadata }) => metadata.name)).toContain("Grüße 📓");
    expect(named.map(({ metadata }) => metadata.parent)).toContain(folderId);
    const edited = named.find(({ item }) => item.id === pdfId)?.metadata;
    expect(edited?.setName("edited").name).toBe("edited");

    const full = await api.listItemsWithContent();
    for (const listed of full.items) {
      expect(listed.content?.toJSON()).toEqual(
        (await api.content(listed.item)).toJSON(),
      );
    }
  });

  test("keeps a cache that a later session starts from", async () => {
    const cloud = seed();
    const api = open(cloud);
    await api.metadata(await ref(api, pdfId));
    const dump = api.raw().dumpCache();
    const warm = open(cloud);
    expect(warm.raw().loadCache(dump)).toBe(true);
    const pdf = await ref(warm, pdfId);
    cloud.resetTraffic();
    await warm.metadata(pdf);
    const reads = cloud
      .requests()
      .filter(({ url }) => url.includes("/sync/v3/files/"));
    expect(reads).toEqual([]);
    warm.raw().clearCache();
    warm.setSession(SessionToken.parse(sessionToken()));
    await warm.metadata(pdf);
    expect(
      cloud.requests().filter(({ url }) => url.includes("/sync/v3/files/")),
    ).not.toEqual([]);
  });
});

describe("the state stores", () => {
  async function exercise(state: StateStore) {
    expect(await state.load()).toEqual({ records: [] });
    await state.append([new Uint8Array([1]), new Uint8Array([2])]);
    await state.append([new Uint8Array([3])]);
    expect(await state.load()).toEqual({
      records: [new Uint8Array([1]), new Uint8Array([2]), new Uint8Array([3])],
    });
    await state.replace(new Uint8Array([9]));
    await state.append([new Uint8Array([4])]);
    expect(await state.load()).toEqual({
      snapshot: new Uint8Array([9]),
      records: [new Uint8Array([4])],
    });
    await state.clear();
    expect(await state.load()).toEqual({ records: [] });
  }

  test("keep saved state in memory", async () => {
    await exercise(new MemoryState());
  });

  test("keep saved state in IndexedDB", async () => {
    const { IDBFactory } = await import("fake-indexeddb");
    await exercise(
      await IndexedDbState.open(new AccountId(ACCOUNT_ID), new IDBFactory()),
    );
  });
});

describe("the fetch platform", () => {
  function flaky(cloud: FakeCloud, failures: ("throw" | 500)[]) {
    return async (url: string, init: RequestInit): Promise<Response> => {
      const next = failures.shift();
      if (next === "throw") {
        throw new TypeError("fetch failed");
      } else if (next === 500) {
        return new Response("try later", { status: 500 });
      } else {
        return await cloud.fetch(url, init);
      }
    };
  }

  test("retries what is safe to repeat", async () => {
    const cloud = seed();
    const api = session(sessionToken(), {
      ...hosts,
      fetch: flaky(cloud, ["throw", 500]),
    });
    expect(await api.listRefs()).toHaveLength(3);
  });

  test("gives up after its retries, and never repeats a root write", async () => {
    const cloud = seed();
    const failing = session(sessionToken(), {
      ...hosts,
      maxTransientRetries: 1,
      fetch: flaky(cloud, ["throw", "throw"]),
    });
    expect((await failure(() => failing.listRefs())).name).toBe(
      "TransportError",
    );

    const pdf = await ref(open(cloud), pdfId);
    let rootWrites = 0;
    const once = session(sessionToken(), {
      ...hosts,
      async fetch(url, init) {
        if (init.method === "PUT" && url.endsWith("/sync/v3/root")) {
          rootWrites += 1;
          return new Response("down", { status: 503 });
        } else {
          return await cloud.fetch(url, init);
        }
      },
    });
    const error = await failure(() => once.rename(pdf, "renamed"));
    expect(error.name).toBe("ResponseError");
    expect(rootWrites).toBe(1);
  });

  test("sends a batch a few at a time and settles each in order", async () => {
    const cloud = seed();
    let inFlight = 0;
    let most = 0;
    const platform = fetchPlatform({
      concurrency: 2,
      maxTransientRetries: 0,
      async fetch(url, init) {
        inFlight += 1;
        most = Math.max(most, inFlight);
        await new Promise((resolve) => setTimeout(resolve, 1));
        inFlight -= 1;
        if (url.endsWith("/unreachable")) {
          throw new TypeError("offline");
        } else {
          return await cloud.fetch(url, init);
        }
      },
    });
    const get = (path: string) => ({
      method: "GET" as const,
      url: `${RAW_HOST}/sync/${path}`,
      headers: [["Authorization", `Bearer ${sessionToken()}`]] as [
        string,
        string,
      ][],
      retryable: true,
      statusOnly: false,
    });
    const settled = await platform.sendMany([
      get("v4/root"),
      get("v3/files/missing"),
      get("v3/files/unreachable"),
      get(`v3/files/${cloud.rootHash}`),
    ]);
    expect(most).toBe(2);
    const answers = settled.map((one) =>
      one.status === "fulfilled" ? one.value : undefined,
    );
    expect(answers.map((answer) => answer?.status)).toEqual([
      200,
      404,
      undefined,
      200,
    ]);
    expect(settled[2]).toMatchObject({
      status: "rejected",
      reason: new TypeError("offline"),
    });
    expect(answers[3]?.body).toEqual(cloud.blob(cloud.rootHash)!);
    expect(answers[3]?.sha256).toBe(cloud.rootHash);
    expect(answers[1]?.sha256).toBe(
      sha256(answers[1]?.body ?? new Uint8Array()),
    );
    const [statusOnly] = await platform.sendMany([
      { ...get(`v3/files/${cloud.rootHash}`), statusOnly: true },
    ]);
    expect(statusOnly).toMatchObject({
      status: "fulfilled",
      value: { status: 200, sha256: sha256(new Uint8Array()) },
    });

    const unwatched = new AbortController().signal;
    const refused = await platform.download(
      get("v3/files/missing"),
      () => undefined,
      unwatched,
    );
    expect(refused).toMatchObject({ status: 404 });
    const received: number[] = [];
    const kept = await platform.download(
      get(`v3/files/${cloud.rootHash}`),
      (bytes) => received.push(bytes),
      unwatched,
    );
    const size = cloud.blob(cloud.rootHash)!.length;
    expect(kept).toEqual({ sha256: cloud.rootHash, size });
    expect(received.at(0)).toBe(0);
    expect(received.at(-1)).toBe(size);

    const stopping = new AbortController();
    stopping.abort();
    await expect(
      platform.download(
        get(`v3/files/${cloud.rootHash}`),
        () => undefined,
        stopping.signal,
      ),
    ).rejects.toThrow();
    expect(await platform.store.has([cloud.rootHash, "missing"])).toEqual([
      true,
      false,
    ]);
  });

  const request = {
    method: "GET" as const,
    url: `${RAW_HOST}/sync/v3/files/slow`,
    headers: [] as [string, string][],
    retryable: true,
    statusOnly: false,
  };

  /** an answer whose body comes a byte every `gapMs`, failing as `signal` aborts */
  function trickling(
    bytes: number,
    gapMs: number,
    signal: AbortSignal | null | undefined,
  ): Response {
    let sent = 0;
    const body = new ReadableStream<Uint8Array>({
      async pull(controller) {
        await new Promise((resolve) => setTimeout(resolve, gapMs));
        if (signal?.aborted === true) {
          controller.error(signal.reason);
        } else if (sent === bytes) {
          controller.close();
        } else {
          sent += 1;
          controller.enqueue(new Uint8Array([sent]));
        }
      },
    });
    return new Response(body);
  }

  test("times the wait between bytes, not the whole answer", async () => {
    const platform = fetchPlatform({
      requestTimeoutMs: 40,
      maxTransientRetries: 0,
      fetch: async (_, init) => trickling(8, 10, init.signal),
    });
    const [settled] = await platform.sendMany([request]);
    expect(settled).toMatchObject({
      status: "fulfilled",
      value: { status: 200, body: new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]) },
    });
    const stalled = fetchPlatform({
      requestTimeoutMs: 40,
      maxTransientRetries: 0,
      fetch: async (_, init) => trickling(2, 80, init.signal),
    });
    const [given] = await stalled.sendMany([request]);
    expect(given).toMatchObject({ status: "rejected" });
  });

  test("retries an answer whose body fails partway", async () => {
    let tries = 0;
    const platform = fetchPlatform({
      async fetch() {
        tries += 1;
        if (tries === 1) {
          const broken = new ReadableStream<Uint8Array>({
            start(controller) {
              controller.enqueue(new Uint8Array([1]));
              controller.error(new TypeError("connection reset"));
            },
          });
          return new Response(broken);
        } else {
          return new Response(new Uint8Array([1, 2]));
        }
      },
    });
    const [settled] = await platform.sendMany([request]);
    expect(settled).toMatchObject({
      status: "fulfilled",
      value: { body: new Uint8Array([1, 2]) },
    });
    expect(tries).toBe(2);
  });

  test("takes a limit too long for a timer as no limit", async () => {
    const platform = fetchPlatform({
      requestTimeoutMs: 30 * 24 * 3600 * 1000,
      maxTransientRetries: 0,
      fetch: async () => {
        await new Promise((resolve) => setTimeout(resolve, 20));
        return new Response(new Uint8Array([1]));
      },
    });
    const [settled] = await platform.sendMany([request]);
    expect(settled).toMatchObject({ status: "fulfilled" });
  });

  test("stops waiting to retry once a download is stopped", async () => {
    const platform = fetchPlatform({
      fetch: async () =>
        new Response(null, { status: 429, headers: { "retry-after": "30" } }),
    });
    const stopping = new AbortController();
    const started = Date.now();
    const download = platform.download(
      request,
      () => undefined,
      stopping.signal,
    );
    setTimeout(() => stopping.abort(new Error("stopped")), 20);
    await expect(download).rejects.toThrow("stopped");
    expect(Date.now() - started).toBeLessThan(5000);
  });
});

async function exercise(store: Store): Promise<void> {
  const one = new Uint8Array([1]);
  const two = new Uint8Array([2, 2]);
  expect(await store.has(["one", "two"])).toEqual([false, false]);
  expect(await store.get("one")).toBeUndefined();
  await store.put([
    ["one", one],
    ["two", two],
  ]);
  await store.put([]);
  expect(await store.has(["two", "three", "one"])).toEqual([true, false, true]);
  expect(await store.get("two")).toEqual(two);
  await store.retain(["two", "never held"]);
  expect(await store.has(["one", "two"])).toEqual([false, true]);
  await store.retain([]);
  expect(await store.has([])).toEqual([]);
  expect(await store.get("two")).toBeUndefined();
}

describe("the size of a batch", () => {
  function counting(cloud: FakeCloud, maxBatch?: number) {
    const inner = fetchPlatform({
      fetch: cloud.fetch,
      ...(maxBatch === undefined ? {} : { maxBatch }),
    });
    const sizes: number[] = [];
    const platform = {
      ...inner,
      sendMany(requests: Parameters<typeof inner.sendMany>[0]) {
        sizes.push(requests.length);
        return inner.sendMany(requests);
      },
    };
    return { platform, sizes };
  }

  function account(folders: number): FakeCloud {
    const cloud = new FakeCloud();
    const seeding = cloud.seeding();
    for (let index = 0; index < folders; index += 1) {
      const suffix = index.toString(16).padStart(12, "0");
      // named apart, so no two share a `.metadata` blob and each is read
      seeding.folder(`aaaaaaaa-bbbb-4ccc-8ddd-${suffix}`, `folder ${index}`);
    }
    seeding.put();
    return cloud;
  }

  test("is what the platform says it takes", async () => {
    const cloud = account(5000);
    const { platform, sizes } = counting(cloud, 100);
    expect(platform.maxBatch).toBe(100);
    const api = session(sessionToken(), { ...hosts, platform });
    await api.listRefs();
    sizes.length = 0;
    expect((await api.listItems()).items).toHaveLength(5000);
    // the root, the indexes of a hundred items, then their metadata
    expect(sizes).toEqual([1, ...new Array(100).fill(100)]);
    // ten thousand requests, which a loaded machine takes longer over than the default allows
  }, 60_000);

  test("is 1024 for a platform that does not say", async () => {
    const cloud = account(1025);
    const { platform, sizes } = counting(cloud);
    expect(platform.maxBatch).toBeUndefined();
    const api = session(sessionToken(), { ...hosts, platform });
    await api.listRefs();
    sizes.length = 0;
    await api.listItems();
    expect(sizes).toEqual([1, 1024, 1024, 1, 1]);
  }, 60_000);

  test("is refused when it is not a count", () => {
    const cloud = new FakeCloud();
    for (const maxBatch of [0, -1, 1.5, Number.NaN]) {
      expect(() => counting(cloud, maxBatch)).toThrow(RangeError);
      const { platform } = counting(cloud);
      const stated = { ...platform, maxBatch };
      expect(() =>
        session(sessionToken(), { ...hosts, platform: stated }),
      ).toThrow(TypeError);
    }
  });
});

describe("the stores", () => {
  test("keep blobs in memory", async () => {
    await exercise(new MemoryStore());
  });

  test("keep blobs in IndexedDB", async () => {
    const { IDBFactory } = await import("fake-indexeddb");
    const factory = new IDBFactory();
    const account = new AccountId(ACCOUNT_ID);
    await exercise(await IndexedDbStore.open(account, factory));
    const reopened = await IndexedDbStore.open(account, factory);
    await reopened.put([["kept", new Uint8Array([3])]]);
    expect(
      await (await IndexedDbStore.open(account, factory)).get("kept"),
    ).toEqual(new Uint8Array([3]));
  });
});

/** a socket that opened, rather than the answer that refused it */
function opened(answer: PlatformSocket | PlatformResponse): PlatformSocket {
  if ("receive" in answer) {
    return answer;
  } else {
    throw new Error(`refused with a ${answer.status}`);
  }
}

describe("the notification socket", () => {
  test("opens with headers where the runtime sends them", async () => {
    const seen: (string | null)[] = [];
    const server = Bun.serve({
      port: 0,
      fetch(request, server) {
        seen.push(request.headers.get("authorization"));
        if (request.headers.get("authorization") !== "Bearer good") {
          return new Response("no", { status: 401 });
        } else if (new URL(request.url).pathname === "/notifications") {
          return server.upgrade(request)
            ? undefined
            : new Response("not a socket", { status: 400 });
        } else {
          return new Response("{}");
        }
      },
      websocket: {
        open(socket) {
          socket.send("hello");
          socket.send(new Uint8Array([1, 2]));
        },
        message(socket) {
          socket.close();
        },
      },
    });
    try {
      const url = `ws://localhost:${server.port}/notifications`;
      const socket = opened(
        await connectWebSocket(url, [["Authorization", "Bearer good"]]),
      );
      expect(await socket.receive()).toBe("hello");
      expect(await socket.receive()).toEqual(new Uint8Array([1, 2]));
      await socket.close();
      expect(await socket.receive()).toBeNull();
      expect(seen).toEqual(["Bearer good"]);

      // the handshake hides its 401, so the host is asked once what it was
      const refused = await connectWebSocket(url, [
        ["Authorization", "Bearer bad"],
      ]);
      expect(refused).toEqual({
        status: 401,
        body: new TextEncoder().encode("no"),
      });
      expect(seen).toEqual(["Bearer good", "Bearer bad", "Bearer bad"]);

      // a handshake that fails with the session in order is a failure to retry
      await expect(
        connectWebSocket(`ws://localhost:${server.port}/elsewhere`, [
          ["Authorization", "Bearer good"],
        ]),
      ).rejects.toThrow("the notification socket");
      // and so is one whose host cannot be asked
      await expect(
        connectWebSocket(url, [["Authorization", "Bearer bad"]], async () => {
          throw new TypeError("offline");
        }),
      ).rejects.toThrow("the notification socket");
    } finally {
      await server.stop(true);
    }
  });

  test("stops at once when the session is refused, rather than opening again", async () => {
    const asked: string[] = [];
    const server = Bun.serve({
      port: 0,
      fetch(request) {
        asked.push(
          request.headers.get("upgrade") === "websocket"
            ? "handshake"
            : new URL(request.url).pathname,
        );
        return new Response("token expired", { status: 401 });
      },
    });
    try {
      const api = session(sessionToken(), {
        ...hosts,
        rawHost: `http://localhost:${server.port}`,
      });
      const notifications = api.notifications();
      const refused = (await failure(() =>
        notifications[Symbol.asyncIterator]().next(),
      )) as Error & {
        status?: number;
        body?: string;
      };
      expect([refused.name, refused.status, refused.body]).toEqual([
        "UnauthorizedError",
        401,
        "token expired",
      ]);
      expect(asked).toEqual(["handshake", "/sync/v4/root"]);
      await notifications[Symbol.asyncDispose]();
    } finally {
      await server.stop(true);
    }
  });

  test("is authorized by a session rule in a Chrome extension", async () => {
    const updates: unknown[] = [];
    const rules = {
      async updateSessionRules(update: unknown) {
        updates.push(update);
      },
    };
    const authorization = new SocketAuthorization(rules, { ruleId: 7 });
    await authorization.install("wss://raw.test/notifications/ws/json/1", [
      ["Authorization", "Bearer token"],
    ]);
    await authorization.remove();
    expect(updates).toEqual([
      {
        removeRuleIds: [7],
        addRules: [
          {
            id: 7,
            priority: 1,
            action: {
              type: "modifyHeaders",
              requestHeaders: [
                {
                  header: "Authorization",
                  operation: "set",
                  value: "Bearer token",
                },
              ],
            },
            condition: {
              urlFilter: "||raw.test/",
              resourceTypes: ["websocket"],
            },
          },
        ],
      },
      { removeRuleIds: [7] },
    ]);

    // outside an extension there is nothing to remove
    await removeSocketAuthorization();
    const scope = globalThis as { chrome?: unknown };
    scope.chrome = {
      declarativeNetRequest: rules,
      runtime: { id: "extension-id" },
    };
    const sockets = globalThis as { WebSocket: typeof WebSocket };
    const RealSocket = sockets.WebSocket;
    const server = Bun.serve({
      port: 0,
      fetch: (request, server) =>
        server.upgrade(request) ? undefined : new Response("no"),
      websocket: { message() {} },
    });
    try {
      await removeSocketAuthorization();
      expect(updates).toHaveLength(3);
      // as a browser, whose `WebSocket` cannot send the header itself and
      // refuses a second argument that is not a list of protocols
      sockets.WebSocket = class extends RealSocket {
        constructor(url: string | URL, protocols?: string | string[]) {
          if (typeof protocols === "object" && !Array.isArray(protocols)) {
            throw new SyntaxError("not a list of protocols");
          }
          super(url, protocols);
        }
      };
      const socket = opened(
        await connectWebSocket(`ws://localhost:${server.port}/`, [
          ["Authorization", "Bearer token"],
        ]),
      );
      await socket.close();
      expect(updates[3]).toMatchObject({
        addRules: [
          {
            condition: {
              urlFilter: `||localhost:${server.port}/`,
              initiatorDomains: ["extension-id"],
            },
          },
        ],
      });
    } finally {
      sockets.WebSocket = RealSocket;
      delete scope.chrome;
      await server.stop(true);
    }
  });
});
