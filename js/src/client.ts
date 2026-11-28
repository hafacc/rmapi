/**
 * the client: every call reads the account or writes one edit to it
 */
import {
  type ClientOptions,
  coreOptions,
  type DeviceToken,
  platformOf,
  type SessionToken,
} from "./auth.js";
import { optionalInteger } from "./check.js";
import type { DeviceModel } from "./devices.js";
import { cancellable, type DownloadOptions } from "./download.js";
import { FileTwiceError } from "./errors.js";
import {
  type BackgroundFilter,
  type Content,
  DocumentContent,
  type FileName,
  FolderContent,
  fileNameText,
  type Json,
  type Metadata,
  type Orientation,
  type PageData,
  type PageHighlights,
  type PageMetadata,
  type Template,
  type TemplateContent,
  type TextAlignment,
  type Zoom,
} from "./files.js";
import {
  type Batch,
  type ClientContent,
  type ClientFile,
  type ClientHighlights,
  type ClientMetadata,
  type ClientPageData,
  type ClientPageMetadata,
  type ClientTemplate,
  holdContent,
  newBatch,
  newClientHighlights,
  newClientMetadata,
  newClientPageData,
  newClientPageMetadata,
  newClientTemplate,
  type OnConflict,
} from "./held.js";
import { type Listing, newListing } from "./listing.js";
import { type Notifications, newNotifications } from "./notifications.js";
import { type ClientPage, newClientPage, newPage, Page } from "./page.js";
import type { Body } from "./platform.js";
import {
  newRootIndex,
  RawClient,
  type RootIndex,
  type RootInfo,
} from "./raw.js";
import {
  type Destination,
  type DocumentRef,
  destinationArgs,
  type FolderRef,
  type ItemKind,
  type ItemRef,
  kindOf,
  type TemplateRef,
  type TypedRef,
} from "./refs.js";
import { wasm } from "./wasm.js";

/** a document's body: its pdf or its epub */
export type BodyKind = "pdf" | "epub";

/** the media type of a body of `kind` */
export function bodyMime(kind: BodyKind): string {
  return kind === "pdf" ? "application/pdf" : "application/epub+zip";
}

/** the most an archive's files may weigh unpacked unless {@link ArchiveOptions.maxBytes} says */
export const DEFAULT_ARCHIVE_MAX_BYTES = 1n << 30n;

/** a body read out of the account */
export interface ReadBody {
  /** which body it is */
  kind: BodyKind;
  /** its bytes */
  bytes: Uint8Array;
}

/**
 * a pdf or epub the platform's store holds, from
 * {@link Client.storeBody | `storeBody`}, to create a document from without
 * reading it into memory
 */
export class StoredBody {
  /** @internal */
  readonly inner: wasm.StoredBody;

  private constructor(inner: wasm.StoredBody) {
    this.inner = inner;
  }

  /** its sha-256 in hex, which the store holds it under */
  get sha256(): string {
    return this.inner.sha256;
  }

  /** which body it is */
  get kind(): BodyKind {
    return this.inner.kind as BodyKind;
  }

  /** its size in bytes */
  get size(): bigint {
    return this.inner.size;
  }
}

/** @internal */
export const newStoredBody = StoredBody as unknown as new (
  inner: wasm.StoredBody,
) => StoredBody;

/** what a new document is created from: a body handed in, or one stored */
export type DocumentBody =
  | {
      /** the body's kind */
      kind: BodyKind;
      /** the body */
      body: Body;
    }
  | StoredBody;

/** how a new document is set up; each field left out takes the device's default */
export interface DocumentOptions {
  /** whether it is starred */
  starred?: boolean;
  /** the page the thumbnail comes from, from zero, or the page last visited */
  cover?: number | "lastVisited";
  /** the book's authors */
  authors?: string[];
  /** the book's title */
  title?: string;
  /** the book's publication date, as text */
  publicationDate?: string;
  /** the book's publisher */
  publisher?: string;
  /** the extra metadata, mostly the pens used and their settings */
  extraMetadata?: Record<string, Json>;
  /** the font, empty for the device's own */
  fontName?: string;
  /** the line height */
  lineHeight?: number;
  /** the margins, in pixels */
  margins?: number;
  /** how the pages are laid out */
  orientation?: Orientation;
  /** the document's tags */
  tags?: string[];
  /** how text is aligned, as the file spells it, such as `"justify"` */
  textAlignment?: TextAlignment;
  /** the font size */
  textScale?: number;
  /** how it is scaled to the screen */
  zoom?: Zoom;
  /** the adaptive contrast filter, as the file spells it, such as `"off"` */
  backgroundFilter?: BackgroundFilter;
}

