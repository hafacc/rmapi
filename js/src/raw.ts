/**
 * the protocol under the client: the root, the indexes and the blobs
 */

import {
  type ClientOptions,
  coreOptions,
  type DeviceToken,
  platformOf,
  type SessionToken,
} from "./auth.js";
import type { BodyKind } from "./client.js";
import { cancellable, type DownloadOptions } from "./download.js";
import type { FileName, PageHighlights, PageMetadata } from "./files.js";
import type { Body, BodyHashes } from "./platform.js";
import { type DocumentRef, type FolderRef, ItemRef } from "./refs.js";
import { wasm } from "./wasm.js";

/** the index format of an account: 3, or 4 for every account written since */
export type SchemaVersion = 3 | 4;

/** the account's root: its index's hash and its generation */
export interface RootInfo {
  /** the hash of the root index */
  hash: string;
  /** the count every root write raises */
  generation: bigint;
  /** the index format the account uses */
  schemaVersion: SchemaVersion;
}

/** the root after a write */
export interface RootUpdate {
  /** the hash of the root index */
  hash: string;
  /** the generation it was written at */
  generation: bigint;
}

/** one item of the root index */
export interface RootEntry {
  /** the item's id */
  id: string;
  /** the hash of its index */
  hash: string;
  /** how many files its index lists */
  subfiles: number;
  /** what its files weigh, in bytes */
  size: bigint;
}

/** one file of an item's index */
export interface ItemFile {
  /** the item's id */
  id: string;
  /** which of the item's files it is */
  name: FileName;
  /** the hash of its bytes */
  hash: string;
  /** its size in bytes */
  size: bigint;
}

/** a line of an index that names no item and no plain file, written back as read */
export interface IndexEntry {
  /** whether it points at a nested index or at a file */
  kind: "index" | "file";
  /** the hash of what it points at */
  hash: string;
  /** the name the line gives it */
  name: string;
  /** the number of entries beneath it, or 0 for a file */
  subfiles: number;
  /** its size in bytes */
  size: bigint;
}

/** the name a blob is read and written under */
export type BlobName =
  | {
      /** the root index */
      type: "rootIndex";
    }
  | {
      /** an item's index */
      type: "itemIndex";
      /** the item's id */
      id: string;
    }
  | {
      /** one of an item's files */
      type: "file";
      /** the item's id */
      id: string;
      /** which of its files */
      name: FileName;
    };

/** whether a root write tells other devices to sync */
export type Broadcast = "notify" | "silent";

/** the files of an item a name is the only one of */
export type FileRole =
  | "content"
  | "metadata"
  | "pagedata"
  | "pdf"
  | "epub"
  | "template";

function sameName(left: FileName, right: FileName): boolean {
  return (
    left.type === right.type &&
    ("page" in left ? left.page : undefined) ===
      ("page" in right ? right.page : undefined) &&
    ("name" in left ? left.name : undefined) ===
      ("name" in right ? right.name : undefined)
  );
}

/**
 * the root index: every item of the account in the order of their ids, and
 * the lines that name no item, which are written back as they were read
 */
export class RootIndex {
  /** @internal */
  readonly inner: wasm.RootIndex;

  private constructor(inner: wasm.RootIndex) {
    this.inner = inner;
  }

  /** an index of `items` */
  static create(items: RootEntry[]): RootIndex {
    return new RootIndex(wasm.RootIndex.create(items));
  }

  /** read a root index from its bytes; a `ValidationError` if they are not one */
  static parse(bytes: Uint8Array): RootIndex {
    return new RootIndex(wasm.RootIndex.parse(bytes));
  }

  /** the items, in the order of their ids */
  items(): RootEntry[] {
    return this.inner.items();
  }

  /** the lines whose name is not an item id */
  other(): IndexEntry[] {
    return this.inner.other();
  }

  /** every item at the state the index lists it */
  refs(): ItemRef[] {
    return this.items().map(({ id, hash }) => new ItemRef(id, hash));
  }

  /** the entry of item `id`, if the index lists it */
  get(id: string): RootEntry | undefined {
    return this.inner.get(id);
  }

  /** whether the index lists `item` at that state */
  lists(item: ItemRef): boolean {
    return this.get(item.id)?.hash === item.hash;
  }

  /** list an item, and return the entry it replaces */
  insert(entry: RootEntry): RootEntry | undefined {
    return this.inner.insert(entry);
  }

  /** stop listing item `id`, and return its entry */
  remove(id: string): RootEntry | undefined {
    return this.inner.remove(id);
  }

