/**
 * the offline library: a copy of the account that works offline, edits at
 * once, and sends the edits on a sync
 */

import { duration, integer } from "./check.js";
import {
  type BodyKind,
  type Client,
  checkDocumentOptions,
  type DocumentBody,
  type DocumentOptions,
  newStoredBody,
  type ReadBody,
  StoredBody,
} from "./client.js";
import type { DeviceModel } from "./devices.js";
import { cancellable, type DownloadOptions } from "./download.js";
import {
  type AuthorError,
  type CopyError,
  LibraryInUseError,
  LoadError,
  type MergeError,
  NotHeldError,
  type ResolveError,
  SignedOutError,
} from "./errors.js";
import {
  type BackgroundFilter,
  DocumentContent,
  type DocumentContentView,
  type DocumentKind,
  type FolderContentView,
  newDocumentContent,
  newFolderContent,
  newTemplate,
  type Orientation,
  type Template,
  type TextAlignment,
  type Zoom,
} from "./files.js";
import { type ItemFileView, type ItemView, readTree } from "./items.js";
import {
  newOpenPage,
  newPage,
  type OpenPage,
  type Page,
  type Rectangle,
} from "./page.js";
import type { Platform } from "./platform.js";
import {
  type PageSize,
  type PageTemplate,
  readDrawing,
  type TemplateDrawing,
} from "./template.js";
import { wasm } from "./wasm.js";

/** how a library loads */
export interface LibraryOptions {
  /**
   * whether a sync fetches each document's pages ahead of their first read
   *
   * @defaultValue true
   */
  fetchPages?: boolean;
}

/**
 * a version of one library, which moves with every change it shows; from
 * {@link Library.version | `version`}
 */
export class LibraryVersion {
  /** @internal */
  readonly stamp: number;
  /** @internal */
  readonly number: bigint;

  private constructor(stamp: number, number: bigint) {
    this.stamp = stamp;
    this.number = number;
  }

  /** whether `other` is the same version of the same library */
  equals(other: LibraryVersion): boolean {
    return this.stamp === other.stamp && this.number === other.number;
  }
}

const newLibraryVersion = LibraryVersion as unknown as new (
  stamp: number,
  number: bigint,
) => LibraryVersion;

/** where following an item's parents up ends: stray for a missing folder or a cycle */
export type Top = "root" | "trash" | "stray";

/** where a page goes: before or after every page */
export type PagePosition = "start" | "end";

/** the `.content` fields a library document sets, each with its value */
export interface ContentValues {
  /** the cover: a page's place, or the last page opened */
  cover: number | "lastVisited";
  /** the font of reflowed text */
  fontName: string;
  /** the line height, or the device's default */
  lineHeight: number | undefined;
  /** the margins */
  margins: number;
  /** the orientation */
  orientation: Orientation;
  /** the alignment of reflowed text */
  textAlignment: TextAlignment;
  /** the scale of reflowed text */
  textScale: number;
  /** the zoom */
  zoom: Zoom;
  /** the filter on the background */
  backgroundFilter: BackgroundFilter;
}

/** one `.content` field a library document's {@link Document.setField | `setField`} sets */
export type ContentField = {
  [Field in keyof ContentValues]: {
    /** the field */
    field: Field;
    /** its new value */
    value: ContentValues[Field];
  };
}[keyof ContentValues];

/** the progress a sync reports as it runs */
export type SyncProgress =
  | {
      /** reading the account */
      stage: "fetching";
      /** the items read or skipped so far */
      loaded: number;
      /** the items in the account */
      total: number;
      /** the items at a state this device has not seen */
      discovered: number;
      /** the item just read or skipped, for the progress after its read */
      last?: string;
    }
  | {
      /** sending queued edits */
      stage: "sending";
      /** the files sent so far */
      sent: number;
      /** the files the write sends */
      total: number;
      /** the bytes of the files sent so far */
      sentBytes: number;
      /** the bytes of the files the write sends */
      totalBytes: number;
    };

/** the last sync that failed */
export interface SyncFailure {
  /** when it failed */
  at: Date;
  /** the error's message and those of its causes */
  message: string;
  /** what a caller can do about it */
  kind: "offline" | "unauthorized" | "transient" | "other";
  /** whether syncing again later may succeed: it is offline or transient */
  transient: boolean;
}

/** what the library's syncs are doing */
export interface SyncStatus {
  /** the syncs in flight, including ones waiting behind another */
  active: number;
  /** whether any sync is in flight */
  running: boolean;
  /** the progress of the running fetch */
  fetching?: {
    /** the items read or skipped so far */
    loaded: number;
    /** the items in the account */
    total: number;
    /** the items at a state this device has not seen */
    discovered: number;
    /** the item just read or skipped, for the progress after its read */
    last?: string;
  };
  /** the progress of the running write */
  sending?: {
    /** the files sent so far */
    sent: number;
    /** the files the write sends */
    total: number;
    /** the bytes of the files sent so far */
    sentBytes: number;
    /** the bytes of the files the write sends */
    totalBytes: number;
  };
  /** the last sync that failed, cleared when one succeeds */
  lastFailure?: SyncFailure;
}

/** a root replaced by a write that purged something */
export interface RootBackup {
  /** the hash of the root index replaced */
  hash: string;
  /** its generation */
  generation: bigint;
  /** when it was replaced */
  replacedAt: Date;
}

/** what a given-up edit was to change */
export type LostChange =
  | {
      /** made the item */
      kind: "created";
    }
  | {
      /** renamed it */
      kind: "renamed";
      /** the new name */
      name: string;
    }
  | {
      /** moved it */
      kind: "moved";
      /** `""` for the root, `"trash"`, or a folder's id */
      parent: string;
    }
  | {
      /** starred or unstarred it */
      kind: "starred";
      /** whether it was starred */
      starred: boolean;
    }
  | {
      /** set the page last opened */
      kind: "lastOpened";
      /** the page's place in the page order */
      page: number;
    }
  | {
      /** purged it */
      kind: "purged";
    }
  | {
      /** another change */
      kind: "other";
    };

/** a queued edit that was given up */
export interface LostEdit {
  /** the item */
  id: string;
  /** what it was to change */
  change: LostChange;
  /** why it was given up */
  reason:
    | "overruled"
    | "purged"
    | "restored"
    | "movedOut"
    | "folderPurged"
    | "noBody"
    | "unrecoverable"
    | "other";
  /** the account's later change of the same field, when that is why */
  overruledBy?: LostChange;
}

/** one of an item's edited files: a document's `.content` or page, or a template's definition */
export interface DocumentFile {
  /** the item */
  id: string;
  /** which file: the `.content`, a page's `.rm`, or a template's `.template` */
  file: "content" | "page" | "template";
  /** the page, for a page's file */
  page?: string;
}

