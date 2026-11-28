/**
 * an item's file read through a client, held with the client and the item's
 * reference to push back
 */
import { integer } from "./check.js";
import {
  DocumentContent,
  FolderContent,
  Metadata,
  PageData,
  PageHighlights,
  PageMetadata,
  Template,
  TemplateContent,
} from "./files.js";
import type { ClientPage } from "./page.js";
import type { DocumentRef, FolderRef, ItemRef, TemplateRef } from "./refs.js";
import { wasm } from "./wasm.js";

/**
 * what a push does when the account's copy changed since the read: `"fail"`
 * with a `HashChangedError`, leaving every file and its reference as they
 * were, or `"merge"` the edits onto the account's copy, as the file's `merge`
 * does, and push that, up to {@link ClientOptions.maxGenerationRetries}
 * times
 */
export type OnConflict = "fail" | "merge";

/**
 * a file read through a client, which a {@link Batch} takes: a
 * `.metadata`, a `.content`, a `.template`, a page, a `.pagedata`, or a
 * page's layer names or highlights
 */
export type ClientFile =
  | ClientMetadata<ItemRef>
  | ClientDocumentContent
  | ClientFolderContent
  | ClientTemplateContent
  | ClientTemplate
  | ClientPage
  | ClientPageData
  | ClientPageMetadata
  | ClientHighlights;

/** a file whose core file a push or pull lends out */
interface Lender {
  lendTo(files: wasm.HeldFiles): void;
  takeBack(files: wasm.HeldFiles, index: number): void;
  addKey(keys: wasm.BatchKeys): void;
}

/**
 * `onConflict`, checked to be `"fail"` or `"merge"`
 *
 * @throws TypeError if it is neither
 * @internal
 */
export function checkOnConflict(onConflict: unknown): OnConflict {
  if (onConflict === "fail" || onConflict === "merge") {
    return onConflict;
  } else {
    throw new TypeError(
      `a conflict is met with "fail" or "merge", not ${String(onConflict)}`,
    );
  }
}

/** take back each of `files` lent to `lent`, in order */
function takeBackAll(lent: wasm.HeldFiles, files: readonly Lender[]): void {
  for (const [index, file] of files.entries()) {
    file.takeBack(lent, index);
  }
}

/**
 * lend the core's file of each of `files` to `run`, which pushes or pulls
 * them, and take each back as `run` left it, then throw its failure if it
 * failed, or resolve to each file's item reference as it pushed or pulled
 *
 * @internal
 */
export async function lending(
  files: readonly Lender[],
  run: (lent: wasm.HeldFiles) => Promise<wasm.HeldFiles>,
): Promise<unknown[]> {
  const lent = new wasm.HeldFiles();
  let pending: Promise<wasm.HeldFiles>;
  let count = 0;
  try {
    for (const file of files) {
      file.lendTo(lent);
      count += 1;
    }
    // the core moves the files out of `lent` only once it can no longer throw
    pending = run(lent);
  } catch (error) {
    takeBackAll(lent, files.slice(0, count));
    throw error;
  } finally {
    lent.free();
  }
  // the core's promise always resolves, holding the files and any failure
  const back = await pending;
  try {
    const items = files.map((_, index) => back.item(index));
    takeBackAll(back, files);
    const failed: unknown = back.failed;
    if (failed !== undefined) {
      throw failed;
    }
    return items;
  } finally {
    back.free();
  }
}

/**
 * push one file as `onConflict` says, resolving to its item's new reference
 *
 * @internal
 */
export async function pushOne<R>(
  file: Lender,
  onConflict: unknown,
): Promise<R> {
  const checked = checkOnConflict(onConflict);
  const [item] = await lending([file], (lent) => lent.pushOne(checked));
  return item as R;
}

/**
 * pull one file
 *
 * @internal
 */
export async function pullOne(file: Lender): Promise<void> {
  await lending([file], (lent) => lent.pullOne());
}

/**
 * files read through one client, of any items, to push or pull together
 *
 * {@link Batch.add | `add`} and {@link Batch.extend | `extend`} refuse a
 * file read through another client and a second copy of a file, when it is
 * added. {@link Batch.push | `push`} writes every file's edits in one root
 * write, all or none, and {@link Batch.pull | `pull`} merges every file's
 * edits onto the account's copy from one read of the root. A batch is pushed
 * or pulled once. A client's `pushAll` and `pullAll` are shorthand for a batch
 * of a list of files.
 *
 * @example
 * ```ts
 * const content = await client.content(document);
 * const page = content.addPage("end");
 * using blank = client.blankPage(document, page, "RM110");
 * await client.batch().add(content).add(blank).push("merge");
 * ```
 */
export class Batch {
  readonly #client: wasm.Client;
  readonly #keys: wasm.BatchKeys;
  readonly #files: ClientFile[] = [];
  #spent = false;

