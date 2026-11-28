/**
 * an item's files as the core reads them: getters for what the file holds,
 * and setters that record each edit with the time it was made, so a newer
 * copy of the file can take them with `merge`
 */

import { ANY_INTEGER, integer, millis, optionalInteger } from "./check.js";
import type { BodyKind } from "./client.js";
import { PutRunningError } from "./errors.js";
import type { ItemKind } from "./refs.js";
import {
  type PageSize,
  type Paper,
  readDrawing,
  type TemplateDrawing,
} from "./template.js";
import { wasm } from "./wasm.js";

/** a JSON value, as a file's keys the core does not read hold one */
export type Json =
  | null
  | boolean
  | number
  | string
  | Json[]
  | { [key: string]: Json };

/**
 * how a page is laid out; a file may hold a value the core has no name for,
 * which is kept as the file spells it
 */
export type Orientation = "portrait" | "landscape" | (string & {});

/**
 * how text is aligned, `""` for the device's own; a file may hold a value the
 * core has no name for, which is kept as the file spells it
 */
export type TextAlignment = "" | "justify" | "left" | (string & {});

/**
 * the adaptive contrast filter; a file may hold a value the core has no name
 * for, which is kept as the file spells it
 */
export type BackgroundFilter = "off" | "fullpage" | (string & {});

/**
 * how a document is scaled to the screen; a file may hold a mode the core has
 * no name for, which is kept as the file spells it
 */
export type Zoom =
  | "bestFit"
  | "fitToHeight"
  | "fitToWidth"
  | CustomZoom
  | (string & {});

/** a view of a document placed by hand */
export interface CustomZoom {
  /** the scale */
  scale: number;
  /** the center's x */
  centerX: number;
  /** the center's y */
  centerY: number;
  /** the page width it was placed at */
  pageWidth: number;
  /** the page height it was placed at */
  pageHeight: number;
  /** the orientation it was placed in */
  orientation: Orientation;
}

/** a tag of one page */
export interface PageTag {
  /** the tag */
  name: string;
  /** the page's id */
  pageId: string;
  /** when it was tagged */
  timestamp: Date;
}

type RawPageTag = Omit<PageTag, "timestamp"> & { timestamp: number };

/** a tag of a document or folder */
export interface Tag {
  /** the tag */
  name: string;
  /** when it was tagged, unless older firmware wrote it bare */
  timestamp?: Date;
}

function readTags(
  raw: (string | { name: string; timestamp: number })[] | null | undefined,
): Tag[] {
  return (raw ?? []).map((tag) =>
    typeof tag === "string"
      ? { name: tag }
      : { name: tag.name, timestamp: new Date(tag.timestamp) },
  );
}

/** when a value of a page list was written */
export interface CrdtStamp {
  /** the number the document's author table gives the writer */
  author: bigint;
  /** the writer's count of its writes to the document */
  counter: bigint;
}

// the core keeps a stamp's spelling, which may have a leading `+` or zeros
const stampPattern = /^\+?(\d+):\+?(\d+)$/;

function readStamp(raw: Json | undefined): CrdtStamp {
  const match = typeof raw === "string" ? stampPattern.exec(raw) : null;
  if (match === null) {
    throw new TypeError(
      `a timestamp is two numbers, as "1:2", not ${JSON.stringify(raw)}`,
    );
  } else {
    const [, author = "", counter = ""] = match;
    return { author: BigInt(author), counter: BigInt(counter) };
  }
}

/** a value of a page list and when it was written */
export interface Timestamped<T> {
  /** when the value was written */
  timestamp: CrdtStamp;
  /** the value */
  value: T;
  /** every other key */
  extra: Record<string, Json>;
}

/** one page of a {@link PageList} */
export interface PageEntry {
  /** the page's id */
  id: string;
  /** the key pages are ordered by, such as `"ba"` */
  idx: Timestamped<string>;
  /** the page of the document's file this page shows, from zero */
  redir?: Timestamped<number>;
  /** the page's template name, such as `"P Lines small"` */
  template?: Timestamped<string>;
  /** when the page was last scrolled, as an ISO timestamp */
  scrollTime?: Timestamped<string>;
  /**
   * the bottom of the view when the page was last left, the screen height if never
   * scrolled; not the page height, which a page's `contentBounds` gives
   */
  verticalScroll?: Timestamped<number>;
  /** set on a page the device treats as deleted */
  deleted?: Timestamped<number>;
  /** when the page last changed, as the text of a number of epoch milliseconds */
  modified?: string;
  /** every other key */
  extra: Record<string, Json>;
}

/** a row of a {@link PageList}'s author table */
export interface AuthorEntry {
  /** the author's uuid, as the file has it */
  uuid: string;
  /** the author's number on the document's pages */
  author: number;
  /** every other key */
  extra: Record<string, Json>;
}

/** a document's page list, `cPages`, as current firmware writes it */
export interface PageList {
  /** the id of the page last opened */
  lastOpened: Timestamped<string>;
  /** a number the device writes, -1 in every file seen */
  original: Timestamped<number>;
  /** the pages, in the order of their `idx`, with deleted ones */
  pages: PageEntry[];
  /** the uuid and number of each author */
  authors?: AuthorEntry[];
  /** every other key */
  extra: Record<string, Json>;
}

/** a view's 3x3 transform matrix, each cell if written */
export interface Transform {
  /** row 1, column 1 */
  m11?: number;
  /** row 1, column 2 */
  m12?: number;
  /** row 1, column 3 */
  m13?: number;
  /** row 2, column 1 */
  m21?: number;
  /** row 2, column 2 */
  m22?: number;
  /** row 2, column 3 */
  m23?: number;
  /** row 3, column 1 */
  m31?: number;
  /** row 3, column 2 */
  m32?: number;
  /** row 3, column 3 */
  m33?: number;
  /** every other key */
  extra: Record<string, Json>;
}

/** what the tablet records about typing */
export interface KeyboardMetadata {
  /** the count the device recorded */
  count: number;
  /** the time the device recorded */
  timestamp: number;
  /** every other key */
  extra: Record<string, Json>;
}

type JsonObject = { [key: string]: Json };

function split<Key extends string>(
  object: JsonObject,
  keys: readonly Key[],
): [Partial<Record<Key, Json>>, Record<string, Json>] {
  const named: Partial<Record<Key, Json>> = {};
  const extra: Record<string, Json> = {};
  for (const [key, value] of Object.entries(object)) {
    if ((keys as readonly string[]).includes(key)) {
      named[key as Key] = value;
    } else {
      extra[key] = value;
    }
  }
  return [named, extra];
}

function readTimestamped<T>(raw: Json | undefined): Timestamped<T> | undefined {
  if (raw === undefined || raw === null || typeof raw !== "object") {
    return undefined;
  } else {
    const [{ timestamp, value }, extra] = split(raw as JsonObject, [
      "timestamp",
      "value",
    ]);
    return {
      timestamp: readStamp(timestamp),
      value: value as T,
      extra,
    };
  }
}

const pageKeys = [
  "id",
  "idx",
  "redir",
  "template",
  "scrollTime",
  "verticalScroll",
  "deleted",
  "modifed",
] as const;