/** why a file's local edits were not sent */
export type ConflictReason =
  | "page"
  | "unresolved"
  | "content"
  | "purged"
  | "pageDeleted"
  | "unreadable"
  | "unrecoverable"
  | "accountUnreadable"
  | "other";

/** a file whose local edits were not sent */
export interface FileConflict extends DocumentFile {
  /** why */
  reason: ConflictReason;
  /**
   * how the local copy failed, for `"unreadable"`: it is not a version 6
   * page, the store lost it, or it could not be read back
   */
  copy?: "notEditable" | "unavailable" | "damaged" | "other";
  /**
   * why the `.content` could not be merged, for `"content"`: the `cPages`
   * author tables cannot be combined, the sides are different kinds of item,
   * or the merge is not a `.content` the core reads
   */
  content?: "authors" | "kinds" | "unreadable" | "other";
  /**
   * the error the reason holds: why the page could not be merged, for
   * `"page"`; why the merged page does not resolve, for `"unresolved"`; why
   * the author tables cannot be combined, for `content: "authors"`; how the
   * local copy failed, with its hash, for `"unreadable"`
   */
  error?: MergeError | ResolveError | AuthorError | CopyError;
  /** the reason as text */
  message: string;
  /** the hash of the local copy the edits apply to */
  hash: string;
}

/** what a sync found besides its outcome */
export interface SyncReport {
  /** the items found at a state this device had not seen */
  discovered: number;
  /** queued edits that were given up */
  lostEdits: LostEdit[];
  /** items the account no longer has, whose edits were dropped */
  notFound: string[];
  /** the root a purge in this sync replaced */
  replacedRoot?: RootBackup;
  /** items with a file missing or unreadable, which keep their edits queued */
  skipped: string[];
  /** files whose local edits were sent */
  merged: DocumentFile[];
  /** files whose local edits were not sent */
  conflicts: FileConflict[];
  /** `.content` or `.template` fields both sides changed, each a path of keys joined by `/` */
  overwritten: {
    /** the item */
    id: string;
    /** the fields */
    fields: string[];
  }[];
  /** items another device purged that were put back for their local edits */
  recovered: string[];
}

/** the outcome of a sync */
export type SyncOutcome =
  | {
      /** nothing needed sending */
      kind: "upToDate";
      /** what else it found */
      report: SyncReport;
    }
  | {
      /** the queued edits were sent */
      kind: "synced";
      /** the edits sent */
      sent: number;
      /** the races lost on the way */
      retries: number;
      /** the passes run */
      passes: number;
      /** what else it found */
      report: SyncReport;
    }
  | {
      /** other clients kept writing first, and the edits are still queued */
      kind: "contended";
      /** the races lost */
      retries: number;
      /** what else it found */
      report: SyncReport;
    };

/** how a sync runs */
export interface SyncOptions {
  /**
   * whether the call may share a sync another caller ran meanwhile
   *
   * @defaultValue true
   */
  joinRunning?: boolean;
  /** called with each step of the sync's progress */
  onProgress?: (progress: SyncProgress) => void;
}

type RawBackup = { hash: string; generation: number; replacedAt: number };
type RawReport = Omit<SyncReport, "replacedRoot"> & {
  replacedRoot?: RawBackup;
};

function backup({ hash, generation, replacedAt }: RawBackup): RootBackup {
  return {
    hash,
    generation: BigInt(generation),
    replacedAt: new Date(replacedAt),
  };
}

function outcome(raw: SyncOutcome & { report: RawReport }): SyncOutcome {
  const { replacedRoot, ...report } = raw.report;
  return {
    ...raw,
    report:
      replacedRoot === undefined
        ? report
        : { ...report, replacedRoot: backup(replacedRoot) },
  };
}

const CONTENT_KEYS: Record<ContentField["field"], string> = {
  cover: "coverPageNumber",
  fontName: "fontName",
  lineHeight: "lineHeight",
  margins: "margins",
  orientation: "orientation",
  textAlignment: "textAlignment",
  textScale: "textScale",
  zoom: "zoomMode",
  backgroundFilter: "viewBackgroundFilter",
};

function fieldArgs({ field, value }: ContentField): [string, unknown] {
  if (field === "cover") {
    return [CONTENT_KEYS.cover, value === "lastVisited" ? -1 : value];
  } else if (field === "lineHeight") {
    return [CONTENT_KEYS.lineHeight, value ?? null];
  } else if (field === "zoom" && typeof value !== "string") {
    return ["customZoom", value];
  } else {
    return [CONTENT_KEYS[field], value];
  }
}

const KINDS: readonly DocumentKind[] = ["pdf", "epub", "notebook"];
const TOPS: readonly Top[] = ["root", "trash", "stray"];

/** one of the files the account lists for an item */
export class EntryFile {
  readonly #library: Library;
  readonly #id: string;
  /** its name in the item's index, such as `<id>.content` or `<id>/<page>.rm` */
  readonly name: string;
  /** its hash */
  readonly hash: string;
  /** its size in bytes */
  readonly size: bigint;

  private constructor(library: Library, id: string, file: ItemFileView) {
    this.#library = library;
    this.#id = id;
    this.name = file.name;
    this.hash = file.hash;
    this.size = file.size;
  }

  /** the kind of body it is, or `undefined` for a file that is not a document's body */
  get bodyKind(): BodyKind | undefined {
    if (this.name === `${this.#id}.pdf`) {
      return "pdf";
    } else if (this.name === `${this.#id}.epub`) {
      return "epub";
    } else {
      return undefined;
    }
  }

  /** the file as the account has it, without this device's unsent edits */
  async bytes(): Promise<Uint8Array> {
    return this.#library.inner.fileBytes(this.#id, this.name);
  }

  /** whether the platform's store holds the file */
  async isStored(): Promise<boolean> {
    return this.#library.inner.isFileStored(this.#id, this.name);
  }

  /**
   * fetch the file into the platform's store, unless it holds it, so it
   * reads offline
   *
   * A pdf or epub reports its progress as it arrives; any other file, and
   * one the store holds, reports once at its whole size.
   */
  async store(options: DownloadOptions = {}): Promise<void> {
    const { onProgress, signal } = options;
    await cancellable(
      signal,
      async (cancel) =>
        (await this.#library.inner.storeFile(
          this.#id,
          this.name,
          onProgress,
          cancel,
        )) as undefined | null,
    );
  }
}

const newEntryFile = EntryFile as unknown as new (
  library: Library,
  id: string,
  file: ItemFileView,
) => EntryFile;

/** a place items are created in: the root, the trash or a folder */
abstract class PlaceOf {
  /** @internal */
  readonly library: Library;

  protected constructor(library: Library) {
    this.library = library;
  }

  /** @internal */
  protected abstract placeArgs(): [string, string | undefined];