/** how a document is created from an archive */
export interface ArchiveOptions {
  /** its name, in place of the archived one */
  name?: string;
  /** where it goes, in place of where the archive says */
  to?: Destination;
  /**
   * the most the archive's files may weigh when unpacked, in bytes
   *
   * @defaultValue 1073741824
   */
  maxBytes?: bigint;
}

/** what a call on many items did */
export interface ManyResult<R extends ItemRef = ItemRef> {
  /** the new reference of each item changed, or each item purged */
  done: R[];
  /** each item listed at another hash than the one given, as listed now */
  changed: R[];
  /** each item not listed */
  notFound: R[];
}

/**
 * `options`, its numbers checked
 *
 * @throws TypeError if `cover`, `lineHeight` or `margins` is not a number,
 * and RangeError if it is not an integer from 0 to 2^32 - 1
 * @internal
 */
export function checkDocumentOptions(
  options: DocumentOptions,
): DocumentOptions {
  const { cover, lineHeight, margins } = options;
  if (cover !== "lastVisited") {
    optionalInteger(cover, "a cover page");
  }
  optionalInteger(lineHeight, "a line height");
  optionalInteger(margins, "a margin");
  return options;
}

/** the reference of the same kind as `R`, or a {@link TypedRef} for one of no kind */
type Same<R extends ItemRef> = R extends TypedRef ? R : ItemRef;

/** `pages`, or a {@link FileTwiceError} naming the page a file is listed twice as */
function once<T extends object>(
  document: DocumentRef,
  pages: Iterable<[string, T]>,
  type: "pageMetadata" | "highlights",
): [string, T][] {
  const listed = [...pages];
  const seen = new Set<T>();
  for (const [page, file] of listed) {
    if (seen.has(file)) {
      const name: FileName = { type, page };
      throw Object.assign(
        new FileTwiceError(
          `the file ${fileNameText(document.id, name)} is listed twice`,
        ),
        { id: document.id, file: name },
      );
    } else {
      seen.add(file);
    }
  }
  return listed;
}

/** `files` by their page id, in order */
function byId<T extends { id: string }>(files: T[]): Map<string, T> {
  return new Map(files.map((file) => [file.id, file]));
}

/**
 * run `put` on the core's file of each of `files`, refusing edits and other
 * puts of them until it settles
 */
async function puttingAll<Inner, T>(
  files: { putting<R>(put: (inner: Inner) => Promise<R>): Promise<R> }[],
  put: (inners: Inner[]) => Promise<T>,
  inners: Inner[] = [],
): Promise<T> {
  const [first, ...rest] = files;
  if (first === undefined) {
    return put(inners);
  } else {
    return first.putting((inner) => puttingAll(rest, put, [...inners, inner]));
  }
}

/**
 * the reMarkable cloud, read and written one call at a time
 *
 * Each call takes the reference of the item at the state it was read, and an
 * edit fails with a `HashChangedError` if another device changed the item
 * since. Calls for one kind of item take its reference: a
 * {@link DocumentRef}, {@link FolderRef} or {@link TemplateRef}, which a
 * listing, a create and {@link Client.checkKind | `checkKind`} give.
 *
 * @example
 * ```ts
 * const device = await DeviceToken.register("abcdefgh");
 * const client = new Client(device);
 * const listing = await client.listItems();
 * for (const { item, metadata } of listing.items) {
 *   console.log(item.kind, metadata.name);
 * }
 * ```
 */
export class Client {
  /** @internal */
  readonly inner: wasm.Client;

