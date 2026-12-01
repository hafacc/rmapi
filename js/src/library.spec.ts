/**
 * the offline library end to end: load, edit offline, save, load again from
 * what was saved, sync, and a second replica converging
 */
import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  AccountId,
  AlreadyOpenError,
  AuthorError,
  Client,
  type ClientOptions,
  CopyError,
  Document,
  DocumentContent,
  type DocumentPage,
  type DocumentRef,
  type DownloadProgress,
  type EntryFile,
  Folder,
  FolderContent,
  fetchPlatform,
  IndexedDbState,
  IndexedDbStore,
  Library,
  LibraryInUseError,
  LibraryTemplate,
  type LoadError,
  MemoryState,
  MemoryStore,
  NotHeldError,
  NotInTrashError,
  OnTabletError,
  OtherDocumentError,
  Page,
  PageSize,
  PutRunningError,
  Root,
  SessionToken,
  SignedOutError,
  type SyncProgress,
  Template,
  type TemplateRef,
  Trash,
  UnauthorizedError,
} from "./index.js";
import { newMissingFolder } from "./library.js";
import {
  ACCOUNT_ID,
  AUTH_HOST,
  FakeCloud,
  RAW_HOST,
  sessionToken,
  UPLOAD_HOST,
} from "./test-cloud.js";
import { failure } from "./test-support.js";

const folderId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000001";
const pdfId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
const notebookId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000003";
const templateId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000004";
const drawnPage = "cccccccc-dddd-4eee-8fff-000000000001";
const blankPage = "cccccccc-dddd-4eee-8fff-000000000002";
const missing = "aaaaaaaa-bbbb-4ccc-8ddd-00000000dead";
const pdfBytes = new TextEncoder().encode("%PDF-1.4 a small pdf");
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

/** write one of an item's files as the tablet would, dating the item */
function putFile(
  cloud: FakeCloud,
  id: string,
  name: string,
  bytes: Uint8Array,
  lastModified: number,
): void {
  cloud.metadataEdit(id)?.setLastModified(new Date(lastModified)).put();
  cloud.writeFile(id, name, bytes);
}

function client(
  cloud: FakeCloud,
  options: ClientOptions = {},
  session: string = sessionToken(),
): Client {
  return Client.fromSession(SessionToken.parse(session), {
    authHost: AUTH_HOST,
    rawHost: RAW_HOST,
    uploadHost: UPLOAD_HOST,
    fetch: cloud.fetch,
    maxTransientRetries: 0,
    ...options,
  });
}

async function open(
  cloud: FakeCloud,
  state: MemoryState = new MemoryState(),
  store: MemoryStore = new MemoryStore(),
): Promise<Library> {
  return await Library.load(client(cloud, { state, store }));
}

function names(library: Library): Record<string, string> {
  return Object.fromEntries(
    library.entries().map(({ id, name }) => [id, name]),
  );
}

/** what a person sees of each item */
function shape(library: Library): unknown[] {
  return library.entries().map((entry) => ({
    id: entry.id,
    name: entry.name,
    starred: entry.starred,
    top: entry.top,
    kind: entry instanceof Document ? entry.kind : "folder",
  }));
}