  /** the items directly inside it, in id order */
  children(): Entry[] {
    const [place, id] = this.placeArgs();
    return this.library.childrenOf(place, id);
  }

  /** create a folder in it, which the next sync sends */
  createFolder(name: string): Folder {
    const [place, id] = this.placeArgs();
    const made = this.library.inner.createFolder(place, id, name);
    return this.library.held(made) as Folder;
  }

  /** create a pdf or epub document in it, which the next sync sends */
  async createDocument(
    name: string,
    body: DocumentBody,
    options: DocumentOptions = {},
  ): Promise<Document> {
    const [place, id] = this.placeArgs();
    const stored = body instanceof StoredBody;
    const made: string = await this.library.inner.createDocument(
      place,
      id,
      name,
      stored ? undefined : body.body,
      stored ? body.inner.copy() : undefined,
      body.kind,
      checkDocumentOptions(options),
    );
    return this.library.held(made) as Document;
  }

  /**
   * create a template of `definition` in it, named as the definition names
   * itself, which the next sync sends
   */
  async createTemplate(definition: Template): Promise<LibraryTemplate> {
    const [place, id] = this.placeArgs();
    const made: string = await this.library.inner.createTemplate(
      place,
      id,
      definition.inner,
    );
    return this.library.held(made) as LibraryTemplate;
  }
}

/** the top level of the library */
export class Root extends PlaceOf {
  /** @internal */
  protected placeArgs(): [string, undefined] {
    return ["root", undefined];
  }
}

const newRoot = Root as unknown as new (library: Library) => Root;

/** the trash */
export class Trash extends PlaceOf {
  /** @internal */
  protected placeArgs(): [string, undefined] {
    return ["trash", undefined];
  }

  /** purge everything in the trash, returning the ids queued to purge */
  purge(): string[] {
    return this.library.inner.purgeTrash() as string[];
  }

  /**
   * purge exactly the items `ids`, each in the trash or in a folder there,
   * and not what is inside them, queued at once so the next sync sends them
   * together; the sync purges those still in the trash then
   *
   * @throws a `NotHeldError` for an id the library does not hold, and a
   * `NotInTrashError` for one not in the trash; nothing is purged then
   */
  purgeItems(ids: readonly string[]): void {
    this.library.inner.purgeTrashItems([...ids]);
  }

  /**
   * everything in the trash, folders and what is inside them, as
   * {@link Trash.purge | `purge`} would purge it now
   */
  all(): Entry[] {
    return (this.library.inner.trashAll() as string[]).map((id) =>
      this.library.held(id),
    );
  }
}

const newTrash = Trash as unknown as new (library: Library) => Trash;

/**
 * the items under neither the root nor the trash: below a folder the
 * library does not hold, or in a parent cycle; show them with a warning
 */
export class Stray {
  readonly #library: Library;

  private constructor(library: Library) {
    this.#library = library;
  }

  /** the topmost stray items, in id order */
  children(): Entry[] {
    return this.#library.strayTops();
  }
}

const newStray = Stray as unknown as new (library: Library) => Stray;

/** the parent of an item: a folder the library does not hold */
export class MissingFolder {
  /** the folder's id */
  readonly id: string;

  private constructor(id: string) {
    this.id = id;
  }
}

/** @internal */
export const newMissingFolder = MissingFolder as unknown as new (
  id: string,
) => MissingFolder;

/** where an item sits */
export type Location = Root | Trash | Folder | MissingFolder;

/** a place that holds items, and where an item is moved to: the root, the trash or a folder */
export type Place = Root | Trash | Folder;

/** the fields and edits every item shares */
abstract class LibraryItem {
  /** @internal */
  readonly library: Library;
  /** @internal */
  readonly view: ItemView;

  protected constructor(library: Library, view: ItemView) {
    this.library = library;
    this.view = view;
  }

  /** @internal */
  protected abstract again(): this;

  /** the id, which finds the item again */
  get id(): string {
    return this.view.id;
  }

  /** the name shown on the device */
  get name(): string {
    return this.view.name;
  }

  /** whether it is starred */
  get starred(): boolean {
    return this.view.starred;
  }

  /**
   * whether the last sync could not read it as the account holds it, so it
   * shows as it was last read, or, never read, with only what its `.metadata`
   * and file list give; an app should show it with a warning
   */
  get unreadable(): boolean {
    return this.view.unreadable;
  }

  /** the size of all its files, as the account reports it */
  get accountSizeBytes(): bigint {
    return this.view.accountSizeBytes;
  }

  /** the hash the account lists it at, or `undefined` if no fetch has seen it */
  get hash(): string | undefined {
    return this.view.hash;
  }

  /** when it was last renamed or read */
  get modifiedAt(): Date {
    return new Date(this.view.modifiedAt);
  }

  /** where following its parents up ends */
  get top(): Top {
    return TOPS[this.view.top] ?? "stray";
  }

  /** the files the account lists for it */
  files(): EntryFile[] {
    return this.view.files.map(
      (file) => new newEntryFile(this.library, this.id, file),
    );
  }

  /** the file named `name` in its index, such as `<id>.content`, if the account lists it */
  file(name: string): EntryFile | undefined {
    const file = this.view.files.find((listed) => listed.name === name);
    return file === undefined
      ? undefined
      : new newEntryFile(this.library, this.id, file);
  }

  /**
   * fetch each file the account lists for it into the platform's store,
   * unless it holds it, so it reads offline; throws for the first that failed
   */
  async storeFiles(): Promise<void> {
    await this.library.inner.storeFiles(this.id);
  }

  /**
   * everything inside it, through folders, each once, as
   * {@link LibraryItem.purgeAll | `purgeAll`} would purge it now; none for a
   * document or a template
   */
  descendants(): Entry[] {
    return (this.library.inner.descendants(this.id) as string[]).map((id) =>
      this.library.held(id),
    );
  }

  /** where it sits */
  parent(): Location {
    const view = this.view;
    switch (view.parentKind) {
      case 0:
        return this.library.root();
      case 1:
        return this.library.trash();
      default:
        return (
          this.library.folder(view.parentId) ??
          new newMissingFolder(view.parentId)
        );
    }
  }

  /** rename it, and return it as it is now */
  rename(name: string): this {
    this.library.inner.rename(this.id, name);
    return this.again();
  }

  /** move it, including into and out of the trash, and return it as it is now */
  moveTo(destination: Place): this {
    const [place, folder] = this.library.placeOf(destination);
    this.library.inner.moveTo(this.id, place, folder);
    return this.again();
  }

  /** move it to the trash, and return it as it is now */
  trash(): this {
    this.library.inner.trash(this.id);
    return this.again();
  }

  /** move it out of the trash to the root, and return it as it is now */
  restore(): this {
    this.library.inner.restore(this.id, undefined);
    return this.again();
  }