  private constructor(client: wasm.Client) {
    this.#client = client;
    this.#keys = client.batchKeys();
  }

  /**
   * add `file` to the batch
   *
   * @throws {@link OtherClientError} if `file` was read through another
   * client, {@link FileTwiceError} if the batch holds a copy of it, and
   * `PutRunningError` while a push or pull of it runs; the batch is then as it
   * was
   */
  add(file: ClientFile): this {
    this.#unspent();
    file.addKey(this.#keys);
    this.#files.push(file);
    return this;
  }

  /**
   * add every file of `files` to the batch
   *
   * @throws as {@link Batch.add | `add`} does, for the first file refused;
   * the batch is then as it was before the call
   */
  extend(files: Iterable<ClientFile>): this {
    const before = this.#files.length;
    try {
      for (const file of files) {
        this.add(file);
      }
    } catch (error) {
      this.#files.length = before;
      this.#keys.truncate(before);
      throw error;
    }
    return this;
  }

  /**
   * write the edits of every file in one root write, all or none
   *
   * Each file must still be the one the account lists for its item. Each item
   * written has its `.metadata` dated now, unless an edit of it in the batch
   * set its date. A page, its layer names and its highlights may be of a page
   * a `.content` in the batch adds. Once written, each file holds its item's
   * new reference and what was written. A file with no edits writes nothing
   * and is not checked: if the account's copy of it changed, it stays as it
   * was. When the account's copy of a file with edits changed, `onConflict`
   * says whether to fail, or to merge the edits onto the newer copy of each
   * such file and write them all again.
   *
   * @throws {@link NotFoundError} if the account no longer lists an item,
   * {@link HashChangedError} with the first such item if a file changed and
   * `onConflict` is `"fail"` or the merges ran out, {@link PageNotFoundError}
   * if a document does not list a page whose file was to be written, and
   * {@link ContentMergeError} or {@link MergeError} if a merge failed; a
   * failed push writes nothing and leaves every file and its reference as it
   * was. Until this settles, an edit, a push or a pull of any file throws a
   * `PutRunningError`.
   */
  async push(onConflict: OnConflict = "fail"): Promise<void> {
    const checked = checkOnConflict(onConflict);
    const files = this.#spend();
    await lending(files, (lent) => this.#client.pushAll(lent, checked));
  }

  /**
   * read the account's copy of every file from one read of the root, and
   * merge each file's edits onto it, to hold with its item's reference as the
   * account lists it now; it writes nothing
   *
   * @throws {@link NotFoundError} if the account no longer lists an item, and
   * a merge error as {@link Batch.push | `push`} does; a failed pull leaves
   * every file and its reference as it was
   */
  async pull(): Promise<void> {
    const files = this.#spend();
    await lending(files, (lent) => this.#client.pullAll(lent));
  }

  #unspent(): this {
    if (this.#spent) {
      throw new TypeError("a batch is pushed or pulled once");
    }
    return this;
  }

  #spend(): ClientFile[] {
    this.#unspent();
    this.#spent = true;
    this.#keys.free();
    return this.#files;
  }
}

/** @internal */
export const newBatch = Batch as unknown as new (client: wasm.Client) => Batch;

/**
 * an item's `.metadata` read through a {@link Client}, with the item's
 * reference, to edit and {@link ClientMetadata.push | `push`} back
 *
 * It reads and edits as a {@link Metadata} does. `push` writes the edits and
 * moves {@link ClientMetadata.item | `item`} on to what was written,
 * {@link ClientMetadata.pull | `pull`} merges the edits onto the account's
 * newer copy, and the client's `pushAll` and `pullAll` do so for many files
 * at once. {@link ClientMetadata.intoInner | `intoInner`} gives the reference
 * and the plain file back, for the client's `put` calls. Until a push or pull
 * settles, an edit of it or another push or pull throws a `PutRunningError`.
 *
 * @example
 * ```ts
 * const metadata = await client.metadata(item);
 * metadata.setStarred(true);
 * const starred = await metadata.push("merge");
 * ```
 */
export class ClientMetadata<R extends ItemRef = ItemRef> extends Metadata {
  /** the item's reference, as of the read or the last push or pull */
  get item(): R {
    return this.inner.item() as R;
  }

  /**
   * write the edits, and resolve to the item's new reference
   *
   * It writes the file and the item's `.metadata`, dated now, in one root
   * write, as long as the account's copy of the file is still the one read,
   * and then holds the new reference and what was written. A file with no
   * edits writes nothing and succeeds, whatever the account holds, and stays
   * as it was.
   *
   * @throws {@link NotFoundError} if the account no longer lists the item,
   * {@link HashChangedError} if its file changed since the read and
   * `onConflict` is `"fail"` or the merges ran out, and
   * {@link ContentMergeError} or {@link MergeError} if a merge failed; a
   * failed push leaves the file and its reference as they were
   */
  async push(onConflict: OnConflict = "fail"): Promise<R> {
    return pushOne(this, onConflict);
  }