describe("the offline library", () => {
  test("edits offline, survives a restart, syncs, and a second replica converges", async () => {
    const cloud = seed();
    const state = new MemoryState();
    const store = new MemoryStore();

    const first = await open(cloud, state, store);
    expect(first.entries()).toEqual([]);
    const progress: number[] = [];
    const read = new Set<string>();
    const fetched = await first.sync({
      onProgress(reported) {
        if (reported.stage === "fetching") {
          progress.push(reported.loaded);
          if (reported.last !== undefined) {
            read.add(reported.last);
          }
        }
      },
    });
    expect([...read].sort()).toEqual([folderId, pdfId, notebookId].sort());
    expect(fetched.kind).toBe("upToDate");
    expect(progress.length).toBeGreaterThan(0);
    expect(names(first)).toEqual({
      [folderId]: "a folder",
      [pdfId]: "a pdf",
      [notebookId]: "a notebook",
    });
    expect(first.lastSyncedAt()).toBeInstanceOf(Date);
    const pdf = first.document(pdfId) as Document;
    expect(await pdf.body()).toEqual({ kind: "pdf", bytes: pdfBytes });
    await first.save();

    cloud.setOffline(true);
    const folder = first.folder(folderId) as Folder;
    const moved = pdf.rename("renamed offline").moveTo(folder);
    expect([moved.name, moved.parent()]).toMatchObject([
      "renamed offline",
      { id: folderId },
    ]);
    expect(pdf.name).toBe("a pdf");
    const notebook = first.document(notebookId) as Document;
    const added = await notebook.addPage("end");
    expect(first.unsent()).toBeGreaterThan(0);
    expect(await failure(() => first.sync())).toMatchObject({
      name: "TransportError",
      transient: true,
    });
    expect(first.status().lastFailure?.kind).toBe("offline");
    await first.save();
    first[Symbol.dispose]();
    expect(() => first.entries()).toThrow(SignedOutError);
    expect(() => folder.children()).toThrow(SignedOutError);

    const second = await open(cloud, state, store);
    expect(names(second)[pdfId]).toBe("renamed offline");
    expect(second.document(pdfId)?.parent()).toBeInstanceOf(Folder);
    expect(
      (second.folder(folderId) as Folder).children().map(({ id }) => id),
    ).toEqual([pdfId]);
    const pages = await (second.document(notebookId) as Document).pages();
    expect(pages.map(({ id }) => id)).toEqual([drawnPage, blankPage, added.id]);

    cloud.setOffline(false);
    const sent = await second.sync();
    expect(sent.kind).toBe("synced");
    expect(sent.report.conflicts).toEqual([]);
    expect(second.unsent()).toBe(0);
    expect(cloud.isWhole()).toBe(true);
    const account = cloud.item(pdfId);
    expect(account?.name).toBe("renamed offline");
    expect(account?.parent).toBe(folderId);
    expect(second.document(pdfId)?.hash).toBe(account!.hash);

    const other = await open(cloud);
    expect((await other.sync()).kind).toBe("upToDate");
    expect(shape(other)).toEqual(shape(second));

    other.document(pdfId)?.rename("renamed on the phone");
    second.document(pdfId)?.star(true);
    await other.sync();
    await second.sync();
    await other.sync();
    expect(shape(other)).toEqual(shape(second));
    const merged = second.document(pdfId);
    expect([merged?.name, merged?.starred]).toEqual([
      "renamed on the phone",
      true,
    ]);
    expect(second.conflicts()).toEqual([]);
    expect(second.status()).toEqual({ active: 0, running: false });
  });

  test("reports a body's bytes as it is stored, and stops when its signal aborts", async () => {
    const cloud = seed();
    const library = await open(cloud, new MemoryState(), new MemoryStore());
    await library.sync();
    const pdf = library.document(pdfId) as Document;

    const stopping = new AbortController();
    stopping.abort(new Error("not now"));
    await expect(
      pdf.storeBody(undefined, { signal: stopping.signal }),
    ).rejects.toThrow("not now");
    expect(await (pdf.bodyFile() as EntryFile).isStored()).toBe(false);

    const heard: DownloadProgress[] = [];
    await pdf.storeBody(undefined, {
      onProgress: (progress) => heard.push(progress),
    });
    const whole = { received: pdfBytes.length, size: pdfBytes.length };
    expect(heard.at(-1)).toEqual(whole);
    expect(heard.every(({ size }) => size === pdfBytes.length)).toBe(true);

    heard.length = 0;
    await (pdf.bodyFile() as EntryFile).store({
      onProgress: (progress) => heard.push(progress),
    });
    expect(heard).toEqual([whole]);
  });

  test("keeps bodies in the store it is given, and lets go of what nothing names", async () => {
    const cloud = seed();
    const store = new MemoryStore();
    const library = await open(cloud, new MemoryState(), store);
    await library.sync();
    const pdf = library.document(pdfId) as Document;
    const stored = await pdf.storeBody();
    expect([stored.kind, stored.size]).toEqual([
      "pdf",
      BigInt(pdfBytes.length),
    ]);
    expect(await store.get(stored.sha256)).toEqual(pdfBytes);
    expect(await pdf.localSizeBytes()).toBeGreaterThan(0n);
    pdf.trash().purge();
    await library.sync();
    await library.pruneStore();
    expect(await store.get(stored.sha256)).toBeUndefined();
    expect(cloud.item(pdfId)).toBeUndefined();
    expect(await failure(() => pdf.rename("gone"))).toBeInstanceOf(
      NotHeldError,
    );
  });

  test("gives up a body the platform cannot find to send, rather than failing the sync", async () => {
    const cloud = seed();
    const store = new (class extends MemoryStore {
      override async has(hashes: string[]): Promise<boolean[]> {
        return hashes.map(() => true);
      }
    })();
    const library = await open(cloud, new MemoryState(), store);
    await library.sync();
    const made = await library
      .root()
      .createDocument("a paper", { kind: "pdf", body: pdfBytes });
    store.blobs.clear();
    const { report } = await library.sync();
    expect(report.lostEdits.map(({ id, reason }) => [id, reason])).toEqual([
      [made.id, "noBody"],
    ]);
    expect(cloud.item(made.id)).toBeUndefined();
  });

  test("reads any file an item lists, and keeps it", async () => {
    const cloud = seed();
    const pagedata = `${notebookId}.pagedata`;
    const templates = new TextEncoder().encode("Blank\nGrid\n");
    putFile(cloud, notebookId, pagedata, templates, 2000);
    const store = new MemoryStore();
    const library = await open(cloud, new MemoryState(), store);
    await library.sync();
    const notebook = library.document(notebookId) as Document;
    const listed = notebook.files().find(({ name }) => name === pagedata);
    expect(listed?.size).toBe(BigInt(templates.length));
    expect(await listed?.bytes()).toEqual(templates);
    expect(await store.has([listed!.hash])).toEqual([true]);
    expect(notebook.bodyFile()).toBeUndefined();
    expect((library.document(pdfId) as Document).bodyFile()?.name).toBe(
      `${pdfId}.pdf`,
    );
  });

  test("reads a page's highlights, template and files, and what an item holds", async () => {
    const cloud = seed();
    const sidecar = `${notebookId}.highlights/${blankPage}.json`;
    const passage = {
      highlights: [
        [
          {
            text: "a passage",
            color: 3,
            start: 4,
            length: 9,
            rects: [{ x: 1, y: 2, width: 3, height: 4 }],
          },
        ],
      ],
    };
    putFile(
      cloud,
      notebookId,
      sidecar,
      new TextEncoder().encode(JSON.stringify(passage)),
      2000,
    );
    const store = new MemoryStore();
    const library = await open(cloud, new MemoryState(), store);
    await library.sync();
    const notebook = library.document(notebookId) as Document;
    expect(notebook.pageCount).toBe(2);
    expect(notebook.needsPageIds).toBe(false);
    const [first, second] = await notebook.pages();
    expect(first).toMatchObject({ id: drawnPage, index: 0 });
    expect(first?.sourcePage).toBeUndefined();
    expect(first?.inkFile?.name).toBe(`${notebookId}/${drawnPage}.rm`);
    expect(second?.inkFile).toBeUndefined();
    expect(await first?.template()).toEqual({
      type: "builtIn",
      paper: "blank",
    });
    expect(await second?.highlights()).toEqual([
      {
        text: "a passage",
        color: 3,
        start: 4,
        length: 9,
        rectangles: [{ x: 1, y: 2, width: 3, height: 4 }],
        source: "highlights",
      },
    ]);

    const listed = notebook.file(sidecar) as EntryFile;
    expect(listed.bodyKind).toBeUndefined();
    expect(notebook.file("nothing")).toBeUndefined();
    const pdf = library.document(pdfId) as Document;
    expect(pdf.bodyFile()?.bodyKind).toBe("pdf");
    await listed.store();
    expect(await listed.isStored()).toBe(true);
    await pdf.storeFiles();
    expect(await (pdf.bodyFile() as EntryFile).isStored()).toBe(true);

    const archive = await notebook.archive();
    expect([archive[0], archive[1]]).toEqual([0x50, 0x4b]);
    const streamed: Uint8Array = await new Response(
      notebook.archiveStream(),
    ).bytes();
    expect(streamed).toEqual(archive);
    expect(pdf.bodies).toEqual(["pdf"]);
    expect(notebook.bodies).toEqual([]);

    const folder = library.folder(folderId) as Folder;
    const inner = folder.createFolder("inner");
    const deeper = inner.createFolder("deeper");
    expect(
      folder
        .descendants()
        .map(({ id }) => id)
        .sort(),
    ).toEqual([inner.id, deeper.id].sort());
    expect(notebook.descendants()).toEqual([]);
    folder.trash();
    expect(
      library
        .trash()
        .all()
        .map(({ id }) => id)
        .sort(),
    ).toEqual([folderId, inner.id, deeper.id].sort());

    const drawing = await library.templateDrawing(
      { type: "builtIn", paper: "linesSmall" },
      new PageSize(1404, 1872),
    );
    expect(drawing.marks.length).toBeGreaterThan(0);
    await expect(
      library.templateDrawing(
        { type: "account", id: missing, landscape: false },
        new PageSize(1404, 1872),
      ),
    ).rejects.toBeInstanceOf(NotHeldError);
    await expect(
      library.templateDrawing(
        { type: "onTablet", name: "P Grid" },
        new PageSize(1404, 1872),
      ),
    ).rejects.toBeInstanceOf(OnTabletError);
  });

  test("hands a screen what changed since a version, and when", async () => {
    const cloud = seed();
    const library = await open(cloud);
    const empty = library.version();
    await library.sync();
    expect(
      library
        .changesSince(empty)
        ?.changed.map(({ id }) => id)
        .sort(),
    ).toEqual([folderId, pdfId, notebookId].sort());

    const seen = library.version();
    expect(library.changesSince(seen)).toEqual({
      changed: [],
      removed: [],
      version: seen,
    });
    const abort = new AbortController();
    const heard: boolean[] = [];
    const following = (async () => {
      for await (const version of library.changes(abort.signal)) {
        heard.push(version.equals(library.version()));
        abort.abort();
      }
    })();
    library.document(pdfId)?.rename("renamed");
    await following;
    expect(heard).toEqual([true]);
    const resumed = library.changes(undefined, seen);
    expect((await resumed.next()).value?.equals(library.version())).toBe(true);
    await resumed.return();
    const renamed = library.changesSince(seen);
    expect(renamed?.changed.map(({ id, name }) => [id, name])).toEqual([
      [pdfId, "renamed"],
    ]);

    const now = library.version();
    library.document(pdfId)?.moveTo(library.folder(folderId) as Folder);
    library.folder(folderId)?.trash();
    expect(
      library
        .changesSince(now)
        ?.changed.map(({ id, top }) => [id, top])
        .sort(),
    ).toEqual(
      [
        [folderId, "trash"],
        [pdfId, "trash"],
      ].sort(),
    );
    expect(
      library
        .trash()
        .children()
        .map(({ id }) => id),
    ).toEqual([folderId]);
    expect(() => library.trash().purgeItems([notebookId])).toThrow(
      NotInTrashError,
    );
    expect(() => library.trash().purgeItems([missing])).toThrow(NotHeldError);
    library.trash().purgeItems([pdfId]);
    expect(library.document(pdfId)).toBeUndefined();
    expect(library.folder(folderId)).toBeDefined();
    expect(library.trash().purge()).toEqual([folderId]);
    expect(library.changesSince(now)?.removed.sort()).toEqual(
      [folderId, pdfId].sort(),
    );

    const idle = new AbortController();
    const waiting = library.changes(idle.signal).next();
    idle.abort();
    expect(await waiting).toEqual({ done: true, value: undefined });

    const forever = library.changes().next();
    library[Symbol.dispose]();
    expect(await forever).toEqual({ done: true, value: undefined });
  });

  test("shows unsent tag edits at once", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const document = library.document(notebookId);
    expect(document?.tags).toEqual([]);
    const tagged = await document?.addTag("work");
    expect(tagged?.tags).toEqual(["work"]);
    expect(library.document(notebookId)?.tags).toEqual(["work"]);
    expect(tagged?.accountTags).toEqual([]);
    await library.sync();
    expect(library.document(notebookId)?.accountTags).toEqual(["work"]);
    const page = await tagged?.page(drawnPage);
    expect(await page?.tags()).toEqual([]);
    expect(await (await page?.addTag("starred"))?.tags()).toEqual(["starred"]);
  });

  test("makes items offline and sends them with the next sync", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const epub = new TextEncoder().encode("the epub");
    cloud.setOffline(true);
    const folder = library.root().createFolder("new folder");
    expect(folder.hash).toBeUndefined();
    const made = await folder.createDocument(
      "a book",
      { kind: "epub", body: epub },
      { tags: ["to read"], margins: 50 },
    );
    expect(made.parent()).toBeInstanceOf(Folder);
    expect(made.kind).toBe("epub");
    expect(await made.body()).toEqual({ kind: "epub", bytes: epub });
    const content = await made.content();
    expect(content).toBeInstanceOf(DocumentContent);
    expect([content.tags(), content.margins]).toEqual([["to read"], 50]);
    const zoomed = await made.setField({ field: "textScale", value: 1.5 });
    expect((await zoomed.content()).textScale).toBe(1.5);
    expect(await library.tags()).toContain("to read");

    cloud.setOffline(false);
    const stages: SyncProgress[] = [];
    await library.sync({ onProgress: (progress) => stages.push(progress) });
    const sent = stages.filter((stage) => stage.stage === "sending");
    expect(sent.at(-1)?.sentBytes).toBe(sent.at(-1)?.totalBytes);
    expect(sent.at(-1)?.totalBytes).toBeGreaterThan(epub.length);
    const account = cloud.item(made.id);
    expect(account?.name).toBe("a book");
    expect(cloud.file(made.id, `${made.id}.epub`)).toEqual(epub);
    expect(library.document(made.id)?.hash).toBe(account!.hash);
    expect(cloud.isWhole()).toBe(true);
  });

  test("holds templates: reads and edits their definitions offline, makes and purges them", async () => {
    const cloud = seed();
    cloud
      .seeding()
      .template(
        templateId,
        "checks",
        Template.create("checks", "portrait").toBytes(),
      )
      .put();
    const library = await open(cloud);
    await library.sync();
    const template = library.template(templateId) as LibraryTemplate;
    expect(template).toBeInstanceOf(LibraryTemplate);
    expect(template.name).toBe("checks");
    expect(library.entry(templateId)).toBeInstanceOf(LibraryTemplate);
    expect(library.document(templateId)).toBeUndefined();
    expect(library.folder(templateId)).toBeUndefined();
    expect(library.template(pdfId)).toBeUndefined();
    expect(
      library
        .root()
        .children()
        .some((entry) => entry instanceof LibraryTemplate),
    ).toBe(true);

    cloud.setOffline(true);
    const definition = await template.definition();
    expect(definition.author).toBe("");
    definition.setAuthor("me");
    const edited = await template.putDefinition(definition);
    expect(definition.hasEdits).toBe(false);
    expect((await edited.definition()).author).toBe("me");
    const folder = library.folder(folderId) as Folder;
    const made = await folder.createTemplate(
      Template.create("dots", "landscape"),
    );
    expect(made.parent()).toBeInstanceOf(Folder);
    expect((await made.definition()).orientation).toBe("landscape");
    const trashed = made.trash();
    expect(trashed.parent()).toBeInstanceOf(Trash);
    expect(trashed.restore().parent()).toBeInstanceOf(Root);

    cloud.setOffline(false);
    const sent = await library.sync();
    expect(sent.kind).toBe("synced");
    expect(cloud.isWhole()).toBe(true);
    expect(
      Template.parse(
        cloud.file(templateId, `${templateId}.template`) as Uint8Array,
      ).author,
    ).toBe("me");
    expect(cloud.item(made.id)).toMatchObject({
      kind: "template",
      name: "dots",
    });

    const other = await open(cloud);
    await other.sync();
    const theirs = other.template(made.id) as LibraryTemplate;
    expect((await theirs.definition()).name).toBe("dots");
    theirs.purge();
    expect(other.template(made.id)).toBeUndefined();
    await other.sync();
    expect(cloud.item(made.id)).toBeUndefined();
  });

  test("reads and edits a template's definition with the account out of reach", async () => {
    const cloud = seed();
    cloud
      .seeding()
      .template(
        templateId,
        "checks",
        Template.create("checks", "portrait").toBytes(),
      )
      .put();
    const state = new MemoryState();
    const store = new MemoryStore();
    const first = await open(cloud, state, store);
    await first.sync();
    await first.save();
    first[Symbol.dispose]();

    cloud.setOffline(true);
    const library = await open(cloud, state, store);
    const template = library.template(templateId) as LibraryTemplate;
    const definition = await template.definition();
    expect(definition.name).toBe("checks");
    await template.putDefinition(definition.setAuthor("me"));
    expect((await template.definition()).author).toBe("me");

    cloud.setOffline(false);
    await library.sync();
    expect(
      Template.parse(
        cloud.file(templateId, `${templateId}.template`) as Uint8Array,
      ).author,
    ).toBe("me");
  });

  test("merges a template's definition edited on both sides, the later edit winning", async () => {
    const cloud = seed();
    cloud
      .seeding()
      .template(
        templateId,
        "checks",
        Template.create("checks", "portrait").toBytes(),
      )
      .put();
    const library = await open(cloud);
    await library.sync();
    const theirs = Template.create("checks", "portrait").setAuthor("there");
    cloud.seeding().template(templateId, "checks", theirs.toBytes()).put();
    await Bun.sleep(5);
    const template = library.template(templateId) as LibraryTemplate;
    const definition = await template.definition();
    await template.putDefinition(
      definition.setLabels(["mine"]).setAuthor("here"),
    );

    const sent = await library.sync();
    expect(sent.kind).toBe("synced");
    expect(sent.report.overwritten).toEqual([
      { id: templateId, fields: ["author"] },
    ]);
    const merged = await (
      library.template(templateId) as LibraryTemplate
    ).definition();
    expect([merged.author, merged.labels()]).toEqual(["here", ["mine"]]);
    expect(library.conflicts()).toEqual([]);
  });

  test("keeps a template's definition edits it cannot read as a conflict, until discarded", async () => {
    const cloud = seed();
    const original = Template.create("checks", "portrait").toBytes();
    cloud.seeding().template(templateId, "checks", original).put();
    const store = new MemoryStore();
    const library = await open(cloud, new MemoryState(), store);
    await library.sync();
    const template = library.template(templateId) as LibraryTemplate;
    await template.putDefinition((await template.definition()).setAuthor("me"));
    for (const [hash, bytes] of store.blobs) {
      if (Bun.deepEquals(bytes, original)) {
        store.blobs.set(hash, new TextEncoder().encode("not json"));
      }
    }

    const sent = await library.sync();
    expect(sent.report.conflicts).toMatchObject([
      { id: templateId, file: "template" },
    ]);
    const [reported] = sent.report.conflicts;
    expect(reported?.reason).toBe("unreadable");
    expect(reported?.error).toBeInstanceOf(CopyError);
    expect(reported?.error).toMatchObject({
      reason: reported?.copy,
      hash: reported?.hash,
    });
    const [conflict] = library.conflicts();
    expect(conflict?.file).toMatchObject({ id: templateId, file: "template" });
    expect(conflict?.discard()).toBe(true);
    expect(library.conflicts()).toEqual([]);
    expect(library.unsent()).toBe(0);
  });

  test("refuses edits of a definition while a put of it runs", async () => {
    const cloud = seed();
    cloud
      .seeding()
      .template(
        templateId,
        "checks",
        Template.create("checks", "portrait").toBytes(),
      )
      .put();
    const library = await open(cloud);
    await library.sync();
    const template = library.template(templateId) as LibraryTemplate;
    const definition = (await template.definition()).setAuthor("me");
    const put = template.putDefinition(definition);
    expect(() => definition.setAuthor("you")).toThrow(PutRunningError);
    await expect(template.putDefinition(definition)).rejects.toBeInstanceOf(
      PutRunningError,
    );
    await put;
    expect(definition.setAuthor("you").author).toBe("you");
    await template.putDefinition(definition);
    expect((await template.definition()).author).toBe("you");
  });

  test("reports a definition copy the store lost as a copy error", async () => {
    const cloud = seed();
    const original = Template.create("checks", "portrait").toBytes();
    cloud.seeding().template(templateId, "checks", original).put();
    const store = new MemoryStore();
    const library = await open(cloud, new MemoryState(), store);
    await library.sync();
    const template = library.template(templateId) as LibraryTemplate;
    await template.putDefinition((await template.definition()).setAuthor("me"));
    let lost: string | undefined;
    for (const [hash, bytes] of store.blobs) {
      if (Bun.deepEquals(bytes, original)) {
        store.blobs.delete(hash);
        lost = hash;
      }
    }
    cloud.setOffline(true);
    const error = await template.definition().then(
      () => undefined,
      (thrown: unknown) => thrown,
    );
    expect(error).toBeInstanceOf(CopyError);
    expect(error).toMatchObject({ reason: "unavailable", hash: lost });
  });

  test("sets a page index on a document that lists no pages yet", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const pdf = library.document(pdfId) as Document;
    // a pdf shows its file's pages, which needs no ids
    expect(pdf.needsPageIds).toBe(false);
    expect(pdf.pageCount).toBe(1);
    const [shown] = await pdf.pages();
    expect(shown).toMatchObject({ id: undefined, index: 0, sourcePage: 0 });
    expect(shown?.inkFile).toBeUndefined();
    expect(await shown?.read()).toBeUndefined();
    expect(await shown?.highlights()).toEqual([]);
    expect(await shown?.tags()).toEqual([]);
    expect(
      await failure(() => (shown as DocumentPage).open("RM110")),
    ).toMatchObject({
      name: "NoPageIdsError",
      id: pdfId,
    });
    expect(
      await failure(() => (shown as DocumentPage).addTag("later")),
    ).toMatchObject({ name: "ContentEditError", reason: "noPageList" });
    const opened = await pdf.setLastOpenedIndex(4);
    expect(opened.lastOpenedIndex).toBe(4);
    expect(await opened.lastOpenedPage()).toBeUndefined();
    for (const bad of [-1, 1.5, 2 ** 32, Number.NaN]) {
      await expect(pdf.setLastOpenedIndex(bad)).rejects.toThrow(RangeError);
    }

    await library.sync();
    expect(cloud.metadata(pdfId)?.lastOpenedPage).toBe(4);
    expect(library.document(pdfId)?.lastOpenedIndex).toBe(4);
  });

  test("sets a document's page ids, and an epub's by count", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const pdf = library.document(pdfId) as Document;
    const listed = await pdf.setPages([drawnPage, blankPage]);
    expect((await listed.pages()).map(({ id }) => id)).toEqual([
      drawnPage,
      blankPage,
    ]);
    const added = await listed.addPage("start");
    const content = await listed.content();
    expect(content.pages()).toEqual([added.id as string, drawnPage, blankPage]);
    expect(content.redirectionPageMap()).toEqual([undefined, 0, 1]);
    expect(
      await failure(() => listed.setPages([drawnPage, drawnPage])),
    ).toMatchObject({
      name: "ContentEditError",
      reason: "duplicatePage",
      page: drawnPage,
    });
    expect(await failure(() => listed.setPageCount(2))).toMatchObject({
      name: "ContentEditError",
      reason: "hasPdf",
    });
    const notebook = library.document(notebookId) as Document;
    expect(await failure(() => notebook.setPages([drawnPage]))).toMatchObject({
      name: "ContentEditError",
      reason: "hasPageList",
    });

    const book = await library
      .root()
      .createDocument("a book", { kind: "epub", body: pdfBytes });
    const counted = await book.setPageCount(3);
    expect(counted.needsPageIds).toBe(false);
    const ids = (await counted.pages()).map(({ id }) => id);
    expect(ids).toHaveLength(3);
    expect((await counted.content()).redirectionPageMap()).toEqual([0, 1, 2]);
    await expect(counted.setPageCount(-1)).rejects.toThrow(RangeError);
    await library.sync();
    const account = JSON.parse(
      new TextDecoder().decode(cloud.file(book.id, `${book.id}.content`)),
    );
    expect(account).toMatchObject({ pages: ids, pageCount: 3 });
    // a page past an upload's one id adds ids up to it
    const uploaded = await library
      .root()
      .createDocument("a read book", { kind: "epub", body: pdfBytes });
    const [first] = (await uploaded.pages()).map(({ id }) => id);
    const read = await uploaded.setLastOpenedIndex(2);
    const readIds = (await read.pages()).map(({ id }) => id);
    expect(readIds).toHaveLength(3);
    expect(readIds[0]).toBe(first);
    expect(read.lastOpenedIndex).toBe(2);
    expect((await read.lastOpenedPage())?.id).toBe(readIds[2]);
    await library.sync();
    expect(
      JSON.parse(
        new TextDecoder().decode(cloud.file(read.id, `${read.id}.content`)),
      ),
    ).toMatchObject({ pages: readIds, pageCount: 3 });
    expect(cloud.metadata(read.id)?.lastOpenedPage).toBe(2);
    // an epub the tablet never laid out gets its ids by count, once
    const epubId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000005";
    cloud.seeding().pdf(epubId, "an epub", pdfBytes).put();
    const laidOut = JSON.parse(
      new TextDecoder().decode(cloud.file(epubId, `${epubId}.content`)),
    );
    cloud
      .seeding()
      .files(epubId, [
        [
          `${epubId}.metadata`,
          cloud.file(epubId, `${epubId}.metadata`) as Uint8Array,
        ],
        [
          `${epubId}.content`,
          new TextEncoder().encode(
            JSON.stringify({ ...laidOut, fileType: "epub" }),
          ),
        ],
        [`${epubId}.epub`, pdfBytes],
      ])
      .put();
    await library.sync();
    const epub = library.document(epubId) as Document;
    expect(epub.needsPageIds).toBe(true);
    const unlaid = await epub.content();
    expect(unlaid.needsPageIds(epub.bodies)).toBe(true);
    expect(unlaid.needsPageIds(["epub", "pdf"])).toBe(false);
    const [unlisted] = await epub.pages();
    expect(unlisted).toMatchObject({ id: undefined, index: 0, sourcePage: 0 });
    const given = await epub.givePageIds(2);
    expect(given.needsPageIds).toBe(false);
    expect((await given.pages()).map(({ id }) => id === undefined)).toEqual([
      false,
      false,
    ]);
    expect((await (await given.givePageIds(4)).pages()).length).toBe(2);
    expect(
      JSON.parse(
        new TextDecoder().decode(cloud.file(pdfId, `${pdfId}.content`)),
      ),
    ).toMatchObject({
      pages: [added.id, drawnPage, blankPage],
      redirectionPageMap: [-1, 0, 1],
      pageCount: 3,
    });
  });

  test("edits the page list and the tags of pages", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const notebook = library.document(notebookId) as Document;
    const [drawnHandle, blankHandle] = await notebook.pages();
    expect(await notebook.page(missing)).toBeUndefined();
    await blankHandle!.moveTo("start");
    const after = await blankHandle!.addPageAfter();
    await drawnHandle!.moveAfter(blankHandle!);
    await drawnHandle!.addTag("drawn");
    await drawnHandle!.setLastOpened();
    expect((await notebook.lastOpenedPage())?.id).toBe(drawnPage);
    expect(library.document(notebookId)?.lastOpenedIndex).toBe(1);
    const reopened = await notebook.setLastOpenedIndex(0);
    expect(reopened.lastOpenedIndex).toBe(0);
    expect((await reopened.lastOpenedPage())?.id).toBe(blankPage);
    await notebook.setLastOpenedIndex(1);
    expect((await notebook.pages()).map(({ id }) => id)).toEqual([
      blankPage,
      drawnPage,
      after.id,
    ]);
    const shorter = await after.delete();
    expect((await shorter.pages()).map(({ id }) => id)).toEqual([
      blankPage,
      drawnPage,
    ]);
    expect((await notebook.content()).pageTags()).toMatchObject([
      { name: "drawn", pageId: drawnPage, timestamp: expect.any(Date) },
    ]);
    expect(await failure(() => after.addTag("gone"))).toMatchObject({
      name: "PageNotFoundError",
    });
    const listed = library.document(notebookId)?.accountContent();
    expect(listed).toBeInstanceOf(DocumentContent);
    expect(listed?.pageTags()).toEqual([]);
    await library.sync();
    expect(
      library.document(notebookId)?.accountContent()?.pageTags(),
    ).toMatchObject([{ name: "drawn", pageId: drawnPage }]);
    expect(library.folder(folderId)?.accountContent()).toBeInstanceOf(
      FolderContent,
    );
    expect(cloud.isWhole()).toBe(true);
  });

  test("moves a page only after a page of its own document", async () => {
    const cloud = seed();
    const otherId = "aaaaaaaa-bbbb-4ccc-8ddd-000000000005";
    const otherPage = "cccccccc-dddd-4eee-8fff-000000000003";
    cloud
      .seeding()
      .notebook(otherId, "another", [{ id: otherPage }])
      .put();
    const library = await open(cloud);
    await library.sync();
    const [drawnHandle] = await (
      library.document(notebookId) as Document
    ).pages();
    const [foreign] = await (library.document(otherId) as Document).pages();
    const error = await failure(() => drawnHandle!.moveAfter(foreign!));
    expect(error).toBeInstanceOf(OtherDocumentError);
    expect(error).toMatchObject({ page: otherPage });
  });

  test("says why a .content could not be merged", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const [, blankHandle] = await (
      library.document(notebookId) as Document
    ).pages();
    await blankHandle!.moveTo("start");
    const content = JSON.parse(
      new TextDecoder().decode(cloud.file(notebookId, `${notebookId}.content`)),
    );
    content.cPages.uuids = [
      { first: "11111111-2222-4333-8444-555555555555", second: 1 },
      { first: "11111111-2222-4333-8444-666666666666", second: 1 },
    ];
    content.textScale = 2;
    putFile(
      cloud,
      notebookId,
      `${notebookId}.content`,
      new TextEncoder().encode(JSON.stringify(content)),
      1_800_000_000_000,
    );
    const sent = await library.sync();
    expect(sent.report.conflicts[0]?.error).toBeInstanceOf(AuthorError);
    expect(sent.report.conflicts).toMatchObject([
      {
        id: notebookId,
        file: "content",
        reason: "content",
        content: "authors",
        error: { name: "AuthorError", reason: "damaged", author: 1 },
      },
    ]);
  });

  test("tells the places apart, and shows a stray item", async () => {
    const cloud = seed();
    cloud
      .seeding()
      .folder("aaaaaaaa-bbbb-4ccc-8ddd-000000000009", "under nothing", missing)
      .put();
    const library = await open(cloud);
    await library.sync();
    expect(
      library
        .root()
        .children()
        .map(({ id }) => id),
    ).toEqual([folderId, pdfId, notebookId]);
    const stray = library.stray().children();
    expect(stray.map(({ id, top }) => [id, top])).toEqual([
      ["aaaaaaaa-bbbb-4ccc-8ddd-000000000009", "stray"],
    ]);
    expect(stray[0]?.parent()).toEqual(new newMissingFolder(missing));
    const pdf = library.document(pdfId) as Document;
    expect(pdf.parent()).toBeInstanceOf(Root);
    expect(pdf.trash().parent()).toBeInstanceOf(Trash);
    expect(
      (
        await failure(() =>
          library
            .document(pdfId)
            ?.restoreInto(library.folder(folderId)!.trash()),
        )
      ).name,
    ).toBe("ParentInTrashError");
    expect(library.document(pdfId)?.restore().top).toBe("root");
    expect(
      await failure(() => library.document(pdfId)?.restore()),
    ).toMatchObject({ name: "NotInTrashError", id: pdfId });
    const folder = library.folder(folderId) as Folder;
    const inner = folder.createFolder("inner");
    expect(await failure(() => folder.moveTo(inner))).toMatchObject({
      name: "ParentInsideItemError",
      id: folderId,
    });
    expect(library.folder(pdfId)).toBeUndefined();
    expect(library.entry(missing)).toBeUndefined();
    expect(folder.purgeAll().sort()).toEqual([folderId, inner.id].sort());
    expect(library.document(notebookId)?.purgeAll()).toEqual([notebookId]);
  });

  test("names each failure", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const notebook = library.document(notebookId) as Document;
    expect(await failure(() => notebook.body())).toMatchObject({
      name: "NoBodyError",
      id: notebookId,
    });
    expect(library.document("not an id")).toBeUndefined();
    const other = await open(seed());
    await other.sync();
    expect(
      await failure(() =>
        library.document(pdfId)?.moveTo(other.folder(folderId) as Folder),
      ),
    ).toBeInstanceOf(TypeError);

    const state = new MemoryState();
    await state.append([new Uint8Array([1, 2, 3])]);
    const taken = client(cloud, { state });
    const refused = await failure(() => Library.load(taken));
    expect(refused).toMatchObject({ name: "LoadError", reason: "malformed" });
    expect((await taken.listRefs()).length).toBe(3);
    const fresh = await (refused as LoadError).startFresh?.();
    expect(fresh?.client).toBe(taken);
    expect(fresh?.entries()).toEqual([]);
    expect(await state.load()).toEqual({ records: [] });
    await expect(
      (refused as LoadError).startFresh?.() as Promise<Library>,
    ).rejects.toThrow(TypeError);

    const erased = new MemoryState();
    const blobs = new MemoryStore();
    const saved = await open(cloud, erased, blobs);
    await saved.sync();
    await saved.save();
    expect(blobs.blobs.size).toBeGreaterThan(0);
    await Library.erase(fetchPlatform({ state: erased, store: blobs }));
    expect(blobs.blobs.size).toBe(0);
    expect(await erased.load()).toEqual({ records: [] });
    const loaded = await Library.load(client(cloud));
    const shared = await Library.load(loaded.client);
    expect(shared.client).toBe(loaded.client);
    expect((await loaded.client.listRefs()).length).toBe(3);
  });

  test("takes a new session token once the old one has expired", async () => {
    const cloud = seed();
    const library = await open(cloud);
    cloud.expireSession(sessionToken());
    expect(await failure(() => library.sync())).toMatchObject({
      name: "UnauthorizedError",
      status: 401,
    });
    expect(library.status().lastFailure?.kind).toBe("unauthorized");
    // another session of the same device
    library.client.setSession(SessionToken.parse(`${sessionToken()}-2`));
    expect((await library.sync()).kind).toBe("upToDate");
    expect(names(library)[pdfId]).toBe("a pdf");
  });

  test("syncs until what was edited before the call is in the account", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    library.document(pdfId)?.rename("renamed");
    cloud.stealRaces(12);
    const through = await library.syncUntilSent(60_000);
    expect(through.kind).toBe("synced");
    if (through.kind === "synced") {
      expect(through.retries).toBe(12);
      expect(through.passes).toBeGreaterThan(1);
    }
    expect(cloud.item(pdfId)?.name).toBe("renamed");
    expect(library.unsent()).toBe(0);

    library.document(pdfId)?.rename("again");
    cloud.serverErrors(1_000_000);
    const timedOut = await failure(() => library.syncUntilSent(50));
    expect(timedOut).toMatchObject({ name: "TimedOutError", transient: true });
    expect(library.unsent()).toBe(1);
    cloud.serverErrors(0);
    await library.syncUntilSent(60_000);
    expect(cloud.item(pdfId)?.name).toBe("again");
    for (const timeout of [Number.NaN, -1]) {
      await expect(library.syncUntilSent(timeout)).rejects.toThrow(RangeError);
    }
    // past 2^31 - 1 ms, a lone `setTimeout` would fire at once
    for (const [timeout, name] of [
      [Number.POSITIVE_INFINITY, "unlimited"],
      [3e9, "past the timer"],
      [1e300, "past a duration"],
    ] as const) {
      library.document(pdfId)?.rename(name);
      cloud.serverErrors(1_000_000);
      const waiting = library.syncUntilSent(timeout);
      await new Promise((resolve) => setTimeout(resolve, 20));
      cloud.serverErrors(0);
      expect((await waiting).kind).toBe("synced");
      expect(cloud.item(pdfId)?.name).toBe(name);
    }
  });

  test("signs out, and refuses while something holds it", async () => {
    const cloud = seed();
    const state = new MemoryState();
    const store = new MemoryStore();
    const library = await open(cloud, state, store);
    await library.sync();
    await library.save();
    const notebook = library.document(notebookId) as Document;
    const page = (await notebook.page(blankPage)) as DocumentPage;
    const opened = await page.open("RM110");
    expect(await failure(() => library.signOut())).toBeInstanceOf(
      LibraryInUseError,
    );
    await opened[Symbol.asyncDispose]();
    const listing = await library.client.listItems();
    const listed = listing.items.find(({ item }) => item.id === notebookId);
    const held = await library.client.content(listed?.item as DocumentRef);
    held.addTag("kept");
    const unedited = await library.client.content(listed?.item as DocumentRef);
    const sent = cloud.requests().length;
    await library.signOut();
    expect(await state.load()).toEqual({ records: [] });
    expect(await failure(() => library.client.listRefs())).toBeInstanceOf(
      UnauthorizedError,
    );
    expect(await failure(() => held.push("merge"))).toBeInstanceOf(
      UnauthorizedError,
    );
    expect(held.hasEdits).toBe(true);
    expect((await unedited.push()).equals(unedited.item)).toBe(true);
    expect(cloud.requests().length).toBe(sent);
    expect(await failure(() => library.entries())).toBeInstanceOf(
      SignedOutError,
    );
  });

  test("signs out while a changes loop waits, ending the loop", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const heard: string[] = [];
    const following = (async () => {
      for await (const version of library.changes()) {
        heard.push(String(version));
      }
    })();
    await new Promise((resolve) => setTimeout(resolve, 5));
    await library.signOut();
    await following;
    expect(heard).toEqual([]);
    expect(await failure(() => library.entries())).toBeInstanceOf(
      SignedOutError,
    );
  });

  test("keeps a client template usable after putting it as a definition", async () => {
    const cloud = seed();
    cloud
      .seeding()
      .template(
        templateId,
        "checks",
        Template.create("checks", "portrait").toBytes(),
      )
      .put();
    const library = await open(cloud);
    await library.sync();
    const listed = (await library.client.listItems()).items.find(
      ({ item }) => item.id === templateId,
    );
    const held = await library.client.template(listed?.item as TemplateRef);
    held.setAuthor("me");
    const template = library.template(templateId) as LibraryTemplate;
    await template.putDefinition(held);
    expect(held.item.id).toBe(templateId);
    expect(held.hasEdits).toBe(false);
    expect((await template.definition()).author).toBe("me");
    await held.pull();
  });

  test("ends an open notification stream once signed out", async () => {
    const cloud = seed();
    const library = await Library.load(
      client(cloud, {
        state: new MemoryState(),
        store: new MemoryStore(),
        connect: cloud.connect,
      }),
    );
    const notifications = library.client.notifications();
    const events = notifications[Symbol.asyncIterator]();
    const first = events.next();
    while (cloud.openSockets === 0) {
      await new Promise((resolve) => setTimeout(resolve, 1));
    }
    cloud.announce("RM01");
    const announced = (await first).value;
    expect(announced?.kind).toBe("synced");
    const event = announced?.kind === "synced" ? announced.event : undefined;
    expect(event?.attributes.event).toBe("syncComplete");
    expect(event?.isFrom("RM01")).toBe(true);
    expect(event?.isFrom(library.client.deviceId)).toBe(false);
    // a socket the account hangs up on opens again, and says so
    cloud.hangUp();
    expect((await events.next()).value).toEqual({ kind: "reconnected" });
    await library.signOut();
    expect(await failure(() => events.next())).toBeInstanceOf(
      UnauthorizedError,
    );
    await notifications[Symbol.asyncDispose]();
  });

  test("opens a page for writing, and sends what was drawn", async () => {
    const cloud = seed();
    const library = await open(cloud);
    await library.sync();
    const notebook = library.document(notebookId) as Document;
    const page = (await notebook.page(blankPage)) as DocumentPage;
    expect(await page.read()).toBeUndefined();
    {
      await using opened = await page.open("RM110");
      expect(opened.page).toBe(page);
      expect(await failure(() => page.open("RM110"))).toBeInstanceOf(
        AlreadyOpenError,
      );
      opened
        .edit()
        .drawingLayer()
        .addStroke({
          pen: 17,
          color: 0,
          points: Float32Array.of(10, 20, 30, 40, 50, 60),
        });
      expect(opened.layers().flatMap((layer) => layer.strokes())).toHaveLength(
        1,
      );
    }
    const read = await page.read();
    expect(read?.layers().flatMap((layer) => layer.strokes())).toHaveLength(1);
    await library.sync();
    const sent = cloud.file(notebookId, `${notebookId}/${blankPage}.rm`);
    expect(sent).toBeDefined();
    expect(Page.parse(sent as Uint8Array).toBytes()).toEqual(
      read?.toBytes() as Uint8Array,
    );
  });

  test("leaves drawn pages until they are read, if asked to", async () => {
    const cloud = seed();
    const store = new MemoryStore();
    const library = await Library.load(client(cloud, { store }), {
      fetchPages: false,
    });
    await library.sync();
    const page = (library.document(notebookId) as Document)
      .files()
      .find(({ name }) => name.endsWith(`${drawnPage}.rm`));
    expect(await store.has([page!.hash])).toEqual([false]);
    expect(await page!.bytes()).toEqual(drawn);
  });
});