  /** move it out of the trash into `folder`, and return it as it is now */
  restoreInto(folder: Folder): this {
    const [, id] = this.library.placeOf(folder);
    this.library.inner.restore(this.id, id);
    return this.again();
  }

  /** star or unstar it, and return it as it is now */
  star(starred: boolean): this {
    this.library.inner.star(this.id, starred);
    return this.again();
  }

  /** purge it for good; what is inside a folder stays and becomes stray */
  purge(): void {
    this.library.inner.purge(this.id);
  }

  /** purge it and everything inside it, returning the ids queued to purge */
  purgeAll(): string[] {
    return this.library.inner.purgeAll(this.id) as string[];
  }

  /** the size of its files the store holds, in bytes */
  async localSizeBytes(): Promise<bigint> {
    return this.library.inner.localSizeBytes(this.id);
  }
}

/** the tags a document and a folder have, which a template has none of */
abstract class TaggedItem extends LibraryItem {
  /** the tags, with the edits not yet sent; the account's own are `accountTags` */
  get tags(): string[] {
    return this.view.tags;
  }

  /** the tags as the account last listed them, without the edits not yet sent */
  get accountTags(): string[] {
    return this.library.inner.accountTags(this.id) as string[];
  }

  /** add the tag `name`, unless it has it, and return it as it is now */
  async addTag(name: string): Promise<this> {
    await this.library.inner.addTag(this.id, name);
    return this.again();
  }

  /** remove the tag `name`, and return it as it is now */
  async removeTag(name: string): Promise<this> {
    await this.library.inner.removeTag(this.id, name);
    return this.again();
  }
}

/**
 * a folder of the library, as it was when handed out
 *
 * An edit returns it as it is after; one of an item purged since throws a
 * `NotHeldError`.
 */
export class Folder extends TaggedItem {
  /** @internal */
  protected again(): this {
    return this.library.heldAs(this.id, Folder) as this;
  }

  /** the items directly inside it, in id order */
  children(): Entry[] {
    return this.library.childrenOf("folder", this.id);
  }

  /** create a folder in it, which the next sync sends */
  createFolder(name: string): Folder {
    const made = this.library.inner.createFolder("folder", this.id, name);
    return this.library.held(made) as Folder;
  }

  /** create a pdf or epub document in it, which the next sync sends */
  async createDocument(
    name: string,
    body: DocumentBody,
    options: DocumentOptions = {},
  ): Promise<Document> {
    return new FolderPlace(this.library, this.id).createDocument(
      name,
      body,
      options,
    );
  }

  /**
   * create a template of `definition` in it, named as the definition names
   * itself, which the next sync sends
   */
  async createTemplate(definition: Template): Promise<LibraryTemplate> {
    return new FolderPlace(this.library, this.id).createTemplate(definition);
  }

  /** its `.content` with the edits not yet sent */
  async content(): Promise<FolderContentView> {
    return new newFolderContent(await this.library.inner.content(this.id));
  }

  /** its `.content` as the account last listed it, if it has one */
  accountContent(): FolderContentView | undefined {
    const inner = this.library.inner.accountContent(this.id);
    return inner === undefined ? undefined : new newFolderContent(inner);
  }
}

const newFolder = Folder as unknown as new (
  library: Library,
  view: ItemView,
) => Folder;

class FolderPlace extends PlaceOf {
  readonly #id: string;

  constructor(library: Library, id: string) {
    super(library);
    this.#id = id;
  }

  protected placeArgs(): [string, string] {
    return ["folder", this.#id];
  }
}

/**
 * a document of the library, as it was when handed out
 *
 * An edit returns it as it is after; one of an item purged since throws a
 * `NotHeldError`.
 */
export class Document extends TaggedItem {
  /** @internal */
  protected again(): this {
    return this.library.heldAs(this.id, Document) as this;
  }

  /** the format of the document */
  get kind(): DocumentKind {
    return KINDS[this.view.documentKind] ?? "notebook";
  }

  /**
   * the place in the page order of the page the reader was last on, counting
   * from zero
   */
  get lastOpenedIndex(): number | undefined {
    return this.view.lastOpenedIndex;
  }

  /**
   * the kinds of body it has, the epub first and then the pdf, as the account
   * lists them, whatever order its files are in
   */
  get bodies(): BodyKind[] {
    return this.library.inner.bodies(this.id) as BodyKind[];
  }

  /** the file of its body of `kind`, or of its own kind and then the other */
  bodyFile(kind?: BodyKind): EntryFile | undefined {
    const files = this.files();
    const find = (wanted: BodyKind) =>
      files.find(({ name }) => name === `${this.id}.${wanted}`);
    if (kind !== undefined) {
      return find(kind);
    } else if (this.kind === "epub") {
      return find("epub") ?? find("pdf");
    } else {
      return find("pdf") ?? find("epub");
    }
  }

  /** its body, picked as {@link Document.bodyFile | `bodyFile`} picks it */
  async body(kind?: BodyKind): Promise<ReadBody> {
    const [read, bytes] = await this.library.inner.body(this.id, kind);
    return { kind: read, bytes };
  }

  /**
   * fetch its body into the store, if it is not there, reporting its progress
   * as it arrives, or once at its whole size if the store holds it
   */
  async storeBody(
    kind?: BodyKind,
    options: DownloadOptions = {},
  ): Promise<StoredBody> {
    const { onProgress, signal } = options;
    const stored = await cancellable(
      signal,
      async (cancel) =>
        (await this.library.inner.storeBody(
          this.id,
          kind,
          onProgress,
          cancel,
        )) as wasm.StoredBody | null,
    );
    return new newStoredBody(stored);
  }

  /** its `.content` with the edits not yet sent */
  async content(): Promise<DocumentContentView> {
    return new newDocumentContent(await this.library.inner.content(this.id));
  }

  /** its `.content` as the account last listed it, if it has one */
  accountContent(): DocumentContentView | undefined {
    const inner = this.library.inner.accountContent(this.id);
    return inner === undefined ? undefined : new newDocumentContent(inner);
  }

  /** set one field of its `.content`, and return it as it is now */
  async setField(field: ContentField): Promise<this> {
    await this.library.inner.setField(this.id, ...fieldArgs(field));
    return this.again();
  }

  /**
   * the number of pages {@link Document.pages | `pages`} gives, with the
   * edits not yet sent
   */
  get pageCount(): number {
    return this.library.inner.pageCount(this.id);
  }

  /**
   * whether it is an epub the tablet never laid out, which lists no page ids
   * until {@link Document.setPageCount | `setPageCount`} gives it some
   */
  get needsPageIds(): boolean {
    return this.library.inner.needsPageIds(this.id);
  }

  /** the page `id`, if the document lists it */
  async page(id: string): Promise<DocumentPage | undefined> {
    return (await this.pages()).find((page) => page.id === id);
  }