function readPageEntry(raw: JsonObject): PageEntry {
  const [named, extra] = split(raw, pageKeys);
  const entry: PageEntry = {
    id: named.id as string,
    idx: readTimestamped<string>(named.idx) as Timestamped<string>,
    extra,
  };
  const optional = {
    redir: readTimestamped<number>(named.redir),
    template: readTimestamped<string>(named.template),
    scrollTime: readTimestamped<string>(named.scrollTime),
    verticalScroll: readTimestamped<number>(named.verticalScroll),
    deleted: readTimestamped<number>(named.deleted),
    modified: named.modifed as string | undefined,
  };
  for (const [key, value] of Object.entries(optional)) {
    if (value !== undefined) {
      Object.assign(entry, { [key]: value });
    }
  }
  return entry;
}

function readPageList(raw: JsonObject): PageList {
  const [named, extra] = split(raw, [
    "lastOpened",
    "original",
    "pages",
    "uuids",
  ]);
  const list: PageList = {
    lastOpened: readTimestamped<string>(
      named.lastOpened,
    ) as Timestamped<string>,
    original: readTimestamped<number>(named.original) as Timestamped<number>,
    pages: (named.pages as JsonObject[]).map(readPageEntry),
    extra,
  };
  if (Array.isArray(named.uuids)) {
    list.authors = (named.uuids as JsonObject[]).map((row) => {
      const [{ first, second }, rest] = split(row, ["first", "second"]);
      return { uuid: first as string, author: second as number, extra: rest };
    });
  }
  return list;
}

function writeStamp({ author, counter }: CrdtStamp): string {
  return `${author}:${counter}`;
}

function writeTimestamped({
  timestamp,
  value,
  extra,
}: Timestamped<unknown>): JsonObject {
  return { ...extra, timestamp: writeStamp(timestamp), value: value as Json };
}

function writePageEntry({
  id,
  idx,
  modified,
  extra,
  ...registers
}: PageEntry): JsonObject {
  const raw: JsonObject = { ...extra, id, idx: writeTimestamped(idx) };
  for (const [key, register] of Object.entries(registers)) {
    if (register !== undefined) {
      raw[key] = writeTimestamped(register);
    }
  }
  // the file's own spelling
  return modified === undefined ? raw : { ...raw, modifed: modified };
}

function writePageList({
  lastOpened,
  original,
  pages,
  authors,
  extra,
}: PageList): JsonObject {
  const raw: JsonObject = {
    ...extra,
    lastOpened: writeTimestamped(lastOpened),
    original: writeTimestamped(original),
    pages: pages.map(writePageEntry),
  };
  if (authors === undefined) {
    return raw;
  } else {
    const uuids = authors.map(({ uuid, author, extra: rest }) => ({
      ...rest,
      first: uuid,
      second: author,
    }));
    return { ...raw, uuids };
  }
}

function writeTags(tags: Tag[]): Json {
  if (
    tags.length > 0 &&
    tags.every(({ timestamp }) => timestamp === undefined)
  ) {
    return tags.map(({ name }) => name);
  } else {
    return tags.map(({ name, timestamp }) => ({
      name,
      timestamp:
        timestamp === undefined ? 0 : millis(timestamp, "a tag's time"),
    }));
  }
}

function writeWithExtra({
  extra,
  ...named
}: {
  extra: Record<string, Json>;
}): JsonObject {
  return { ...extra, ...(named as JsonObject) };
}

function readWithExtra<T>(
  raw: JsonObject,
  keys: readonly (keyof T & string)[],
): T {
  const [named, extra] = split(raw, keys);
  return { ...named, extra } as T;
}

/**
 * the fields of a `.metadata` a listing holds, read without the core
 */
export type MetadataView = Pick<
  wasm.Metadata,
  | "name"
  | "parent"
  | "starred"
  | "kind"
  | "lastModified"
  | "createdTime"
  | "lastOpened"
  | "lastOpenedPage"
  | "deleted"
  | "metadataModified"
  | "modified"
  | "synced"
  | "isNew"
  | "source"
  | "version"
>;

type JsonInner =
  | wasm.Metadata
  | wasm.DocumentContent
  | wasm.FolderContent
  | wasm.TemplateContent
  | wasm.Template
  | wasm.PageMetadata
  | wasm.PageHighlights;

type RecordedInner = JsonInner | wasm.PageData;

const decoder = new TextDecoder();
const encoder = new TextEncoder();

/**
 * the bytes of a file's JSON, `value` as `toJSON` gave it or as it came back
 * through `structuredClone` or `JSON.parse`
 *
 * @throws TypeError if `value` is not a plain object
 */
function jsonBytes(value: unknown): Uint8Array {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new TypeError("a file's JSON is an object");
  }
  return encoder.encode(JSON.stringify(value));
}

function date(millis: number | undefined): Date | undefined {
  return millis === undefined ? undefined : new Date(millis);
}

function readAt(at: Date): number {
  return millis(at, "a read's time");
}

/** the methods every file shares */
abstract class RecordedFile<Inner extends RecordedInner> {
  #inner: Inner | undefined;
  #load: (() => Inner) | undefined;
  #putting = false;

  protected constructor(inner: Inner | (() => Inner)) {
    if (typeof inner === "function") {
      this.#load = inner;
    } else {
      this.#inner = inner;
    }
  }

  /** @internal */
  get inner(): Inner {
    if (this.#inner === undefined) {
      this.#inner = (this.#load as () => Inner)();
      this.#load = undefined;
    }
    return this.#inner;
  }

  /** @internal */
  set inner(inner: Inner) {
    this.#inner = inner;
    this.#load = undefined;
  }

  /** @internal */
  protected get loaded(): boolean {
    return this.#inner !== undefined;
  }

  /** the core's file, to edit; a `PutRunningError` while a put holds it */
  protected get editable(): Inner {
    if (this.#putting) {
      throw new PutRunningError(
        "a put of this file is running; edit it once the put returns",
      );
    }
    return this.inner;
  }

  /**
   * run `put` on the core's file, refusing edits and other puts until it
   * settles
   *
   * @internal
   */
  async putting<T>(put: (inner: Inner) => Promise<T>): Promise<T> {
    const inner = this.editable;
    this.#putting = true;
    try {
      return await put(inner);
    } finally {
      this.#putting = false;
    }
  }

  /**
   * lend the core's file to `files` for a push or pull, refusing edits and
   * puts until it is taken back
   *
   * @internal
   */
  lendTo(files: wasm.HeldFiles): void {
    this.editable.lend(files);
    this.#putting = true;
  }

  /**
   * note the core's file in `keys`, for a batch
   *
   * @internal
   */
  addKey(keys: wasm.BatchKeys): void {
    this.editable.addKey(keys);
  }

  /**
   * take back the core's file lent to `files` at `index`
   *
   * @internal
   */
  takeBack(files: wasm.HeldFiles, index: number): void {
    try {
      this.inner.takeBack(files, index);
    } finally {
      this.#putting = false;
    }
  }

  /**
   * the core's file, which this no longer holds
   *
   * @internal
   */
  detach(): Inner {
    const inner = this.editable;
    this.#inner = undefined;
    this.#load = () => {
      throw new TypeError("the file was let go of with `intoInner`");
    };
    return inner;
  }

  /** whether an edit changes the file from the version as read */
  get hasEdits(): boolean {
    return this.inner.hasEdits();
  }

  /** the file with its edits made, as the account holds it */
  toBytes(): Uint8Array {
    return this.inner.toBytes();
  }
}