describe("each account's copy", () => {
  const theirs = new AccountId("auth0|another-account");

  async function inBrowser(
    factory: IDBFactory,
    account: AccountId,
  ): Promise<ClientOptions> {
    return {
      store: await IndexedDbStore.open(account, factory),
      state: await IndexedDbState.open(account, factory),
    };
  }

  test("is kept apart from another account's in one browser", async () => {
    const { IDBFactory } = await import("fake-indexeddb");
    const factory = new IDBFactory();
    const mine = new AccountId(ACCOUNT_ID);
    const library = await Library.load(
      client(seed(), await inBrowser(factory, mine)),
    );
    await library.sync();
    await library.save();
    const other = await Library.load(
      client(new FakeCloud(), await inBrowser(factory, theirs)),
    );
    expect(names(other)).toEqual({});
    const again = await Library.load(
      client(seed(), await inBrowser(factory, mine)),
    );
    expect(names(again)[pdfId]).toBe("a pdf");
  });

  test("leaves nothing of the account once signed out", async () => {
    const { IDBFactory } = await import("fake-indexeddb");
    const factory = new IDBFactory();
    const mine = new AccountId(ACCOUNT_ID);
    const other = await Library.load(
      client(new FakeCloud(), await inBrowser(factory, theirs)),
    );
    await other.save();
    const library = await Library.load(
      client(seed(), await inBrowser(factory, mine)),
    );
    await library.sync();
    await library.save();
    await library.signOut();
    const left = (await factory.databases()).map(({ name }) => name);
    expect(left).not.toContain(`rmapi-blobs-${mine.storageName}`);
    expect(left).not.toContain(`rmapi-state-${mine.storageName}`);
    expect(left).toContain(`rmapi-state-${theirs.storageName}`);
  });

  test("starts empty from state saved under another device", async () => {
    const cloud = seed();
    const state = new MemoryState();
    const store = new MemoryStore();
    const library = await open(cloud, state, store);
    await library.sync();
    await library.save();
    library[Symbol.dispose]();
    const blobs = store.blobs.size;
    expect(blobs).toBeGreaterThan(0);

    const signedInAgain = sessionToken("another-device");
    const fresh = await Library.load(
      client(cloud, { state, store }, signedInAgain),
    );
    expect(names(fresh)).toEqual({});
    expect(await state.load()).toEqual({ records: [] });
    expect(store.blobs.size).toBe(blobs);
    await fresh.sync();
    expect(names(fresh)[pdfId]).toBe("a pdf");
  });
});