  /**
   * its pages, in page order; a pdf or epub that lists no page ids has one
   * page with no id for each page of its file
   */
  async pages(): Promise<DocumentPage[]> {
    const pages: PageOut[] = await this.library.inner.pages(this.id);
    return pages.map((page) => new newDocumentPage(this, page));
  }

  /**
   * add a blank page at `position`, and return it
   *
   * It edits `cPages` when the document has it, and else the `pages` list,
   * where the page added maps to no page in `redirectionPageMap`; a document
   * with neither throws a {@link ContentEditError} until
   * {@link Document.setPages | `setPages`} gives it ids.
   */
  async addPage(position: PagePosition): Promise<DocumentPage> {
    const page = await this.library.inner.addPage(this.id, position);
    return new newDocumentPage(this.again(), page);
  }

  /**
   * give an epub that lists no page ids `count` of them, as
   * {@link Document.setPageCount | `setPageCount`} does, unless it
   * {@link Document.needsPageIds | needs none}, and return it as it is now
   *
   * @throws RangeError if `count` is not an integer from 0 to 2^32 - 1
   */
  async givePageIds(count: number): Promise<this> {
    const checked = integer(count, "a page count");
    await this.library.inner.givePageIds(this.id, checked);
    return this.again();
  }

  /**
   * every file of it zipped, with the edits not yet sent, as
   * `Client.documentArchive` zips the account's; a file it does not edit,
   * such as the body, is fetched if the store does not hold it
   */
  async archive(): Promise<Uint8Array> {
    return this.library.inner.archive(this.id);
  }

  /**
   * the zip {@link Document.archive | `archive`} makes, as a stream that
   * fetches and zips a file at a time as it is read, so no more than about
   * one file is held at once; it errors as `archive` throws
   */
  archiveStream(): ReadableStream<Uint8Array> {
    const opened: Promise<wasm.ArchiveChunks> = Promise.resolve().then(() =>
      this.library.inner.archiveChunks(this.id),
    );
    let freed = false;
    const done = async () => {
      const chunks = await opened.catch(() => undefined);
      if (!freed) {
        freed = true;
        chunks?.free();
      }
    };
    return new ReadableStream<Uint8Array>(
      {
        pull: async (controller) => {
          try {
            const chunk = await (await opened).nextChunk();
            if (chunk === undefined) {
              await done();
              controller.close();
            } else {
              controller.enqueue(chunk);
            }
          } catch (error) {
            await done();
            throw error;
          }
        },
        cancel: done,
      },
      { highWaterMark: 0 },
    );
  }

  /**
   * set the page ids of a document without `cPages`, as the reMarkable Mac
   * app does on opening a document the tablet never laid out, and return it
   * as it is now
   *
   * As {@link DocumentContent.setPages | `DocumentContent.setPages`} does:
   * `pages` becomes the `pages` list, `redirectionPageMap` becomes `0..n`, and
   * `pageCount` and `originalPageCount` become `n`. The page edits, such as
   * {@link Document.addPage | `addPage`}, can then be made.
   *
   * @throws {@link ContentEditError} with reason `"hasPageList"` if the
   * document has `cPages`, or `"duplicatePage"` if `pages` lists an id twice
   */
  async setPages(pages: string[]): Promise<this> {
    await this.library.inner.setPages(this.id, pages);
    return this.again();
  }

  /**
   * set an epub's page ids to `count`, keeping the ids it lists in order,
   * dropping those past `count`, and adding new ones after, as
   * {@link Document.setPages | `setPages`} sets them, and return it as it is
   * now
   *
   * The page count of an epub is a layout the device works out, so this lets
   * a reader that laid it out itself give it ids. A sync whose account copy
   * another device gave ids keeps those and adds to or drops from them.
   *
   * @throws RangeError if `count` is not an integer from 0 to 2^32 - 1
   * @throws {@link ContentEditError} with reason `"hasPdf"` if the document
   * has a pdf, `"notEpub"` if it is not an epub, or `"hasPageList"` if it has
   * `cPages`
   */
  async setPageCount(count: number): Promise<this> {
    const checked = integer(count, "a page count");
    await this.library.inner.setPageCount(this.id, checked);
    return this.again();
  }

  /**
   * set the page the reader was last on by its index, and return it as it is
   * now
   *
   * An epub with no pdf and no `cPages` that lists `index` page ids or fewer
   * first gets ids up to that page, as
   * {@link Document.setPageCount | `setPageCount`} gives them, keeping those
   * it lists, as the reMarkable Mac app does, since the tablet ignores a page
   * past the ids listed.
   *
   * @throws RangeError if `index` is not an integer from 0 to 2^32 - 1
   * @throws {@link ContentEditError} as `setPageCount` does
   */
  async setLastOpenedIndex(index: number): Promise<this> {
    const checked = integer(index, "a page index");
    await this.library.inner.setLastOpenedIndex(this.id, checked);
    return this.again();
  }

  /** the page the reader was last on, if the document lists it */
  async lastOpenedPage(): Promise<DocumentPage | undefined> {
    const page: PageOut | undefined = await this.library.inner.lastOpenedPage(
      this.id,
    );
    return page === undefined ? undefined : new newDocumentPage(this, page);
  }
}

const newDocument = Document as unknown as new (
  library: Library,
  view: ItemView,
) => Document;

/**
 * a template item of the library, as it was when handed out, whose
 * definition its `.template` holds; named apart from {@link Template}, the
 * definition itself
 *
 * {@link LibraryTemplate.definition | `definition`} reads the definition with
 * the edits not yet sent, and
 * {@link LibraryTemplate.putDefinition | `putDefinition`} queues the edits
 * made with its setters. The next sync merges them field by field with the
 * account's copy, where of a field both changed the later change wins. A sync
 * stores each template's definition, so it reads offline. An edit returns it
 * as it is after; one of an item purged since throws a `NotHeldError`.
 *
 * @example
 * ```ts
 * const template = library.template(id);
 * if (template !== undefined) {
 *   const definition = await template.definition();
 *   definition.setAuthor("me");
 *   await template.putDefinition(definition);
 * }
 * ```
 */
export class LibraryTemplate extends LibraryItem {
  /** @internal */
  protected again(): this {
    return this.library.heldAs(this.id, LibraryTemplate) as this;
  }

  /** its definition, its `.template`, with the edits not yet sent */
  async definition(): Promise<Template> {
    return new newTemplate(await this.library.inner.definition(this.id));
  }