/** the methods every JSON file shares */
abstract class JsonFile<Inner extends JsonInner> extends RecordedFile<Inner> {
  /** the file with its edits made, as JSON */
  toJSON(): Record<string, Json> {
    return JSON.parse(decoder.decode(this.inner.toBytes()));
  }

  /** every key the core does not read */
  extra(): Record<string, Json> {
    return this.inner.extra();
  }

  /**
   * set a key of the file: a key the core reads sets its field, and any other
   * is kept in `extra`
   *
   * @remarks
   * Warning: a key the core reads is written as given, past the rules its own
   * setter keeps, so it can leave the file at odds with itself, such as a
   * `pageCount` that does not count the pages listed. Prefer the field's own
   * setter, such as {@link DocumentContent.setPages | `setPages`} for the page
   * keys.
   *
   * @throws {@link ValidationError} if `value` is not a value of the field
   * `key` names; the file is left as it was
   */
  setExtra(key: string, value: Json): this {
    this.editable.setExtra(key, value);
    return this;
  }

  /**
   * remove a key of the file: a key the core reads clears its field, or sets
   * it to what a file without the key reads it as
   *
   * @remarks
   * Warning: as for `setExtra`, this can leave the file at odds with itself.
   * Prefer the field's own setter.
   *
   * @throws {@link ValidationError} if `key` names a field the file must
   * have; the file is left as it was
   */
  removeExtra(key: string): this {
    this.editable.removeExtra(key);
    return this;
  }
}

/**
 * an item's `.metadata`: its name, folder, star and times
 *
 * An edit is recorded with when it was made; {@link Metadata.merge | `merge`}
 * makes them on a newer copy read after another device's edits, and a
 * `ClientMetadata`'s `push` or the client's `putMetadata` writes them.
 */
export class Metadata extends JsonFile<wasm.Metadata> {
  readonly #view: MetadataView | undefined;

  protected constructor(
    inner: wasm.Metadata | (() => wasm.Metadata),
    view?: MetadataView,
  ) {
    super(inner);
    this.#view = view;
  }