  /** keep the items `keep` returns true for */
  retain(keep: (entry: RootEntry) => boolean): void {
    this.inner.retainIds(
      this.items()
        .filter(keep)
        .map(({ id }) => id),
    );
  }
}

/** @internal */
export const newRootIndex = RootIndex as unknown as new (
  inner: wasm.RootIndex,
) => RootIndex;

/**
 * an item's index: its files, and the lines that are not plain files, which
 * are written back as they were read
 */
export class ItemIndex {
  /** @internal */
  readonly inner: wasm.ItemIndex;

  private constructor(inner: wasm.ItemIndex) {
    this.inner = inner;
  }

  /** an index of `files` */
  static create(files: ItemFile[]): ItemIndex {
    return new ItemIndex(wasm.ItemIndex.create(files));
  }

  /** read item `id`'s index from its bytes; a `ValidationError` if they are not one */
  static parse(id: string, bytes: Uint8Array): ItemIndex {
    return new ItemIndex(wasm.ItemIndex.parse(id, bytes));
  }

  /** the files, in the order the index lists them */
  files(): ItemFile[] {
    return this.inner.files();
  }

  /** the lines that are not plain files */
  other(): IndexEntry[] {
    return this.inner.other();
  }

  /** the file of this name, if the index lists one */
  get(name: FileName): ItemFile | undefined {
    return this.files().find((file) => sameName(file.name, name));
  }

  /** the file with this role, if the index lists one */
  role(role: FileRole): ItemFile | undefined {
    return this.get({ type: role });
  }

  /** list a file, and return the file of the same name it replaces */
  insert(file: ItemFile): ItemFile | undefined {
    return this.inner.insert(file);
  }
}

const newItemIndex = ItemIndex as unknown as new (
  inner: wasm.ItemIndex,
) => ItemIndex;

/**
 * a blob hashed but not yet sent; one never uploaded leaves an index that
 * names it unreadable
 */
export class StagedBlob {
  /** @internal */
  readonly inner: wasm.StagedBlob;

  private constructor(inner: wasm.StagedBlob) {
    this.inner = inner;
  }

  /** the name it is written under */
  get name(): BlobName {
    return this.inner.name;
  }

  /** the hash it is stored under */
  get hash(): string {
    return this.inner.hash;
  }

  /** the number of bytes to send */
  get size(): bigint {
    return this.inner.size;
  }

  /** the blob as a file of its item, or `undefined` for an index */
  get itemFile(): ItemFile | undefined {
    return this.inner.itemFile;
  }
}

const newStagedBlob = StagedBlob as unknown as new (
  inner: wasm.StagedBlob,
) => StagedBlob;

/** an item's index staged, with the entry the root index lists it under */
export interface StagedIndex {
  /** the root index's entry for the item */
  entry: RootEntry;
  /** the index's blob */
  blob: StagedBlob;
}

/**
 * the protocol operations, for what the client does not do
 *
 * `Client.raw` gives one that shares the client's session and cache; one
 * made here has its own.
 */
export class RawClient {
  /** @internal */
  readonly inner: wasm.RawClient;

  /**
   * a client of `device`, made offline, that fetches a session when a
   * request first needs one and renews it as needed
   */
  constructor(device: DeviceToken, options: ClientOptions = {}) {
    this.inner = new wasm.RawClient(
      platformOf(options),
      device.toString(),
      coreOptions(options),
    );
  }

  /** @internal */
  static of(raw: wasm.RawClient): RawClient {
    const client: { inner: wasm.RawClient } = Object.create(
      RawClient.prototype,
    );
    client.inner = raw;
    return client as RawClient;
  }

  /** a client that uses `session` until the account refuses it */
  static fromSession(
    session: SessionToken,
    options: ClientOptions = {},
  ): RawClient {
    return RawClient.of(
      wasm.RawClient.fromSession(
        platformOf(options),
        session.toString(),
        coreOptions(options),
      ),
    );
  }

  /** replace the session; an `OtherDeviceError` for another device's */
  setSession(session: SessionToken): void {
    this.inner.setSession(session.toString());
  }

  /** the device each of the client's sessions names */
  get deviceId(): string {
    return this.inner.deviceId;
  }

  /** read the root */
  async root(): Promise<RootInfo> {
    return this.inner.root();
  }

  /** the root index at `hash` */
  async rootIndex(hash: string): Promise<RootIndex> {
    return new newRootIndex(await this.inner.rootIndex(hash));
  }

  /** an item's index */
  async itemIndex(item: ItemRef): Promise<ItemIndex> {
    return new newItemIndex(await this.inner.itemIndex(item.id, item.hash));
  }