  /**
   * read the account's copy and merge the edits onto it, as
   * {@link ClientMetadata.merge | `merge`} does, to hold with the item's
   * reference as the account lists it now; it writes nothing
   *
   * @throws {@link NotFoundError} if the account no longer lists the item,
   * and a merge error as {@link ClientMetadata.push | `push`} does; a failed
   * pull leaves the file and its reference as they were
   */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** the item's reference and the file, no longer held with the client */
  intoInner(): [R, Metadata] {
    const item = this.editable.release() as R;
    return [item, new Metadata(this.detach())];
  }
}

/** @internal */
export const newClientMetadata = ClientMetadata as unknown as new <
  R extends ItemRef,
>(
  inner: wasm.Metadata,
) => ClientMetadata<R>;

/**
 * a document's `.content` read through a {@link Client}, with its reference,
 * to edit and {@link ClientDocumentContent.push | `push`} back
 *
 * It reads and edits as a {@link DocumentContent} does, and pushes, pulls,
 * merges and gives its file back as a {@link ClientMetadata} does.
 */
export class ClientDocumentContent extends DocumentContent {
  /** the document's reference, as of the read or the last push or pull */
  get item(): DocumentRef {
    return this.inner.item() as DocumentRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<DocumentRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** the document's reference and the file, no longer held with the client */
  intoInner(): [DocumentRef, DocumentContent] {
    const item = this.editable.release() as DocumentRef;
    return [item, new DocumentContent(this.detach())];
  }

  /**
   * set an epub's page ids to `count`
   *
   * It keeps the ids the document lists in order, drops those past `count`,
   * and adds new ones after, then sets `redirectionPageMap` to `0..count`, and
   * `pageCount` and `originalPageCount` to `count`, as
   * {@link DocumentContent.setPages | `setPages`} does. The page count of an
   * epub is a layout the device works out, so this lets a reader that laid it
   * out itself give it ids, as the reMarkable Mac app does. It reads the
   * document's file list to check it has no pdf, which would fix the count.
   * Until this settles, an edit, a push or a pull of it throws a
   * `PutRunningError`.
   *
   * @throws RangeError if `count` is not an integer from 0 to 2^32 - 1
   * @throws {@link ContentEditError} with reason `"hasPdf"` if the document
   * has a pdf, `"notEpub"` if it is not an epub, or `"hasPageList"` if its
   * `.content` has `cPages`; it is then left as it was
   */
  async setPageCount(count: number): Promise<this> {
    const checked = integer(count, "a page count");
    await lending([this], (lent) => lent.setPageCount(checked));
    return this;
  }
}

const newClientDocumentContent = ClientDocumentContent as unknown as new (
  inner: wasm.DocumentContent,
) => ClientDocumentContent;

/**
 * a folder's `.content` read through a {@link Client}, with its reference,
 * to edit and {@link ClientFolderContent.push | `push`} back
 *
 * It reads and edits as a {@link FolderContent} does, and pushes, pulls,
 * merges and gives its file back as a {@link ClientMetadata} does.
 */
export class ClientFolderContent extends FolderContent {
  /** the folder's reference, as of the read or the last push or pull */
  get item(): FolderRef {
    return this.inner.item() as FolderRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<FolderRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** the folder's reference and the file, no longer held with the client */
  intoInner(): [FolderRef, FolderContent] {
    const item = this.editable.release() as FolderRef;
    return [item, new FolderContent(this.detach())];
  }
}

const newClientFolderContent = ClientFolderContent as unknown as new (
  inner: wasm.FolderContent,
) => ClientFolderContent;

/**
 * a template's `.content` read through a {@link Client}, with its reference,
 * to edit and {@link ClientTemplateContent.push | `push`} back
 *
 * It reads and edits as a {@link TemplateContent} does, and pushes, pulls,
 * merges and gives its file back as a {@link ClientMetadata} does.
 */
export class ClientTemplateContent extends TemplateContent {
  /** the template's reference, as of the read or the last push or pull */
  get item(): TemplateRef {
    return this.inner.item() as TemplateRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<TemplateRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** the template's reference and the file, no longer held with the client */
  intoInner(): [TemplateRef, TemplateContent] {
    const item = this.editable.release() as TemplateRef;
    return [item, new TemplateContent(this.detach())];
  }
}

const newClientTemplateContent = ClientTemplateContent as unknown as new (
  inner: wasm.TemplateContent,
) => ClientTemplateContent;

/**
 * a template's `.template` read through a {@link Client}, with its
 * reference, to edit and {@link ClientTemplate.push | `push`} back
 *
 * It reads and edits as a {@link Template} does, and pushes, pulls, merges
 * and gives its file back as a {@link ClientMetadata} does. Its name is the
 * item's: a push of a definition with a new name renames the template.
 */
export class ClientTemplate extends Template {
  /** the template's reference, as of the read or the last push or pull */
  get item(): TemplateRef {
    return this.inner.item() as TemplateRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<TemplateRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** the template's reference and the file, no longer held with the client */
  intoInner(): [TemplateRef, Template] {
    const item = this.editable.release() as TemplateRef;
    return [item, new Template(this.detach())];
  }
}

/** @internal */
export const newClientTemplate = ClientTemplate as unknown as new (
  inner: wasm.Template,
) => ClientTemplate;

/**
 * an item's `.content` read through a client, as the class of the kind of
 * `R`: any of the three for a reference of no kind
 */
export type ClientContent<R extends ItemRef = ItemRef> = R extends DocumentRef
  ? ClientDocumentContent
  : R extends FolderRef
    ? ClientFolderContent
    : R extends TemplateRef
      ? ClientTemplateContent
      : ClientDocumentContent | ClientFolderContent | ClientTemplateContent;

/** @internal */
export function holdContent(
  inner: wasm.DocumentContent | wasm.FolderContent | wasm.TemplateContent,
): ClientContent {
  if (inner instanceof wasm.DocumentContent) {
    return new newClientDocumentContent(inner);
  } else if (inner instanceof wasm.FolderContent) {
    return new newClientFolderContent(inner);
  } else {
    return new newClientTemplateContent(inner);
  }
}

/**
 * a document's `.pagedata` read through a {@link Client}, with its
 * reference, to edit and {@link ClientPageData.push | `push`} back
 *
 * It reads and edits as a {@link PageData} does, and pushes, pulls, merges
 * and gives its file back as a {@link ClientMetadata} does. A document
 * without one reads as one that names no template.
 */
export class ClientPageData extends PageData {
  /** the document's reference, as of the read or the last push or pull */
  get item(): DocumentRef {
    return this.inner.item() as DocumentRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<DocumentRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** the document's reference and the file, no longer held with the client */
  intoInner(): [DocumentRef, PageData] {
    const item = this.editable.release() as DocumentRef;
    return [item, new PageData(this.detach())];
  }
}

/** @internal */
export const newClientPageData = ClientPageData as unknown as new (
  inner: wasm.PageData,
) => ClientPageData;

/**
 * a page's layer names read through a {@link Client}, with the document's
 * reference, to edit and {@link ClientPageMetadata.push | `push`} back
 *
 * It reads and edits as a {@link PageMetadata} does, and pushes, pulls,
 * merges and gives its file back as a {@link ClientMetadata} does. A page
 * without them reads as one with no layers.
 */
export class ClientPageMetadata extends PageMetadata {
  /** the page's id */
  readonly id: string;