  /**
   * queue the edits made to `definition` since it was read or last put, take
   * them as made, and return it as it is now; until this settles, an edit of
   * `definition` or another put of it throws a `PutRunningError`
   */
  async putDefinition(definition: Template): Promise<this> {
    await definition.putting(async (inner) => {
      const written = await this.library.inner.putDefinition(this.id, inner);
      definition.inner.setFile(written);
      written.free();
    });
    return this.again();
  }
}

const newLibraryTemplate = LibraryTemplate as unknown as new (
  library: Library,
  view: ItemView,
) => LibraryTemplate;

/** a document, a folder or a template of the library */
export type Entry = Document | Folder | LibraryTemplate;

/** the file a library page's highlight is from */
export type HighlightSource =
  /** the page's `.rm` file, its rectangles placed as the page's points are */
  | "page"
  /**
   * the `.highlights` file older firmware wrote, its rectangles placed as a
   * `HighlightRect` is
   */
  | "highlights";

/** a highlighted passage of a library page */
export interface PageHighlight {
  /** the highlighted text */
  text: string;
  /** the color code, named by `Color` */
  color: number;
  /** the character offset into the page's text, if known */
  start?: number;
  /** the number of characters highlighted, if known */
  length?: number;
  /** the rectangles it covers */
  rectangles: Rectangle[];
  /** the file it is from */
  source: HighlightSource;
}

/** a page as the core hands it out */
interface PageOut {
  id?: string;
  index: number;
  sourcePage?: number;
}

/**
 * a page of a library document, as it was when handed out
 *
 * A call on a page the document no longer lists throws a
 * `PageNotFoundError`, except {@link DocumentPage.delete | `delete`}. A page
 * of a pdf or epub that lists no page ids has no
 * {@link DocumentPage.id | `id`}: it shows the page of its file at its
 * {@link DocumentPage.index | `index`}, nothing is drawn on it, and an edit
 * of it throws a `ContentEditError` with reason `"noPageList"` until
 * {@link Document.setPages | `setPages`} or
 * {@link Document.setPageCount | `setPageCount`} gives the document ids.
 */
export class DocumentPage {
  /** the document the page is of */
  readonly document: Document;
  /**
   * the page's id, which finds it again with {@link Document.page | `page`},
   * or `undefined` for a page of a document that lists no page ids
   */
  readonly id: string | undefined;
  /** the place in the document's page order, counting from zero */
  readonly index: number;
  /**
   * the page of the document's pdf or epub that it shows, counting from zero,
   * or `undefined` for a page of its own
   */
  readonly sourcePage: number | undefined;

  private constructor(document: Document, page: PageOut) {
    this.document = document;
    this.id = page.id;
    this.index = page.index;
    this.sourcePage = page.sourcePage;
  }

  get #inner(): wasm.Library {
    return this.document.library.inner;
  }

  #again(page: PageOut): DocumentPage {
    return new DocumentPage(
      this.document.library.heldAs(this.document.id, Document),
      page,
    );
  }

  /** the page's `.rm` file as the account lists it, if it has one */
  get inkFile(): EntryFile | undefined {
    return this.id === undefined
      ? undefined
      : this.document.file(`${this.document.id}/${this.id}.rm`);
  }

  /** the page as the library has it, or `undefined` if nothing was drawn on it */
  async read(): Promise<Page | undefined> {
    const page = await this.#inner.readPage(
      this.document.id,
      this.id,
      this.index,
    );
    return page === undefined ? undefined : new newPage(page);
  }

  /**
   * its highlights: those its `.rm` file holds, with the edits not yet sent,
   * then those of the `.highlights` file older firmware wrote for it; a
   * `.highlights` file that does not read adds none
   */
  async highlights(): Promise<PageHighlight[]> {
    return this.#inner.pageHighlights(this.document.id, this.id, this.index);
  }

  /**
   * the template it is drawn over: the one `cPages` names, or else the one
   * the document's `.pagedata` gives its place, or `undefined` if neither
   * names one rmapi knows
   */
  async template(): Promise<PageTemplate | undefined> {
    return this.#inner.pageTemplate(this.document.id, this.id, this.index);
  }

  /**
   * open it for writing as the tablet `model` would; an `AlreadyOpenError`
   * while it is open already, and a `NoPageIdsError` for a page with no id
   */
  async open(model: DeviceModel): Promise<OpenPage> {
    return new newOpenPage(
      await this.#inner.openPage(this.document.id, this.id, this.index, model),
      this,
    );
  }

  /** move it to an end of its document, and return it as it is now */
  async moveTo(position: PagePosition): Promise<DocumentPage> {
    return this.#again(
      await this.#inner.movePage(
        this.document.id,
        this.id,
        this.index,
        position,
      ),
    );
  }

  /**
   * move it right after `page` of the same document, and return it as it is
   * now; an `OtherDocumentError` for a page of another document
   */
  async moveAfter(page: DocumentPage): Promise<DocumentPage> {
    return this.#again(
      await this.#inner.movePageAfter(
        this.document.id,
        this.id,
        this.index,
        page.document.id,
        page.id,
        page.index,
      ),
    );
  }

  /** delete it, and return the document as it is now */
  async delete(): Promise<Document> {
    await this.#inner.deletePage(this.document.id, this.id, this.index);
    return this.document.library.heldAs(this.document.id, Document);
  }

  /** its tags as the library has them now, with the edits not yet sent */
  async tags(): Promise<string[]> {
    return this.#inner.pageTags(this.document.id, this.id, this.index);
  }

  /** tag it, and return it as it is now */
  async addTag(name: string): Promise<DocumentPage> {
    return this.#again(
      await this.#inner.addPageTag(this.document.id, this.id, this.index, name),
    );
  }

  /** untag it, and return it as it is now */
  async removeTag(name: string): Promise<DocumentPage> {
    return this.#again(
      await this.#inner.removePageTag(
        this.document.id,
        this.id,
        this.index,
        name,
      ),
    );
  }

  /** make it the page the reader was last on, and return it as it is now */
  async setLastOpened(): Promise<DocumentPage> {
    return this.#again(
      await this.#inner.setLastOpened(this.document.id, this.id, this.index),
    );
  }

  /** add a blank page right after it, and return the new page */
  async addPageAfter(): Promise<DocumentPage> {
    return this.#again(
      await this.#inner.addPageAfter(this.document.id, this.id, this.index),
    );
  }
}

const newDocumentPage = DocumentPage as unknown as new (
  document: Document,
  page: PageOut,
) => DocumentPage;

/** what changed since a version: the items changed, as they are now, and those gone */
export interface Changes {
  /** every item made or changed, one whose place moved with a folder included */
  changed: Entry[];
  /** the id of every item gone */
  removed: string[];
  /** the version these changes bring the library to */
  version: LibraryVersion;
}

/** an item file whose local edits were not sent, kept until discarded */
export class Conflict {
  readonly #library: Library;
  /** the file and why */
  readonly file: FileConflict;

  private constructor(library: Library, file: FileConflict) {
    this.#library = library;
    this.file = file;
  }