  /**
   * the bytes of an item's index, for an `ItemRef`, or of one of its files,
   * checked against the hash they are stored under
   */
  async blob(of: ItemRef | ItemFile): Promise<Uint8Array> {
    if (of instanceof ItemRef) {
      return this.inner.indexBlob(of.id, of.hash);
    } else {
      return this.inner.fileBlob(of);
    }
  }

  /**
   * read a file into the platform's store, resolving to its size, reporting
   * its progress as it arrives
   */
  async download(
    file: ItemFile,
    options: DownloadOptions = {},
  ): Promise<bigint> {
    const { onProgress, signal } = options;
    return await cancellable(
      signal,
      async (cancel) =>
        (await this.inner.download(file, onProgress, cancel)) as bigint | null,
    );
  }

  /** a body's hashes, without sending it */
  async hashBody(body: Body): Promise<BodyHashes> {
    return this.inner.hashBody(body);
  }

  /**
   * send a body whose `hashes` are known as the file `name` of item `id`,
   * unless the account holds it
   */
  async sendBody(
    id: string,
    name: FileName,
    body: Body,
    hashes: BodyHashes,
  ): Promise<void> {
    await this.inner.sendBody(id, name, body, hashes);
  }

  /** those of `files` the account does not hold, in the order given */
  async missing(files: ItemFile[]): Promise<ItemFile[]> {
    return this.inner.missing(files);
  }

  /** hash `bytes` as the file `name` of item `id`, without sending them */
  stageFile(id: string, name: FileName, bytes: Uint8Array): StagedBlob {
    return new newStagedBlob(this.inner.stageFile(id, name, bytes));
  }

  /**
   * hash `text` as the file `name` of item `id`, without sending it; the
   * cache keeps text it sends
   */
  stageText(id: string, name: FileName, text: string): StagedBlob {
    return new newStagedBlob(this.inner.stageText(id, name, text));
  }

  /** stage a page's layer names as the JSON of the file `name` */
  stagePageMetadata(
    id: string,
    name: FileName,
    file: PageMetadata,
  ): StagedBlob {
    const bytes = file.toBytes();
    return this.stageText(id, name, new TextDecoder().decode(bytes));
  }

  /** stage a page's highlights as the JSON of the file `name` */
  stagePageHighlights(
    id: string,
    name: FileName,
    file: PageHighlights,
  ): StagedBlob {
    const bytes = file.toBytes();
    return this.stageText(id, name, new TextDecoder().decode(bytes));
  }

  /** stage a root index, in schema 4 */
  stageRootIndex(index: RootIndex): StagedBlob {
    return new newStagedBlob(this.inner.stageRootIndex(index.inner));
  }

  /** stage item `id`'s index in the format of `schemaVersion` */
  stageItemIndex(
    id: string,
    index: ItemIndex,
    schemaVersion: SchemaVersion,
  ): StagedIndex {
    const { entry, blob } = this.inner.stageItemIndex(
      id,
      index.inner,
      schemaVersion,
    ) as { entry: RootEntry; blob: wasm.StagedBlob };
    return { entry, blob: new newStagedBlob(blob) };
  }

  /** send one staged blob, unless the account holds it */
  async upload(staged: StagedBlob): Promise<void> {
    await this.inner.upload(staged.inner);
  }

  /** send every staged blob, at once, each distinct one once */
  async uploadMany(staged: Iterable<StagedBlob>): Promise<void> {
    await this.inner.uploadMany(Array.from(staged, (one) => one.inner.copy()));
  }

  /**
   * point the root at `hash` if it is still at `generation`; a
   * `GenerationConflictError` if another client wrote it first
   */
  async putRoot(
    hash: string,
    generation: bigint,
    broadcast: Broadcast,
  ): Promise<RootUpdate> {
    return this.inner.putRoot(hash, generation, broadcast === "notify");
  }

  /** send a pdf or epub to the upload host, which files it at the root */
  async ingest(name: string, kind: BodyKind, body: Body): Promise<DocumentRef> {
    return this.inner.ingest(name, kind, body);
  }

  /** make a folder through the upload host, at the root */
  async ingestFolder(name: string): Promise<FolderRef> {
    return this.inner.ingestFolder(name);
  }

  /** what the client caches, as text to load back */
  dumpCache(): string {
    return this.inner.dumpCache();
  }

  /** load what `dumpCache` gave, returning whether this version reads it */
  loadCache(dump: string): boolean {
    return this.inner.loadCache(dump);
  }

  /** forget everything cached */
  clearCache(): void {
    this.inner.clearCache();
  }
}