  private constructor(inner: wasm.PageMetadata) {
    super(inner);
    this.id = inner.page() as string;
  }

  /** the document's reference, as of the read or the last push or pull */
  get item(): DocumentRef {
    return this.inner.item() as DocumentRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<DocumentRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /**
   * the document's reference, the page's id and the file, no longer held with
   * the client
   */
  intoInner(): [DocumentRef, string, PageMetadata] {
    const item = this.editable.release() as DocumentRef;
    return [item, this.id, new PageMetadata(this.detach())];
  }
}

/** @internal */
export const newClientPageMetadata = ClientPageMetadata as unknown as new (
  inner: wasm.PageMetadata,
) => ClientPageMetadata;

/**
 * a page's highlights read through a {@link Client}, with the document's
 * reference, to edit and {@link ClientHighlights.push | `push`} back
 *
 * It reads and edits as a {@link PageHighlights} does, and pushes, pulls,
 * merges and gives its file back as a {@link ClientMetadata} does. A page
 * without them reads as one with none.
 */
export class ClientHighlights extends PageHighlights {
  /** the page's id */
  readonly id: string;

  private constructor(inner: wasm.PageHighlights) {
    super(inner);
    this.id = inner.page() as string;
  }

  /** the document's reference, as of the read or the last push or pull */
  get item(): DocumentRef {
    return this.inner.item() as DocumentRef;
  }

  /** write the edits, as {@link ClientMetadata.push} does */
  async push(onConflict: OnConflict = "fail"): Promise<DocumentRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as {@link ClientMetadata.pull} does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /**
   * the document's reference, the page's id and the file, no longer held with
   * the client
   */
  intoInner(): [DocumentRef, string, PageHighlights] {
    const item = this.editable.release() as DocumentRef;
    return [item, this.id, new PageHighlights(this.detach())];
  }
}

/** @internal */
export const newClientHighlights = ClientHighlights as unknown as new (
  inner: wasm.PageHighlights,
) => ClientHighlights;