  /**
   * a client of `device`, made offline, that fetches a session when a call
   * first needs one and renews it as needed; a call that cannot fetch it
   * throws the fetch's error
   */
  constructor(device: DeviceToken, options: ClientOptions = {}) {
    this.inner = new wasm.Client(
      platformOf(options),
      device.toString(),
      coreOptions(options),
    );
  }

  /** a client that uses `session` until the account refuses it */
  static fromSession(
    session: SessionToken,
    options: ClientOptions = {},
  ): Client {
    const client: { inner: wasm.Client } = Object.create(Client.prototype);
    client.inner = wasm.Client.fromSession(
      platformOf(options),
      session.toString(),
      coreOptions(options),
    );
    return client as Client;
  }

  /** replace the session; an `OtherDeviceError` for another device's */
  setSession(session: SessionToken): void {
    this.inner.setSession(session.toString());
  }

  /** the device the client is signed in as */
  get deviceId(): string {
    return this.inner.deviceId;
  }

  /** the protocol operations under the client */
  raw(): RawClient {
    return RawClient.of(this.inner.raw());
  }

  /** the account's sync notifications */
  notifications(): Notifications {
    return new newNotifications(this.inner.notifications());
  }

  /**
   * every item in the account now, reading the root each call and the root
   * index only when it changed
   */
  async rootIndex(): Promise<RootIndex> {
    return new newRootIndex(await this.inner.rootIndex());
  }

  /** read the root again, so the next call sees the account as it is now */
  async refresh(): Promise<RootInfo> {
    return this.inner.refresh();
  }

  /** every item at its current state */
  async listRefs(): Promise<ItemRef[]> {
    return this.inner.listRefs();
  }

  /** every item with its `.metadata` */
  async listItems(): Promise<Listing> {
    return new newListing(await this.inner.listItems(false));
  }

  /** every item with its `.metadata` and `.content` */
  async listItemsWithContent(): Promise<Listing> {
    return new newListing(await this.inner.listItems(true));
  }

  /** an item's `.metadata`, held with the client and `item` to push back */
  async metadata<R extends ItemRef>(item: R): Promise<ClientMetadata<Same<R>>> {
    return new newClientMetadata(
      await this.inner.metadata(item.id, item.hash, kindOf(item)),
    );
  }

  /**
   * the item as a reference of its kind; with `kind`, a `WrongKindError` if
   * it is of another
   */
  checkKind(item: ItemRef): Promise<TypedRef>;
  checkKind(item: ItemRef, kind: "document"): Promise<DocumentRef>;
  checkKind(item: ItemRef, kind: "folder"): Promise<FolderRef>;
  checkKind(item: ItemRef, kind: "template"): Promise<TemplateRef>;
  async checkKind(item: ItemRef, kind?: ItemKind): Promise<TypedRef> {
    return this.inner.checkKind(item.id, item.hash, kind);
  }

  /**
   * an item's `.content`, as the class of its kind, held with the client and
   * the item's reference to push back
   */
  async content<R extends ItemRef>(item: R): Promise<ClientContent<R>> {
    return holdContent(
      await this.inner.content(item.id, item.hash, kindOf(item)),
    ) as ClientContent<R>;
  }

  /**
   * write `metadata`'s edits, made on the item's `.metadata` as it is now;
   * `metadata` then holds what was written. Until this settles, an edit of
   * `metadata` or another put of it throws a `PutRunningError`.
   * {@link ClientMetadata.push | `push`} does the same, and can merge onto a
   * newer copy.
   */
  async putMetadata<R extends ItemRef>(
    item: R,
    metadata: Metadata,
  ): Promise<Same<R>> {
    return metadata.putting(async (inner) => {
      const [done, written] = await this.inner.putMetadata(
        item.id,
        item.hash,
        kindOf(item),
        inner,
      );
      metadata.inner.setFile(written);
      written.free();
      return done;
    });
  }