  /** the bytes of the file the local edits make */
  async bytes(): Promise<Uint8Array> {
    const { id, file, page, hash } = this.file;
    return this.#library.inner.conflictBytes(id, file, page, hash);
  }

  /** discard the local copy, returning whether it was still kept */
  discard(): boolean {
    const { id, file, page, hash } = this.file;
    return this.#library.inner.discardConflict(id, file, page, hash);
  }
}

const newConflict = Conflict as unknown as new (
  library: Library,
  file: FileConflict,
) => Conflict;

/**
 * every item of an account, kept where the platform's stores keep it, so it
 * reads and edits offline and sends the edits on a sync
 *
 * {@link Library.load | `load`} shares a client with the library. Its items are handed out as {@link Document},
 * {@link Folder} and {@link LibraryTemplate} handles, from {@link Library.root | `root`},
 * {@link Library.document | `document`} and the like; an edit applies at
 * once and is queued, and a {@link Library.sync | `sync`} merges the queue
 * with the account and sends it. Save with {@link Library.save | `save`};
 * the next load rebuilds the library from it.
 *
 * @example
 * ```ts
 * using library = await Library.load(client);
 * await library.sync();
 * const reading = library.root().createFolder("reading");
 * await library.save();
 * await library.sync();
 * ```
 */
export class Library implements Disposable {
  #inner: wasm.Library | undefined;
  readonly #client: Client;
  #stamp = 0;
  #number = -1n;
  #items = new Map<string, ItemView>();
  #children: Map<string, ItemView[]> | undefined;
  readonly #waits = new Map<wasm.Cancel, Promise<unknown>>();

  private constructor(inner: wasm.Library, client: Client) {
    this.#inner = inner;
    this.#client = client;
  }

  /** @internal */
  get inner(): wasm.Library {
    if (this.#inner === undefined) {
      throw new SignedOutError("the library was let go of");
    } else {
      return this.#inner;
    }
  }

  /**
   * rebuild the library `client`'s platform saved, sharing the client, which
   * keeps working on its own
   */
  static async load(
    client: Client,
    { fetchPages = true }: LibraryOptions = {},
  ): Promise<Library> {
    return Library.#loaded(wasm.Library.load(client.inner, fetchPages), client);
  }