  get #fields(): MetadataView {
    return this.#view === undefined || this.loaded ? this.inner : this.#view;
  }

  /** the name shown */
  get name(): string {
    return this.#fields.name;
  }

  /** `""` for the root, `"trash"`, or the id of the folder it is in */
  get parent(): string {
    return this.#fields.parent;
  }

  /** whether it is starred */
  get starred(): boolean {
    return this.#fields.starred;
  }

  /** what kind of item it is */
  get kind(): ItemKind {
    return this.#fields.kind as ItemKind;
  }

  /** when it last changed */
  get lastModified(): Date {
    return new Date(this.#fields.lastModified);
  }

  /** when it was made */
  get createdTime(): Date | undefined {
    return date(this.#fields.createdTime);
  }

  /** when it was last opened */
  get lastOpened(): Date | undefined {
    return date(this.#fields.lastOpened);
  }

  /** the page it was last open at, from zero */
  get lastOpenedPage(): number | undefined {
    return this.#fields.lastOpenedPage;
  }

  /** the `deleted` flag */
  get deleted(): boolean | undefined {
    return this.#fields.deleted;
  }

  /** the `metadatamodified` flag */
  get metadataModified(): boolean | undefined {
    return this.#fields.metadataModified;
  }

  /** the `modified` flag */
  get modified(): boolean | undefined {
    return this.#fields.modified;
  }

  /** the `synced` flag */
  get synced(): boolean | undefined {
    return this.#fields.synced;
  }

  /** the `new` flag */
  get isNew(): boolean | undefined {
    return this.#fields.isNew;
  }

  /** where it came from */
  get source(): string | undefined {
    return this.#fields.source;
  }

  /** the version count */
  get version(): number | undefined {
    return this.#fields.version;
  }

  /** rename it */
  setName(name: string): this {
    this.editable.setName(name);
    return this;
  }

  /** star or unstar it */
  setStarred(starred: boolean): this {
    this.editable.setStarred(starred);
    return this;
  }

  /**
   * set when it last changed
   *
   * @throws RangeError if `time` is an invalid date or one before 1970
   */
  setLastModified(time: Date): this {
    const at = millis(time, "a modified time");
    this.editable.setLastModified(at);
    return this;
  }

  /**
   * set when it was last opened, or clear it
   *
   * @throws RangeError if `time` is an invalid date or one before 1970
   */
  setLastOpened(time: Date | undefined): this {
    const at = time === undefined ? undefined : millis(time, "an opened time");
    this.editable.setLastOpened(at);
    return this;
  }

  /**
   * set the page it was last open at, or clear it
   *
   * @throws RangeError if `page` is not an integer from 0 to 2^32 - 1
   */
  setLastOpenedPage(page: number | undefined): this {
    const checked = optionalInteger(page, "a page index");
    this.editable.setLastOpenedPage(checked);
    return this;
  }

  /** read a `.metadata` from its bytes */
  static parse(bytes: Uint8Array): Metadata {
    return new Metadata(wasm.Metadata.parse(bytes));
  }

  /**
   * read a `.metadata` from what `toJSON` gave, or a copy of it; the core
   * checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown): Metadata {
    return Metadata.parse(jsonBytes(value));
  }

  /**
   * the `.metadata` of a new item named `name` of `kind`, in `parent`: `""`
   * for the root, `"trash"` or a folder's id
   */
  static create(name: string, parent: string, kind: ItemKind): Metadata {
    return new Metadata(wasm.Metadata.create(name, parent, kind));
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the keys both changed to different values, where this side's
   * value was kept
   */
  merge(newer: Metadata): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

/** @internal */
export const newMetadata = Metadata as unknown as new (
  inner: wasm.Metadata | (() => wasm.Metadata),
  view?: MetadataView,
) => Metadata;

/** a file an item has once */
export type ItemFileType =
  | "content"
  | "metadata"
  | "pagedata"
  | "pdf"
  | "epub"
  | "template";

/** which of an item's files a name in its index is */
export type FileName =
  | {
      /** a file the item has once */
      type: ItemFileType;
    }
  | {
      /** a page's strokes, layer names, or highlights */
      type: "page" | "pageMetadata" | "highlights";
      /** the page's id */
      page: string;
    }
  | {
      /** a name of no shape above */
      type: "other";
      /** the name, whole */
      name: string;
    };

/** which of `item`'s files its index lists under `name` */
export function parseFileName(item: string, name: string): FileName {
  return wasm.parseFileName(item, name) as FileName;
}

/** the name `item`'s index lists `file` under */
export function fileNameText(item: string, file: FileName): string {
  switch (file.type) {
    case "other":
      return file.name;
    case "page":
      return pageFileName(item, file.page);
    case "pageMetadata":
      return pageMetadataFileName(item, file.page);
    case "highlights":
      return highlightsFileName(item, file.page);
    default:
      return itemFileName(item, file.type);
  }
}

const LOWER_UUID =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function lowerUuid(id: string): string {
  if (typeof id !== "string" || !LOWER_UUID.test(id)) {
    throw new TypeError(`'${id}' is not a lower-case uuid`);
  } else {
    return id;
  }
}

const SUFFIXES: Readonly<Record<ItemFileType, string>> = {
  content: ".content",
  metadata: ".metadata",
  pagedata: ".pagedata",
  pdf: ".pdf",
  epub: ".epub",
  template: ".template",
};

/**
 * the name `item`'s index lists its file of `type` under, such as
 * `<item>.content`; needs no WebAssembly
 *
 * @throws TypeError if `item` is not a lower-case uuid or `type` names no file
 */
export function itemFileName(item: string, type: ItemFileType): string {
  const suffix = Object.hasOwn(SUFFIXES, type) ? SUFFIXES[type] : undefined;
  if (suffix === undefined) {
    throw new TypeError(`${type} names no file`);
  } else {
    return `${lowerUuid(item)}${suffix}`;
  }
}

/**
 * the name of `page`'s strokes in `item`'s index, `<item>/<page>.rm`; needs
 * no WebAssembly
 *
 * @throws TypeError if either id is not a lower-case uuid
 */
export function pageFileName(item: string, page: string): string {
  return `${lowerUuid(item)}/${lowerUuid(page)}.rm`;
}

/**
 * the name of `page`'s layer names in `item`'s index,
 * `<item>/<page>-metadata.json`; needs no WebAssembly
 *
 * @throws TypeError if either id is not a lower-case uuid
 */
export function pageMetadataFileName(item: string, page: string): string {
  return `${lowerUuid(item)}/${lowerUuid(page)}-metadata.json`;
}

/**
 * the name of `page`'s highlights in `item`'s index,
 * `<item>.highlights/<page>.json`; needs no WebAssembly
 *
 * @throws TypeError if either id is not a lower-case uuid
 */
export function highlightsFileName(item: string, page: string): string {
  return `${lowerUuid(item)}.highlights/${lowerUuid(page)}.json`;
}

/** the kind of document: a pdf, an epub or a notebook */
export type DocumentKind = "pdf" | "epub" | "notebook";

/** where a page goes in the page order */
export type PagePlace =
  | "start"
  | "end"
  | {
      /** the page's id */
      after: string;
    };

/**
 * a document's `.content`: its pages, tags and how it is shown
 *
 * Its edits are recorded like {@link Metadata}'s.
 */
export class DocumentContent extends JsonFile<wasm.DocumentContent> {
  /** the kind of document */
  get fileType(): DocumentKind {
    return this.inner.fileType as DocumentKind;
  }

  /**
   * the page the thumbnail comes from, from zero, or `"lastVisited"`; or
   * `undefined` for a number that names no page
   */
  get cover(): number | "lastVisited" | undefined {
    return this.inner.cover as number | "lastVisited" | undefined;
  }

  /** the font, empty for the device's own */
  get fontName(): string {
    return this.inner.fontName;
  }

  /** the line height, or `undefined` for the device's own */
  get lineHeight(): number | undefined {
    return this.inner.lineHeight;
  }

  /** the margins, in pixels */
  get margins(): number | undefined {
    return this.inner.margins;
  }

  /** how the pages are laid out */
  get orientation(): Orientation {
    return this.inner.orientation as Orientation;
  }

  /** how text is aligned */
  get textAlignment(): TextAlignment {
    return this.inner.textAlignment;
  }

  /** the font size */
  get textScale(): number {
    return this.inner.textScale;
  }

  /**
   * how it is scaled to the screen, or `undefined` if the file does not say
   * in a way the core reads, such as a mode it has no name for or a custom
   * zoom missing a value
   */
  get zoom(): Zoom | undefined {
    return this.inner.zoom() as Zoom | undefined;
  }

  /** the adaptive contrast filter, if the file says */
  get backgroundFilter(): BackgroundFilter | undefined {
    return this.inner.backgroundFilter;
  }

  /** the number of pages the file says it has */
  get pageCount(): number {
    return this.inner.pageCount;
  }

  /** the number of pages of the original pdf or epub */
  get originalPageCount(): number | undefined {
    return this.inner.originalPageCount;
  }

  /** the format version of the file */
  get formatVersion(): number | undefined {
    return this.inner.formatVersion;
  }

  /** the place in the page order of the page last open */
  get lastOpenedPage(): number | undefined {
    return this.inner.lastOpenedPage;
  }

  /** the size the file says the document has, as text */
  get sizeInBytes(): string | undefined {
    return this.inner.sizeInBytes;
  }

  /**
   * whether it is an epub the tablet never laid out, which lists no page ids
   * and has no pdf among `bodies`, so a reader gives it page ids as the
   * reMarkable Mac app does
   */
  needsPageIds(bodies: readonly BodyKind[]): boolean {
    return this.inner.needsPageIds([...bodies]);
  }

  /** the ids of the pages, in page order */
  pageOrder(): string[] {
    return this.inner.pageOrder() as string[];
  }

  /**
   * the page list, `cPages`, which has each page's template name, or
   * `undefined` for an older file without one
   */
  pageList(): PageList | undefined {
    const raw = this.inner.pageList() as JsonObject | null | undefined;
    return raw == null ? undefined : readPageList(raw);
  }

  /**
   * the `pages` list of older files, or `undefined` when absent or null
   *
   * The page edits, such as {@link DocumentContent.addPage | `addPage`}, edit
   * `cPages` when the document has it, and else this list, when it lists ids;
   * a document with neither refuses them until
   * {@link DocumentContent.setPages | `setPages`} gives it ids.
   */
  pages(): string[] | undefined {
    return this.inner.pages();
  }

  /**
   * for each page of {@link DocumentContent.pages | `pages`}, the page of the
   * pdf or epub it shows, or `undefined` for a page added
   */
  redirectionPageMap(): (number | undefined)[] | undefined {
    return this.inner.redirectionPageMap() as
      | (number | undefined)[]
      | undefined;
  }

  /** the `dummyDocument` flag */
  get dummyDocument(): boolean | undefined {
    return this.inner.dummyDocument;
  }

  /** the view's transform matrix */
  transform(): Transform | undefined {
    const raw = this.inner.transform() as JsonObject | null | undefined;
    return raw == null
      ? undefined
      : readWithExtra<Transform>(raw, [
          "m11",
          "m12",
          "m13",
          "m21",
          "m22",
          "m23",
          "m31",
          "m32",
          "m33",
        ]);
  }

  /** what the tablet records about typing */
  keyboardMetadata(): KeyboardMetadata | undefined {
    const raw = this.inner.keyboardMetadata() as JsonObject | null | undefined;
    return raw == null
      ? undefined
      : readWithExtra<KeyboardMetadata>(raw, ["count", "timestamp"]);
  }

  /** the tag names */
  tags(): string[] {
    return this.inner.tags() as string[];
  }

  /** the tags, with when each was added */
  tagList(): Tag[] {
    return readTags(this.inner.tagList());
  }

  /** the tags of pages */
  pageTags(): PageTag[] {
    return (this.inner.pageTags() as RawPageTag[]).map(
      ({ timestamp, ...tag }) => ({ ...tag, timestamp: new Date(timestamp) }),
    );
  }

  /** the book's details: authors, title, publisher and the like */
  bookInfo(): Record<string, Json> {
    return this.inner.bookInfo();
  }

  /** the extra metadata, mostly the pens used and their settings */
  extraMetadata(): Record<string, string> {
    return this.inner.extraMetadata();
  }

  /**
   * set the page the thumbnail comes from
   *
   * @throws RangeError if `cover` is not `"lastVisited"` or an integer from 0
   * to 2^32 - 1
   */
  setCover(cover: number | "lastVisited"): this {
    const number =
      cover === "lastVisited" ? -1 : integer(cover, "a cover page");
    this.editable.setField("coverPageNumber", number);
    return this;
  }

  /** set the font, empty for the device's own */
  setFontName(name: string): this {
    this.editable.setField("fontName", name);
    return this;
  }

  /**
   * set the line height, `undefined` for the device's own
   *
   * @throws RangeError if `height` is not an integer from 0 to 2^32 - 1
   */
  setLineHeight(height: number | undefined): this {
    const checked = optionalInteger(height, "a line height");
    this.editable.setField("lineHeight", checked ?? null);
    return this;
  }

  /**
   * set the margins, in pixels
   *
   * @throws RangeError if `margins` is not an integer from 0 to 2^32 - 1
   */
  setMargins(margins: number): this {
    this.editable.setField("margins", integer(margins, "a margin"));
    return this;
  }

  /** set how the pages are laid out */
  setOrientation(orientation: Orientation): this {
    this.editable.setField("orientation", orientation);
    return this;
  }

  /** set how text is aligned */
  setTextAlignment(alignment: TextAlignment): this {
    this.editable.setField("textAlignment", alignment);
    return this;
  }

  /** set the font size */
  setTextScale(scale: number): this {
    this.editable.setField("textScale", scale);
    return this;
  }

  /** set how it is scaled to the screen */
  setZoom(zoom: Zoom): this {
    if (typeof zoom === "string") {
      this.editable.setField("zoomMode", zoom);
    } else {
      this.editable.setField("customZoom", zoom);
    }
    return this;
  }

  /** set the adaptive contrast filter */
  setBackgroundFilter(filter: BackgroundFilter): this {
    this.editable.setField("viewBackgroundFilter", filter);
    return this;
  }

  /**
   * set the kind of document
   *
   * @remarks
   * Warning: the kind must match the document's pdf or epub, or its lack of
   * one; another leaves the device reading the document as what it is not.
   */
  setFileType(kind: DocumentKind): this {
    this.editable.setFileType(kind);
    return this;
  }

  /** set the book's details: authors, title, publisher and the like */
  setBookInfo(info: Record<string, Json>): this {
    this.editable.setBookInfo(info);
    return this;
  }

  /** set the extra metadata, mostly the pens used and their settings */
  setExtraMetadata(metadata: Record<string, Json>): this {
    this.editable.setExtraMetadata(metadata);
    return this;
  }

  /**
   * set the tags, with when each was added, or remove them; tags are written
   * bare, as older firmware writes them, when none has a time, and a tag
   * without one is otherwise written as added at the epoch
   *
   * @remarks
   * Warning: a merge orders tags by when they were added, so a tag dated
   * earlier than a copy elsewhere removed it stays removed. Prefer
   * {@link DocumentContent.addTag | `addTag`} and
   * {@link DocumentContent.removeTag | `removeTag`}, which date the edit now.
   */
  setTags(tags: Tag[] | undefined): this {
    this.editable.setTags(tags === undefined ? undefined : writeTags(tags));
    return this;
  }

  /**
   * set the tags of pages, or remove them
   *
   * @remarks
   * Warning: a tag of a page the document does not list is kept but shows
   * nowhere, and a merge orders them by when they were added, as for
   * {@link DocumentContent.setTags | `setTags`}. Prefer
   * {@link DocumentContent.addPageTag | `addPageTag`} and
   * {@link DocumentContent.removePageTag | `removePageTag`}, which check the
   * page.
   */
  setPageTags(tags: PageTag[] | undefined): this {
    this.editable.setPageTags(
      tags?.map(({ timestamp, ...tag }) => ({
        ...tag,
        timestamp: millis(timestamp, "a tag's time"),
      })),
    );
    return this;
  }

  /**
   * set the format version of the file, or remove it
   *
   * @throws RangeError if `version` is not a safe integer
   */
  setFormatVersion(version: number | undefined): this {
    const checked = optionalInteger(version, "a format version", ANY_INTEGER);
    this.editable.setFormatVersion(checked);
    return this;
  }

  /**
   * set the place in the page order of the page last open, or remove it
   *
   * @remarks
   * Warning: a page past the last one listed is kept, and the device opens the
   * document at its end.
   *
   * @throws RangeError if `page` is not an integer from 0 to 2^32 - 1
   */
  setLastOpenedPage(page: number | undefined): this {
    const checked = optionalInteger(page, "a page index");
    this.editable.setLastOpenedPage(checked);
    return this;
  }

  /**
   * set `pageCount`, the number of pages, alone
   *
   * @remarks
   * Warning: a count that does not count the pages `cPages` or `pages` lists
   * leaves the file at odds with itself. A page edit such as
   * {@link DocumentContent.addPage | `addPage`} keeps the count matching, and
   * {@link DocumentContent.setPages | `setPages`} sets it with the ids.
   *
   * @throws RangeError if `count` is not a safe integer
   */
  setRawPageCount(count: number): this {
    this.editable.setRawPageCount(integer(count, "a page count", ANY_INTEGER));
    return this;
  }

  /**
   * set `originalPageCount`, the number of pages of the file the document was
   * made from, or remove it
   *
   * @remarks
   * Warning: a count the pdf or epub does not have leaves the file at odds with
   * itself. Prefer {@link DocumentContent.setPages | `setPages`}, which sets it
   * with the ids.
   *
   * @throws RangeError if `count` is not a safe integer
   */
  setOriginalPageCount(count: number | undefined): this {
    const checked = optionalInteger(count, "a page count", ANY_INTEGER);
    this.editable.setOriginalPageCount(checked);
    return this;
  }

  /**
   * set the `pages` list alone: `undefined` removes it, and `null` writes it
   * as null
   *
   * @remarks
   * Warning: this writes no `redirectionPageMap`, `pageCount` or
   * `originalPageCount`, so it can leave counts that do not match the ids, a
   * map that points past them, the same id twice, or ids beside a `cPages`
   * that the device reads instead. Prefer
   * {@link DocumentContent.setPages | `setPages`}, which writes them together
   * and refuses those.
   */
  setRawPages(pages: string[] | null | undefined): this {
    this.editable.setRawPages(pages);
    return this;
  }

  /**
   * set `redirectionPageMap` alone, or remove it: for each page of
   * {@link DocumentContent.pages | `pages`}, the page of the pdf or epub it
   * shows, or -1 for a page added
   *
   * @remarks
   * Warning: a map of another length than `pages`, or one that points past the
   * file's pages, leaves the file at odds with itself. Prefer
   * {@link DocumentContent.setPages | `setPages`} and the page edits, such as
   * {@link DocumentContent.addPage | `addPage`}, which keep it matching.
   *
   * @throws RangeError if a page of `map` is not a safe integer
   */
  setRedirectionPageMap(map: number[] | undefined): this {
    const checked = map?.map((page) =>
      integer(page, "a redirected page", ANY_INTEGER),
    );
    this.editable.setRedirectionPageMap(checked);
    return this;
  }

  /** set the size the file says the document has, as text, or remove it */
  setSizeInBytes(size: string | undefined): this {
    this.editable.setSizeInBytes(size);
    return this;
  }

  /** set the `dummyDocument` flag, or remove it */
  setDummyDocument(dummy: boolean | undefined): this {
    this.editable.setDummyDocument(dummy);
    return this;
  }

  /** set the view's transform matrix, or remove it */
  setTransform(transform: Transform | undefined): this {
    this.editable.setTransform(
      transform === undefined ? undefined : writeWithExtra(transform),
    );
    return this;
  }

  /** set what the tablet records about typing, or remove it */
  setKeyboardMetadata(metadata: KeyboardMetadata | undefined): this {
    this.editable.setKeyboardMetadata(
      metadata === undefined ? undefined : writeWithExtra(metadata),
    );
    return this;
  }

  /**
   * set the whole page list, `cPages`, or remove it
   *
   * @remarks
   * Warning: the list is written as given: timestamps that do not order after
   * the ones another copy holds lose a merge to them, an author table that
   * lacks an author of a timestamp cannot be merged, and a list beside `pages`
   * hides it from the device. A `pageCount` that no longer counts the pages
   * leaves the file at odds with itself. Prefer the page edits, such as
   * {@link DocumentContent.addPage | `addPage`}, which stamp each change.
   */
  setPageList(list: PageList | undefined): this {
    this.editable.setPageList(
      list === undefined ? undefined : writePageList(list),
    );
    return this;
  }

  /**
   * set the page ids of a document without `cPages`, as the reMarkable Mac
   * app does on opening a document the tablet never laid out
   *
   * It sets {@link DocumentContent.pages | `pages`} to `pages`,
   * {@link DocumentContent.redirectionPageMap | `redirectionPageMap`} to
   * `0..n`, and {@link DocumentContent.pageCount | `pageCount`} and
   * {@link DocumentContent.originalPageCount | `originalPageCount`} to `n`,
   * the number of ids, so each page shows the page of the file at its place.
   * The page edits, such as {@link DocumentContent.addPage | `addPage`}, can
   * then be made.
   *
   * @throws {@link ContentEditError} with reason `"hasPageList"` if the
   * document has `cPages`, or `"duplicatePage"` if `pages` lists an id twice
   */
  setPages(pages: string[]): this {
    this.editable.setPages(pages);
    return this;
  }

  /** tag the document */
  addTag(name: string): this {
    this.editable.addTag(name);
    return this;
  }

  /** untag the document */
  removeTag(name: string): this {
    this.editable.removeTag(name);
    return this;
  }

  /** tag a page */
  addPageTag(page: string, name: string): this {
    this.editable.addPageTag(page, name);
    return this;
  }

  /** untag a page */
  removePageTag(page: string, name: string): this {
    this.editable.removePageTag(page, name);
    return this;
  }

  /**
   * add a blank page, returning its id
   *
   * It edits `cPages` when the document has it, and else the
   * {@link DocumentContent.pages | `pages`} list, where the page added maps to
   * no page in {@link DocumentContent.redirectionPageMap | `redirectionPageMap`}
   * and `pageCount` grows with it.
   *
   * @throws {@link ContentEditError} with reason `"noPageList"` if the
   * document lists no page ids, until
   * {@link DocumentContent.setPages | `setPages`} gives it some
   */
  addPage(place: PagePlace): string {
    return typeof place === "string"
      ? this.editable.addPage(place)
      : this.editable.addPageAfter(place.after);
  }

  /**
   * move a page, in `cPages` when the document has it, and else in the
   * {@link DocumentContent.pages | `pages`} list, with its
   * {@link DocumentContent.redirectionPageMap | `redirectionPageMap`} entry
   */
  movePage(page: string, place: PagePlace): this {
    if (typeof place === "string") {
      this.editable.movePage(page, place);
    } else {
      this.editable.movePageAfter(page, place.after);
    }
    return this;
  }

  /**
   * delete a page: marked deleted in `cPages` when the document has it, and
   * else dropped from the {@link DocumentContent.pages | `pages`} list with
   * its {@link DocumentContent.redirectionPageMap | `redirectionPageMap`}
   * entry, `pageCount` shrinking with it
   */
  deletePage(page: string): this {
    this.editable.deletePage(page);
    return this;
  }

  /**
   * read a document's `.content` from its bytes, read from the account at `at`
   *
   * A field the file leaves out or writes as null reads as in a new
   * document's, a whole number written as `1.0` reads as that number, and a
   * file without `fileType` reads as a notebook.
   */
  static parse(bytes: Uint8Array, at: Date = new Date()): DocumentContent {
    return new DocumentContent(wasm.DocumentContent.parse(bytes, readAt(at)));
  }

  /**
   * read a document's `.content` from what `toJSON` gave, or a copy of it, as read
   * from the account at `at`; the core checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown, at: Date = new Date()): DocumentContent {
    return DocumentContent.parse(jsonBytes(value), at);
  }

  /** the `.content` of an empty document of `kind` */
  static create(kind: DocumentKind): DocumentContent {
    return new DocumentContent(wasm.DocumentContent.create(kind));
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the keys both changed to different values, as
   * {@link Metadata.merge} does
   *
   * @throws {@link ContentMergeError} if the two cannot be merged; the file
   * is left as it was
   */
  merge(newer: DocumentContent): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

/** @internal */
export const newDocumentContent = DocumentContent as unknown as new (
  inner: wasm.DocumentContent,
) => DocumentContent;

/** what of a `.content` is read, with nothing that edits it */
type Reading<T> = Omit<
  T,
  {
    [Key in keyof T]: Key extends
      | `set${string}`
      | `add${string}`
      | `remove${string}`
      | `move${string}`
      | `delete${string}`
      | "merge"
      ? Key
      : never;
  }[keyof T]
>;

/**
 * a document's `.content` to read, as a library holds it: its edits go
 * through the library's document
 */
export type DocumentContentView = Reading<DocumentContent>;

/** a folder's `.content`: its tags */
export class FolderContent extends JsonFile<wasm.FolderContent> {
  /** the tag names */
  tags(): string[] {
    return this.inner.tags() as string[];
  }

  /** the tags, with when each was added */
  tagList(): Tag[] {
    return readTags(this.inner.tagList());
  }

  /** tag the folder */
  addTag(name: string): this {
    this.editable.addTag(name);
    return this;
  }

  /** untag the folder */
  removeTag(name: string): this {
    this.editable.removeTag(name);
    return this;
  }

  /**
   * set the tags, with when each was added, or remove them, written as
   * {@link DocumentContent.setTags} writes them
   *
   * @remarks
   * Warning: a merge orders tags by when they were added, so a tag dated
   * earlier than a copy elsewhere removed it stays removed. Prefer
   * {@link FolderContent.addTag | `addTag`} and
   * {@link FolderContent.removeTag | `removeTag`}, which date the edit now.
   */
  setTags(tags: Tag[] | undefined): this {
    this.editable.setTags(tags === undefined ? undefined : writeTags(tags));
    return this;
  }

  /** read a folder's `.content` from its bytes, read from the account at `at` */
  static parse(bytes: Uint8Array, at: Date = new Date()): FolderContent {
    return new FolderContent(wasm.FolderContent.parse(bytes, readAt(at)));
  }

  /**
   * read a folder's `.content` from what `toJSON` gave, or a copy of it, as read
   * from the account at `at`; the core checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown, at: Date = new Date()): FolderContent {
    return FolderContent.parse(jsonBytes(value), at);
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the keys both changed to different values, as
   * {@link Metadata.merge} does
   *
   * @throws {@link ContentMergeError} if the two cannot be merged; the file
   * is left as it was
   */
  merge(newer: FolderContent): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

/** @internal */
export const newFolderContent = FolderContent as unknown as new (
  inner: wasm.FolderContent,
) => FolderContent;

/**
 * a folder's `.content` to read, as a library holds it: its edits go
 * through the library's folder
 */
export type FolderContentView = Reading<FolderContent>;

/** a template's `.content`, whose keys the core does not read */
export class TemplateContent extends JsonFile<wasm.TemplateContent> {
  /** read a template's `.content` from its bytes, read from the account at `at` */
  static parse(bytes: Uint8Array, at: Date = new Date()): TemplateContent {
    return new TemplateContent(wasm.TemplateContent.parse(bytes, readAt(at)));
  }

  /**
   * read a template's `.content` from what `toJSON` gave, or a copy of it, as read
   * from the account at `at`; the core checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown, at: Date = new Date()): TemplateContent {
    return TemplateContent.parse(jsonBytes(value), at);
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the keys both changed to different values, as
   * {@link Metadata.merge} does
   *
   * @throws {@link ContentMergeError} if the two cannot be merged; the file
   * is left as it was
   */
  merge(newer: TemplateContent): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

const newTemplateContent = TemplateContent as unknown as new (
  inner: wasm.TemplateContent,
) => TemplateContent;

/** a `.content` of the class of its item's kind */
export type Content = DocumentContent | FolderContent | TemplateContent;

/** reading a `.content` whose class its item's kind picks */
export const Content: {
  /** read the `.content` of an item of `kind` from its bytes, read from the account at `at` */
  parse(bytes: Uint8Array, kind: ItemKind, at?: Date): Content;
} = {
  parse(bytes: Uint8Array, kind: ItemKind, at: Date = new Date()): Content {
    switch (kind) {
      case "document":
        return DocumentContent.parse(bytes, at);
      case "folder":
        return FolderContent.parse(bytes, at);
      case "template":
        return TemplateContent.parse(bytes, at);
    }
  },
};

/** @internal */
export function wrapContent(
  inner: wasm.DocumentContent | wasm.FolderContent | wasm.TemplateContent,
): Content {
  if (inner instanceof wasm.DocumentContent) {
    return new newDocumentContent(inner);
  } else if (inner instanceof wasm.FolderContent) {
    return new newFolderContent(inner);
  } else {
    return new newTemplateContent(inner);
  }
}

/** a template's `.template`: what it draws */
export class Template extends JsonFile<wasm.Template> {
  /**
   * what it draws on a page of `size`
   *
   * Constants, groups, repeats, paths and text are worked out for the page,
   * and the marks come back in the page's pixels in the order to draw them. A
   * page starts the screen's size and grows taller as it is scrolled down, as
   * {@link PageSize.scrolled} gives it. The template's sizes, `templateWidth`,
   * `templateHeight` and `paperOriginX`, are the screen's, as the tablet works
   * them out, while its repeats fill the whole page. A page records its
   * screen's size, as `Page.paperSize`, but not how far it has grown.
   *
   * The size's `width` by `height` is the screen as the page stands: for a
   * page of a landscape notebook, one whose `.content` orientation is
   * `"landscape"`, pass `Page.paperSize` swapped, its height then its width,
   * since the tablet turns the whole notebook. The tablet lays a template out on the upright screen
   * whichever way the page stands, and whatever orientation the template gives
   * itself: `templateWidth` is the screen's shorter side. On a page wider than
   * that the drawing is moved right to the middle, by half of how much wider it
   * is, and its repeats fill the wider page.
   *
   * rmapi does not draw the marks. To draw them as the tablet does, set text
   * in [IBM Plex Sans](https://github.com/IBM/plex), bold where `bold` is set:
   * it is free under the Open Font License, and near reMarkable Sans, whose
   * widths place the text. Stroke shapes with square (projecting) caps and
   * bevel joins (`lineCap = "square"`, `lineJoin = "bevel"` on a canvas),
   * dashed by `dash`; a `strokeWidth` of 0 is the thinnest line the screen can
   * draw. Hairlines come out 0.5 pixels wide in gray `#c0c0c0`.
   *
   * @throws {@link LayoutError} if the template cannot be worked out
   *
   * @example
   * ```ts
   * const drawing = Template.builtIn("linesSmall").layout(
   *   new PageSize(1404, 1872),
   * );
   * for (const mark of drawing.marks) {
   *   if (mark.type === "shape") {
   *     // stroke mark.steps mark.strokeWidth wide in mark.stroke
   *   }
   * }
   * ```
   */
  layout(size: PageSize): TemplateDrawing {
    return readDrawing(
      this.inner.layout(size.width, size.height, size.pageHeight),
    );
  }

  /** the name shown */
  get name(): string {
    return this.inner.name;
  }

  /** who made it */
  get author(): string {
    return this.inner.author;
  }

  /** the icon, as the file holds it */
  get iconData(): string {
    return this.inner.iconData;
  }

  /** how it is laid out */
  get orientation(): Orientation {
    return this.inner.orientation as Orientation;
  }

  /** its version, as the file holds it */
  get templateVersion(): string {
    return this.inner.templateVersion;
  }

  /** the format version of the file */
  get formatVersion(): number | undefined {
    return this.inner.formatVersion;
  }

  /** the categories it is listed under */
  categories(): string[] {
    return this.inner.categories();
  }

  /** its labels */
  labels(): string[] | undefined {
    return this.inner.labels();
  }

  /** the screens it is made for, as the file holds them */
  supportedScreens(): Json[] {
    return this.inner.supportedScreens();
  }

  /** what it draws, as the file holds it */
  items(): Json[] {
    return this.inner.items();
  }

  /** the constants its items use, as the file holds them */
  constants(): Json[] {
    return this.inner.constants();
  }

  /** rename it */
  setName(name: string): this {
    this.editable.setName(name);
    return this;
  }

  /** set who made it */
  setAuthor(author: string): this {
    this.editable.setAuthor(author);
    return this;
  }

  /** set the icon */
  setIconData(icon: string): this {
    this.editable.setIconData(icon);
    return this;
  }

  /** set how it is laid out */
  setOrientation(orientation: Orientation): this {
    this.editable.setOrientation(orientation);
    return this;
  }

  /** set its version */
  setTemplateVersion(version: string): this {
    this.editable.setTemplateVersion(version);
    return this;
  }

  /**
   * set the format version of the file, or remove it
   *
   * @throws RangeError if `version` is not a safe integer
   */
  setFormatVersion(version: number | undefined): this {
    const checked = optionalInteger(version, "a format version", ANY_INTEGER);
    this.editable.setFormatVersion(checked);
    return this;
  }

  /** set the categories it is listed under */
  setCategories(categories: string[]): this {
    this.editable.setCategories(categories);
    return this;
  }

  /** set its labels, or remove them */
  setLabels(labels: string[] | undefined): this {
    this.editable.setLabels(labels);
    return this;
  }

  /** set the screens it is made for */
  setSupportedScreens(screens: Json[]): this {
    this.editable.setSupportedScreens(screens);
    return this;
  }

  /** set what it draws */
  setItems(items: Json[]): this {
    this.editable.setItems(items);
    return this;
  }

  /** set the constants its items use */
  setConstants(constants: Json[]): this {
    this.editable.setConstants(constants);
    return this;
  }

  /** read a `.template` from its bytes, read from the account at `at` */
  static parse(bytes: Uint8Array, at: Date = new Date()): Template {
    return new Template(wasm.Template.parse(bytes, readAt(at)));
  }

  /**
   * read a `.template` from what `toJSON` gave, or a copy of it, as read
   * from the account at `at`; the core checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown, at: Date = new Date()): Template {
    return Template.parse(jsonBytes(value), at);
  }

  /** a new template, with nothing drawn */
  static create(name: string, orientation: Orientation): Template {
    return new Template(wasm.Template.create(name, orientation));
  }

  /**
   * rmapi's own version of the tablet's paper `paper`, in the same format as
   * any template
   */
  static builtIn(paper: Paper): Template {
    return new Template(wasm.Template.builtIn(paper));
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the keys both changed to different values, as
   * {@link Metadata.merge} does
   */
  merge(newer: Template): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

/** @internal */
export const newTemplate = Template as unknown as new (
  inner: wasm.Template,
) => Template;

/** one layer of a page */
export interface PageLayer {
  /** the name shown */
  name: string;
  /** keys the core does not read */
  [key: string]: Json;
}

/**
 * a rectangle on the source page, from its top left, in device pixels of the
 * page fitted to the 1404×1872 screen: `min(1404 / width, 1872 / height)` per
 * PDF point
 */
export interface HighlightRect {
  /** the distance from the left edge */
  x: number;
  /** the distance from the top edge */
  y: number;
  /** the width */
  width: number;
  /** the height */
  height: number;
  /** keys the core does not read */
  [key: string]: Json;
}

/** one line of a highlighted passage */
export interface HighlightFragment {
  /** the highlighted text */
  text: string;
  /** the color code, named by `Color` */
  color: number;
  /** the character offset in the page's text */
  start: number;
  /** the number of characters */
  length: number;
  /** the rectangles it covers */
  rects: HighlightRect[];
  /** keys the core does not read */
  [key: string]: Json | HighlightRect[];
}

/**
 * a document's `.pagedata`: the template name of each page, in page order
 *
 * Its edits are recorded like {@link Metadata}'s, each page's name its own
 * field.
 */
export class PageData extends RecordedFile<wasm.PageData> {
  /**
   * a `.pagedata` naming `templates`, set as edits of a document that has
   * none; a `TypeError` if a name holds a newline
   */
  static create(templates: string[]): PageData {
    return new PageData(wasm.PageData.create(templates));
  }

  /** read a `.pagedata` from its bytes */
  static parse(bytes: Uint8Array): PageData {
    return new PageData(wasm.PageData.parse(bytes));
  }

  /** the template name of each page */
  templates(): string[] {
    return this.inner.templates();
  }

  /**
   * set the template of the page at `index`, from zero, where the index one
   * past the last page adds a page; a `TypeError` if `name` holds a newline
   *
   * @throws RangeError if `index` is not an integer more than one past the
   * last page
   */
  setTemplate(index: number, name: string): this {
    this.editable.setTemplate(integer(index, "a page index"), name);
    return this;
  }

  /** set the template of every page; a `TypeError` if a name holds a newline */
  setTemplates(templates: string[]): this {
    this.editable.setTemplates(templates);
    return this;
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the pages both changed, each by its index, as
   * {@link Metadata.merge} does
   */
  merge(newer: PageData): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

/**
 * a page's `-metadata.json`, which names its layers
 *
 * Its edits are recorded like {@link Metadata}'s, each layer its own field.
 */
export class PageMetadata extends JsonFile<wasm.PageMetadata> {
  /** the metadata of a page with `layers`, set as edits of a page that has none */
  static create(layers: PageLayer[]): PageMetadata {
    return new PageMetadata(wasm.PageMetadata.create(layers));
  }

  /** read a page's `-metadata.json` from its bytes */
  static parse(bytes: Uint8Array): PageMetadata {
    return new PageMetadata(wasm.PageMetadata.parse(bytes));
  }

  /**
   * read a page's `-metadata.json` from what `toJSON` gave, or a copy of it; the core
   * checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown): PageMetadata {
    return PageMetadata.parse(jsonBytes(value));
  }

  /** the page's layers, in the order its strokes list them */
  layers(): PageLayer[] {
    return this.inner.layers();
  }

  /**
   * set the layer at `index`, from zero, where an index past the last adds it
   *
   * @throws RangeError if `index` is not an integer from 0 to 2^32 - 1
   */
  setLayer(index: number, layer: PageLayer): this {
    this.editable.setLayer(integer(index, "a layer index"), layer);
    return this;
  }

  /** set every layer */
  setLayers(layers: PageLayer[]): this {
    this.editable.setLayers(layers);
    return this;
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the fields both changed, as {@link Metadata.merge} does
   */
  merge(newer: PageMetadata): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}

/**
 * a page's highlights of a pdf or epub
 *
 * Its edits are recorded like {@link Metadata}'s; a highlight added or removed
 * is its own edit, which a merge always keeps, so highlights made on two
 * devices both stay.
 */
export class PageHighlights extends JsonFile<wasm.PageHighlights> {
  /** a page's highlights, with none */
  static create(): PageHighlights {
    return new PageHighlights(wasm.PageHighlights.create());
  }

  /** read a page's highlights file from its bytes */
  static parse(bytes: Uint8Array): PageHighlights {
    return new PageHighlights(wasm.PageHighlights.parse(bytes));
  }

  /**
   * read a page's highlights file from what `toJSON` gave, or a copy of it; the core
   * checks every field
   *
   * @throws TypeError if `value` is not an object
   */
  static fromJSON(value: unknown): PageHighlights {
    return PageHighlights.parse(jsonBytes(value));
  }

  /** each passage, as one fragment per line */
  highlights(): HighlightFragment[][] {
    return this.inner.highlights();
  }

  /** add a passage, as its fragments */
  addHighlight(highlight: HighlightFragment[]): this {
    this.editable.addHighlight(highlight);
    return this;
  }

  /** remove a passage, given as its fragments */
  removeHighlight(highlight: HighlightFragment[]): this {
    this.editable.removeHighlight(highlight);
    return this;
  }

  /** set every passage */
  setHighlights(highlights: HighlightFragment[][]): this {
    this.editable.setHighlights(highlights);
    return this;
  }

  /**
   * put this file's edits on `newer`, a copy read since, and hold that,
   * returning the fields both changed, as {@link Metadata.merge} does
   */
  merge(newer: PageHighlights): string[] {
    return this.editable.merge(newer.inner) as string[];
  }
}