  /**
   * write a `.content`'s edits, made on the item's as it is now; `content`
   * then holds what was written. Until this settles, an edit of `content` or another put of
   * it throws a `PutRunningError`. Its `push` does the same, and can merge
   * onto a newer copy.
   */
  async putContent(
    item: DocumentRef,
    content: DocumentContent,
  ): Promise<DocumentRef>;
  async putContent(item: FolderRef, content: FolderContent): Promise<FolderRef>;
  async putContent(
    item: TemplateRef,
    content: TemplateContent,
  ): Promise<TemplateRef>;
  async putContent(item: ItemRef, content: Content): Promise<TypedRef> {
    if (content instanceof DocumentContent) {
      return content.putting(async (inner) => {
        const [done, written] = await this.inner.putDocumentContent(
          item.id,
          item.hash,
          inner,
        );
        content.inner.setFile(written);
        written.free();
        return done;
      });
    } else if (content instanceof FolderContent) {
      return content.putting(async (inner) => {
        const [done, written] = await this.inner.putFolderContent(
          item.id,
          item.hash,
          inner,
        );
        content.inner.setFile(written);
        written.free();
        return done;
      });
    } else {
      return content.putting(async (inner) => {
        const [done, written] = await this.inner.putTemplateContent(
          item.id,
          item.hash,
          inner,
        );
        content.inner.setFile(written);
        written.free();
        return done;
      });
    }
  }

  /** rename an item */
  async rename<R extends ItemRef>(item: R, name: string): Promise<Same<R>> {
    return this.inner.rename(item.id, item.hash, kindOf(item), name);
  }

  /** move an item to the root, the trash or a folder */
  async moveTo<R extends ItemRef>(item: R, to: Destination): Promise<Same<R>> {
    return this.inner.moveTo(
      item.id,
      item.hash,
      kindOf(item),
      ...destinationArgs(to),
    );
  }

  /** take an item out of the trash, to the root */
  async restore<R extends ItemRef>(item: R): Promise<Same<R>> {
    return this.inner.restore(item.id, item.hash, kindOf(item));
  }

  /** take an item out of the trash, into `folder` */
  async restoreInto<R extends ItemRef>(
    item: R,
    folder: FolderRef,
  ): Promise<Same<R>> {
    const [, folderId, folderHash] = destinationArgs(folder);
    return this.inner.restore(
      item.id,
      item.hash,
      kindOf(item),
      folderId,
      folderHash,
    );
  }

  /** move an item to the trash */
  async trash<R extends ItemRef>(item: R): Promise<Same<R>> {
    return this.inner.trash(item.id, item.hash, kindOf(item));
  }

  /** star or unstar an item */
  async star<R extends ItemRef>(item: R, starred: boolean): Promise<Same<R>> {
    return this.inner.star(item.id, item.hash, kindOf(item), starred);
  }

  /** delete an item for good */
  async purge(item: ItemRef): Promise<void> {
    await this.inner.purge(item.id, item.hash, kindOf(item));
  }

  /** delete a folder and everything in it for good, resolving to the ids of what went */
  async purgeAll(folder: FolderRef): Promise<string[]> {
    return this.inner.purgeAll(folder.id, folder.hash);
  }

  /** delete everything in the trash for good, resolving to the ids of what went */
  async purgeTrash(): Promise<string[]> {
    return this.inner.purgeTrash();
  }

  /**
   * delete exactly the items `ids` for good, each in the trash or in a folder
   * there, and not what is inside them, in one root write
   *
   * @throws a `NotFoundError` for an id the account does not list, and a
   * `NotInTrashError` for one not in the trash; nothing is deleted then
   */
  async purgeTrashItems(ids: readonly string[]): Promise<void> {
    await this.inner.purgeTrashItems([...ids]);
  }

  /** move many items in one root write */
  async moveMany(items: ItemRef[], to: Destination): Promise<ManyResult> {
    return this.inner.moveMany(
      items.map(({ id }) => id),
      items.map(({ hash }) => hash),
      ...destinationArgs(to),
    );
  }

  /** move many items to the trash in one root write */
  async trashMany(items: ItemRef[]): Promise<ManyResult> {
    return this.inner.trashMany(
      items.map(({ id }) => id),
      items.map(({ hash }) => hash),
    );
  }

  /** delete many items for good in one root write */
  async purgeMany(items: ItemRef[]): Promise<ManyResult> {
    return this.inner.purgeMany(
      items.map(({ id }) => id),
      items.map(({ hash }) => hash),
    );
  }