  static async #loaded(
    loading: Promise<wasm.Library>,
    client: Client,
  ): Promise<Library> {
    try {
      return new Library(await loading, client);
    } catch (thrown) {
      if (thrown instanceof LoadError) {
        const { failed } = thrown as { failed?: wasm.LoadFailed };
        if (failed !== undefined) {
          delete (thrown as { failed?: wasm.LoadFailed }).failed;
          Object.defineProperty(thrown, "startFresh", {
            value: ({ fetchPages = true }: LibraryOptions = {}) =>
              Library.#loaded(failed.startFresh(fetchPages), client),
          });
        }
      }
      throw thrown;
    }
  }

  /**
   * empty the platform's store and saved state, as
   * {@link Library.signOut | `signOut`} does, with no library loaded, as for
   * one that would not load; a client of the platform stays signed in
   */
  static async erase(platform: Platform): Promise<void> {
    await wasm.Library.erase(platform);
  }

  /** the client the library shares */
  get client(): Client {
    return this.#client;
  }

  /** bring the items held here up to the library's version */
  #refresh(): void {
    const changes =
      this.#number < 0n
        ? undefined
        : this.inner.changesSince(this.#stamp, this.#number);
    const tree = readTree(changes ?? this.inner.tree());
    if (tree.whole) {
      this.#items = new Map(tree.items.map((item) => [item.id, item]));
      this.#children = undefined;
    } else if (tree.items.length > 0 || tree.removed.length > 0) {
      for (const item of tree.items) {
        this.#items.set(item.id, item);
      }
      for (const id of tree.removed) {
        this.#items.delete(id);
      }
      this.#children = undefined;
    }
    this.#stamp = tree.stamp;
    this.#number = tree.number;
  }

  #entry(view: ItemView): Entry {
    if (view.isFolder) {
      return new newFolder(this, view);
    } else if (view.isTemplate) {
      return new newLibraryTemplate(this, view);
    } else {
      return new newDocument(this, view);
    }
  }

  /** @internal */
  held(id: string): Entry {
    this.#refresh();
    const view = this.#items.get(id);
    if (view === undefined) {
      throw Object.assign(new NotHeldError(`the library has no item ${id}`), {
        id,
      });
    }
    return this.#entry(view);
  }

  /** @internal */
  heldAs<T extends Entry>(id: string, kind: { prototype: T }): T {
    const entry = this.held(id);
    if (Object.getPrototypeOf(entry) !== kind.prototype) {
      throw new TypeError(`item ${id} changed kind`);
    }
    return entry as T;
  }

  /** @internal */
  placeOf(destination: Place): [string, string | undefined] {
    if (destination instanceof Root) {
      return ["root", undefined];
    } else if (destination instanceof Trash) {
      return ["trash", undefined];
    } else if (destination.library === this) {
      return ["folder", destination.id];
    } else {
      throw new TypeError("the folder is of another library");
    }
  }

  #byParent(): Map<string, ItemView[]> {
    if (this.#children === undefined) {
      const children = new Map<string, ItemView[]>();
      const sorted = [...this.#items.values()].sort((left, right) =>
        left.id < right.id ? -1 : 1,
      );
      for (const view of sorted) {
        const key =
          view.parentKind === 0
            ? "root"
            : view.parentKind === 1
              ? "trash"
              : view.parentId;
        let list = children.get(key);
        if (list === undefined) {
          list = [];
          children.set(key, list);
        }
        list.push(view);
      }
      this.#children = children;
    }
    return this.#children;
  }

  /** @internal */
  childrenOf(place: string, id: string | undefined): Entry[] {
    this.#refresh();
    const key = place === "folder" ? (id ?? "") : place;
    return (this.#byParent().get(key) ?? []).map((view) => this.#entry(view));
  }

  /** @internal */
  strayTops(): Entry[] {
    return (this.inner.stray() as string[]).map((id) => this.held(id));
  }

  /** the top level of the library */
  root(): Root {
    return new newRoot(this);
  }

  /** the trash */
  trash(): Trash {
    return new newTrash(this);
  }

  /** the items under neither the root nor the trash */
  stray(): Stray {
    return new newStray(this);
  }

  /** the document `id`, if the library holds one */
  document(id: string): Document | undefined {
    const entry = this.entry(id);
    return entry instanceof Document ? entry : undefined;
  }

  /** the folder `id`, if the library holds one */
  folder(id: string): Folder | undefined {
    const entry = this.entry(id);
    return entry instanceof Folder ? entry : undefined;
  }

  /** the template `id`, if the library holds one */
  template(id: string): LibraryTemplate | undefined {
    const entry = this.entry(id);
    return entry instanceof LibraryTemplate ? entry : undefined;
  }

  /** the item `id`, if the library holds one */
  entry(id: string): Entry | undefined {
    this.#refresh();
    const view = this.#items.get(id);
    return view === undefined ? undefined : this.#entry(view);
  }

  /**
   * every item as it is now, with the edits not yet sent, in id order;
   * {@link Library.version | `version`} read in the same turn is the version
   * they are at
   */
  entries(): Entry[] {
    this.#refresh();
    return [...this.#byParent().values()]
      .flat()
      .sort((left, right) => (left.id < right.id ? -1 : 1))
      .map((view) => this.#entry(view));
  }

  /** the library's current version */
  version(): LibraryVersion {
    const [stamp, number] = this.inner.version() as [number, bigint];
    return new newLibraryVersion(stamp, number);
  }

  /**
   * the changes after `version`, or `undefined` if the library no longer
   * remembers it or it is another library's; read
   * {@link Library.entries | `entries`} again then
   */
  changesSince(version: LibraryVersion): Changes | undefined {
    const bytes = this.inner.changesSince(version.stamp, version.number);
    if (bytes === undefined) {
      return undefined;
    } else {
      const tree = readTree(bytes);
      return {
        changed: tree.items.map((view) => this.#entry(view)),
        removed: tree.removed,
        version: new newLibraryVersion(tree.stamp, tree.number),
      };
    }
  }

  /**
   * each new version, as the library moves past the one before, starting
   * after `since`, the current version by default; ends when `signal` aborts
   * or the library is let go of
   */
  async *changes(
    signal?: AbortSignal,
    since: LibraryVersion = this.version(),
  ): AsyncGenerator<LibraryVersion, void> {
    while (signal?.aborted !== true && this.#inner !== undefined) {
      const cancel = new wasm.Cancel();
      const abort = () => {
        cancel.cancel();
      };
      signal?.addEventListener("abort", abort);
      try {
        const waiting = this.inner.waitForChange(
          since.stamp,
          since.number,
          cancel,
        );
        this.#waits.set(cancel, waiting);
        const next = (await waiting) as [number, bigint] | null;
        if (next === null) {
          return;
        } else {
          since = new newLibraryVersion(...next);
          yield since;
        }
      } finally {
        signal?.removeEventListener("abort", abort);
        this.#waits.delete(cancel);
        cancel.free();
      }
    }
  }

  /** the item files whose local edits were not sent, kept to read and discard */
  conflicts(): Conflict[] {
    return (this.inner.conflicts() as FileConflict[]).map(
      (file) => new newConflict(this, file),
    );
  }

  /** save what changed since the last save to the platform's state store */
  async save(): Promise<void> {
    return this.inner.save();
  }

  /** fetch the account, merge the queued edits with it and send them in one write */
  async sync({
    joinRunning = true,
    onProgress,
  }: SyncOptions = {}): Promise<SyncOutcome> {
    return outcome(await this.inner.sync(joinRunning, onProgress));
  }

  /**
   * sync until every edit made before the call is in the account, or
   * `timeoutMs` pass, which throws a `TimedOutError`; `Infinity` waits without
   * a limit
   *
   * @throws TypeError if `timeoutMs` is not a number, and RangeError if it is
   * `NaN` or below 0
   */
  async syncUntilSent(
    timeoutMs: number,
    { onProgress }: Pick<SyncOptions, "onProgress"> = {},
  ): Promise<SyncOutcome> {
    const timeout = duration(timeoutMs, "a timeout");
    return outcome(await this.inner.syncUntilSent(timeout, onProgress));
  }

  /** what the library's syncs are doing now */
  status(): SyncStatus {
    const status = this.inner.status() as Omit<
      SyncStatus,
      "lastFailure" | "running"
    > & {
      lastFailure?: Omit<SyncFailure, "at" | "transient"> & { at: number };
    };
    const { lastFailure, ...rest } = status;
    const running = rest.active > 0;
    return lastFailure === undefined
      ? { ...rest, running }
      : {
          ...rest,
          running,
          lastFailure: {
            ...lastFailure,
            at: new Date(lastFailure.at),
            transient:
              lastFailure.kind === "offline" ||
              lastFailure.kind === "transient",
          },
        };
  }

  /** when a fetch last finished, if one has */
  lastSyncedAt(): Date | undefined {
    const millis = this.inner.lastSyncedAt();
    return millis === undefined ? undefined : new Date(millis);
  }

  /** the number of local edits waiting to be sent */
  unsent(): number {
    return this.inner.unsent();
  }

  /** the last roots replaced by writes that purged something, oldest first */
  rootHistory(): RootBackup[] {
    return (this.inner.rootHistory() as RawBackup[]).map(backup);
  }

  /**
   * what `template` draws on a page of `size`: a paper of the tablet's as
   * rmapi's version of it, and a template item as its definition with the
   * edits not yet sent
   *
   * @throws a `NotHeldError` for a template item the library does not hold,
   * and an `OnTabletError` for a template `"onTablet"`, which rmapi has no
   * version of
   */
  async templateDrawing(
    template: PageTemplate,
    size: PageSize,
  ): Promise<TemplateDrawing> {
    const bytes: Uint8Array = await this.inner.templateDrawing(
      template,
      size.width,
      size.height,
      size.pageHeight,
    );
    return readDrawing(bytes);
  }

  /** every tag name on a document, folder or page outside the trash */
  async tags(): Promise<string[]> {
    return this.inner.tags();
  }

  /** delete blobs in the store that no listed item, queued edit or open page refers to */
  async pruneStore(): Promise<void> {
    return this.inner.pruneStore();
  }

  /**
   * empty the store, the cache and the saved state, and drop the library with
   * its queued edits, ending each `changes()` loop first; a
   * `LibraryInUseError` while an open page holds it or another call on it runs
   *
   * The client forgets its session and device token, so every later call
   * through it, a file read through it or a batch fails unsent with an
   * `UnauthorizedError`, though a push with no edits still succeeds, and an
   * open `Notifications` of it ends with that error.
   */
  async signOut(): Promise<void> {
    const inner = this.inner;
    const waits = [...this.#waits];
    for (const [cancel] of waits) {
      cancel.cancel();
    }
    await Promise.allSettled(waits.map(([, waiting]) => waiting));
    try {
      await inner.signOut();
    } catch (thrown) {
      if (!(thrown instanceof LibraryInUseError)) {
        this.#release();
      }
      throw thrown;
    }
    this.#release();
  }

  /** let go of the library without saving */
  [Symbol.dispose](): void {
    this.#release();
  }

  #release(): void {
    for (const cancel of this.#waits.keys()) {
      cancel.cancel();
    }
    this.#inner?.free();
    this.#inner = undefined;
  }
}