  /**
   * create a document from a pdf or epub
   *
   * @throws a `ParentNotFoundError` when the folder is gone, a `BodyReadError`
   * when the platform cannot read the body, and an `UnavailableError` when the
   * store no longer holds a `StoredBody`
   */
  async createDocument(
    name: string,
    body: DocumentBody,
    to: Destination = "root",
    options: DocumentOptions = {},
  ): Promise<DocumentRef> {
    const [place, folderId, folderHash] = destinationArgs(to);
    if (body instanceof StoredBody) {
      return this.inner.createDocument(
        name,
        undefined,
        body.inner.copy(),
        body.kind,
        place,
        folderId,
        folderHash,
        checkDocumentOptions(options),
      );
    } else {
      return this.inner.createDocument(
        name,
        body.body,
        undefined,
        body.kind,
        place,
        folderId,
        folderHash,
        checkDocumentOptions(options),
      );
    }
  }

  /**
   * create a folder
   *
   * @throws a `ParentNotFoundError` when the folder to create in is gone
   */
  async createFolder(
    name: string,
    to: Destination = "root",
  ): Promise<FolderRef> {
    return this.inner.createFolder(name, ...destinationArgs(to));
  }

  /**
   * create a template from its definition, named as the definition names it
   *
   * @throws a `ParentNotFoundError` when the folder to create in is gone
   */
  async createTemplate(
    template: Template,
    to: Destination = "root",
  ): Promise<TemplateRef> {
    return this.inner.createTemplate(template.inner, ...destinationArgs(to));
  }

  /**
   * a document's pdf or epub: `kind`, or the one it has; a `NoBodyError` if
   * it has none
   */
  async body(document: DocumentRef, kind?: BodyKind): Promise<ReadBody> {
    const [read, bytes] = await this.inner.body(
      document.id,
      document.hash,
      kind,
    );
    return { kind: read, bytes };
  }

  /**
   * read a document's pdf or epub into the platform's store, reporting its
   * progress as it arrives
   */
  async storeBody(
    document: DocumentRef,
    kind?: BodyKind,
    options: DownloadOptions = {},
  ): Promise<StoredBody> {
    const { onProgress, signal } = options;
    const stored = await cancellable(
      signal,
      async (cancel) =>
        (await this.inner.storeBody(
          document.id,
          document.hash,
          kind,
          onProgress,
          cancel,
        )) as wasm.StoredBody | null,
    );
    return new newStoredBody(stored);
  }

  /** a template's `.template`, held with the client and `template` to push back */
  async template(template: TemplateRef): Promise<ClientTemplate> {
    return new newClientTemplate(
      await this.inner.template(template.id, template.hash),
    );
  }

  /**
   * write a `.template`'s edits; `template` then holds what was written.
   * Until this settles, an edit
   * of `template` or another put of it throws a `PutRunningError`.
   * {@link ClientTemplate.push | `push`} does the same, and can merge onto a
   * newer copy.
   */
  async putTemplate(
    item: TemplateRef,
    template: Template,
  ): Promise<TemplateRef> {
    return template.putting(async (inner) => {
      const [done, written] = await this.inner.putTemplate(
        item.id,
        item.hash,
        inner,
      );
      template.inner.setFile(written);
      written.free();
      return done;
    });
  }

  /**
   * the template name of each page, from `.pagedata`, held with the client and
   * `document` to push back
   */
  async pageData(document: DocumentRef): Promise<ClientPageData> {
    return new newClientPageData(
      await this.inner.pageData(document.id, document.hash),
    );
  }

  /**
   * write a document's `.pagedata` with its edits, made on the document's as
   * it is now; `data` then holds what was written. Until this settles, an
   * edit of `data` or another put of it throws a `PutRunningError`.
   */
  async putPageData(
    document: DocumentRef,
    data: PageData,
  ): Promise<DocumentRef> {
    return data.putting(async (inner) => {
      const [done, written] = await this.inner.putPageData(
        document.id,
        document.hash,
        inner,
      );
      data.inner.setFile(written);
      written.free();
      return done;
    });
  }

  /**
   * a page's layer names, held with the client and `document` to push back;
   * a `PageNotFoundError` if the document does not list the page
   */
  async pageMetadata(
    document: DocumentRef,
    page: string,
  ): Promise<ClientPageMetadata> {
    return new newClientPageMetadata(
      await this.inner.pageMetadata(document.id, document.hash, page),
    );
  }

  /** the layer names of every page that has them, each held, by page id in page order */
  async allPageMetadata(
    document: DocumentRef,
  ): Promise<Map<string, ClientPageMetadata>> {
    const read: wasm.PageMetadata[] = await this.inner.allPageMetadata(
      document.id,
      document.hash,
    );
    return byId(read.map((held) => new newClientPageMetadata(held)));
  }

  /** write one page's layer names */
  async putPageMetadata(
    document: DocumentRef,
    page: string,
    metadata: PageMetadata,
  ): Promise<DocumentRef> {
    return this.putManyPageMetadata(document, [[page, metadata]]);
  }

  /**
   * write many pages' layer names in one root write, each made on the page's as
   * it is now; each file then holds what was written. Until this settles, an
   * edit of a file or another put of it throws a `PutRunningError`, and a file
   * object or a page listed twice throws a `FileTwiceError`.
   */
  async putManyPageMetadata(
    document: DocumentRef,
    pages: Iterable<[string, PageMetadata]>,
  ): Promise<DocumentRef> {
    const listed = once(document, pages, "pageMetadata");
    const files = listed.map(([, file]) => file);
    return puttingAll(files, async (inners: wasm.PageMetadata[]) => {
      const [done, written]: [DocumentRef, wasm.PageMetadata[]] =
        await this.inner.putPageMetadata(
          document.id,
          document.hash,
          listed.map(([id]) => id),
          inners.map((inner) => inner.copy()),
        );
      for (const [index, file] of files.entries()) {
        const copy = written[index] as wasm.PageMetadata;
        file.inner.setFile(copy);
        copy.free();
      }
      return done;
    });
  }

  /**
   * a page's highlights, held with the client and `document` to push back; a
   * `PageNotFoundError` if the document does not list the page
   */
  async highlights(
    document: DocumentRef,
    page: string,
  ): Promise<ClientHighlights> {
    return new newClientHighlights(
      await this.inner.highlights(document.id, document.hash, page),
    );
  }

  /** the highlights of every page that has them, each held, by page id in page order */
  async allHighlights(
    document: DocumentRef,
  ): Promise<Map<string, ClientHighlights>> {
    const read: wasm.PageHighlights[] = await this.inner.allHighlights(
      document.id,
      document.hash,
    );
    return byId(read.map((held) => new newClientHighlights(held)));
  }

  /** write one page's highlights */
  async putHighlights(
    document: DocumentRef,
    page: string,
    highlights: PageHighlights,
  ): Promise<DocumentRef> {
    return this.putManyHighlights(document, [[page, highlights]]);
  }

  /**
   * write many pages' highlights in one root write, each made on the page's as
   * it is now; each file then holds what was written. Until this settles, an
   * edit of a file or another put of it throws a `PutRunningError`, and a file
   * object or a page listed twice throws a `FileTwiceError`.
   */
  async putManyHighlights(
    document: DocumentRef,
    pages: Iterable<[string, PageHighlights]>,
  ): Promise<DocumentRef> {
    const listed = once(document, pages, "highlights");
    const files = listed.map(([, file]) => file);
    return puttingAll(files, async (inners: wasm.PageHighlights[]) => {
      const [done, written]: [DocumentRef, wasm.PageHighlights[]] =
        await this.inner.putHighlights(
          document.id,
          document.hash,
          listed.map(([id]) => id),
          inners.map((inner) => inner.copy()),
        );
      for (const [index, file] of files.entries()) {
        const copy = written[index] as wasm.PageHighlights;
        file.inner.setFile(copy);
        copy.free();
      }
      return done;
    });
  }

  /** every file of a document, zipped under the names the account gives them */
  async documentArchive(document: DocumentRef): Promise<Uint8Array> {
    return this.inner.documentArchive(document.id, document.hash);
  }

  /** create a document from an archive {@link Client.documentArchive | `documentArchive`} made */
  async createDocumentFromArchive(
    archive: Uint8Array,
    { name, to, maxBytes }: ArchiveOptions = {},
  ): Promise<DocumentRef> {
    const [place, folderId, folderHash] =
      to === undefined ? [] : destinationArgs(to);
    return this.inner.createDocumentFromArchive(
      archive,
      name,
      place,
      folderId,
      folderHash,
      maxBytes,
    );
  }

  /** drop what the client caches of items the account no longer lists */
  async pruneCache(): Promise<void> {
    return this.inner.pruneCache();
  }

  /**
   * a page of a document, held by the client, or `undefined` if it has no
   * `.rm`; an `AlreadyOpenError` while another copy of it is held
   */
  async page(
    document: DocumentRef,
    page: string,
  ): Promise<ClientPage | undefined> {
    const held: wasm.ClientPage | undefined = await this.inner.page(
      document.id,
      document.hash,
      page,
    );
    return held === undefined ? undefined : new newClientPage(held);
  }

  /** the account's copy of a page, not held, or `undefined` if it has no `.rm` */
  async accountPage(
    document: DocumentRef,
    page: string,
  ): Promise<Page | undefined> {
    const read: wasm.Page | undefined = await this.inner.accountPage(
      document.id,
      document.hash,
      page,
    );
    return read === undefined ? undefined : new newPage(read);
  }

  /** every page of a document that has a `.rm`, held, by page id in page order */
  async allPages(document: DocumentRef): Promise<Map<string, ClientPage>> {
    const pages: wasm.ClientPage[] = await this.inner.allPages(
      document.id,
      document.hash,
    );
    return byId(pages.map((held) => new newClientPage(held)));
  }

  /** write a copy of `content` as page `page` of a document */
  async putPage(
    document: DocumentRef,
    page: string,
    content: Page | ClientPage,
  ): Promise<DocumentRef> {
    return content instanceof Page
      ? this.inner.putPage(document.id, document.hash, page, content.host())
      : this.inner.putHeldPage(
          document.id,
          document.hash,
          page,
          content.host(),
        );
  }

  /** write copies of many pages of a document in one root write */
  async putManyPages(
    document: DocumentRef,
    pages: Iterable<[string, Page | ClientPage]>,
  ): Promise<DocumentRef> {
    const batch = new wasm.PageBatch();
    try {
      for (const [id, content] of pages) {
        if (content instanceof Page) {
          batch.add(id, content.host());
        } else {
          batch.addHeld(id, content.host());
        }
      }
    } catch (error) {
      batch.free();
      throw error;
    }
    return this.inner.putManyPages(document.id, document.hash, batch);
  }

  /**
   * hold `content` as page `page` of a document, taking it: `content` cannot
   * be used after; an `AlreadyOpenError` while another copy is held, which
   * leaves `content` as it was
   */
  adopt(document: DocumentRef, page: string, content: Page): ClientPage {
    const held = this.inner.adopt(
      document.id,
      document.hash,
      page,
      content.host(),
    );
    content.take().free();
    return new newClientPage(held);
  }

  /**
   * a blank page as the tablet `model` makes it, held as page `page` of a
   * document; an `AlreadyOpenError` while another copy is held
   */
  blankPage(
    document: DocumentRef,
    page: string,
    model: DeviceModel,
  ): ClientPage {
    return new newClientPage(
      this.inner.blankPage(document.id, document.hash, page, model),
    );
  }

  /**
   * an empty batch of files read through this client, to push or pull
   * together
   */
  batch(): Batch {
    return new newBatch(this.inner);
  }

  /**
   * push every file of `files` as a {@link Batch} of them does:
   * `client.pushAll([content, page], "merge")`
   *
   * @throws as {@link Batch.extend} and {@link Batch.push} do
   */
  async pushAll(
    files: Iterable<ClientFile>,
    onConflict: OnConflict = "fail",
  ): Promise<void> {
    await this.batch().extend(files).push(onConflict);
  }

  /**
   * pull every file of `files` as a {@link Batch} of them does
   *
   * @throws as {@link Batch.extend} and {@link Batch.pull} do
   */
  async pullAll(files: Iterable<ClientFile>): Promise<void> {
    await this.batch().extend(files).pull();
  }
}
