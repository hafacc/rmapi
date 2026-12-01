// the cloud without loading its module, which `test-cloud.ts` loads and a
// benchmark loads for itself, by url in a browser; it reaches rmapi-js only
// through its public exports

import { cloudWasm } from "./cloud-wasm.js";
import {
  Metadata,
  type PlatformRequest,
  type PlatformResponse,
  type PlatformSocket,
  ValidationError,
} from "./lazy.js";

export type {
  CloudHosts,
  CloudItem,
  CloudOptions,
  LoggedRequest,
  NotebookPage,
  Traffic,
} from "../wasm-testing/rmapi_testing.js";

import type {
  CloudHosts,
  CloudItem,
  CloudOptions,
  LoggedRequest,
  NotebookPage,
  Traffic,
} from "../wasm-testing/rmapi_testing.js";

/** the hosts the cloud answers at, to spread into a client's options */
export function testHosts(): CloudHosts {
  return cloudWasm.testingHosts();
}

/** the options a cloud is made with where none are given */
export function cloudDefaults(): Required<CloudOptions> {
  return cloudWasm.testingDefaults();
}

/** a device token, an unsigned jwt naming `device` and `account` */
export function deviceToken(
  device: string = cloudDefaults().deviceId,
  account: string = cloudDefaults().accountId,
): string {
  return cloudWasm.testingDeviceToken(device, account);
}

/** a session token, an unsigned jwt naming `device`, as the cloud issues one */
export function sessionToken(
  device: string = cloudDefaults().deviceId,
): string {
  return cloudWasm.testingSessionToken(device);
}

/** the `x-goog-hash` header a blob write of `bytes` carries */
export function checksumHeader(bytes: Uint8Array): string {
  return cloudWasm.testingChecksumHeader(bytes);
}

/**
 * items to add to a {@link FakeCloud} as another device would, written in one
 * root write by {@link Seeding.put | `put`}
 *
 * A parent is `""` for the root, `"trash"`, or a folder's id.
 */
export class Seeding {
  readonly #inner: cloudWasm.Seeding;

  /** @internal */
  constructor(inner: cloudWasm.Seeding) {
    this.#inner = inner;
  }

  /** add a folder */
  folder(id: string, name: string, parent: string = ""): this {
    this.#inner.folder(id, name, parent);
    return this;
  }

  /** add a pdf with `body` as its file */
  pdf(id: string, name: string, body: Uint8Array, parent: string = ""): this {
    this.#inner.pdf(id, name, parent, body);
    return this;
  }

  /** add an epub with `body` as its file */
  epub(id: string, name: string, body: Uint8Array, parent: string = ""): this {
    this.#inner.epub(id, name, parent, body);
    return this;
  }

  /** add a notebook of `pages`, in order */
  notebook(
    id: string,
    name: string,
    pages: readonly NotebookPage[],
    parent: string = "",
  ): this {
    this.#inner.notebook(id, name, parent, [...pages]);
    return this;
  }

  /** add a template whose `.template` is `definition` */
  template(
    id: string,
    name: string,
    definition: Uint8Array,
    parent: string = "",
  ): this {
    this.#inner.template(id, name, parent, definition);
    return this;
  }

  /**
   * add an item made of exactly `files`, each a name in full, such as
   * `<id>.metadata` or `<id>/<page>.rm`, and its bytes
   */
  files(id: string, files: Iterable<readonly [string, Uint8Array]>): this {
    this.#inner.files(
      id,
      [...files].map(([name, bytes]) => [name, bytes]),
    );
    return this;
  }

  /**
   * add the account the benchmarks share, of `items` items: a tenth folders,
   * half pdfs, and the rest notebooks of one to three pages, each the next of
   * `pages` in turn
   */
  sampleAccount(items: number, pages: readonly Uint8Array[]): this {
    this.#inner.sampleAccount(items, [...pages]);
    return this;
  }

  /** write every item added in one root write, and start again from none */
  put(): void {
    this.#inner.put();
  }
}

/**
 * an item's `.metadata` to edit, written back as another device would by
 * {@link MetadataEdit.put | `put`}
 */
export class MetadataEdit {
  readonly #inner: cloudWasm.MetadataEdit;

  /** @internal */
  constructor(inner: cloudWasm.MetadataEdit) {
    this.#inner = inner;
  }

  /** set the name shown on the device */
  setName(name: string): this {
    this.#inner.setName(name);
    return this;
  }

  /** set where the item lives: `""` for the root, `"trash"`, or a folder's id */
  setParent(parent: string): this {
    this.#inner.setParent(parent);
    return this;
  }

  /** set whether the item is starred */
  setStarred(starred: boolean): this {
    this.#inner.setStarred(starred);
    return this;
  }

  /** set whether the item is deleted */
  setDeleted(deleted: boolean): this {
    this.#inner.setDeleted(deleted);
    return this;
  }

  /** set when the item last changed */
  setLastModified(at: Date): this {
    this.#inner.setLastModified(at.getTime());
    return this;
  }

  /** write the `.metadata` back, moving the generation, and give the hash of the item's new index */
  put(): string {
    return this.#inner.put();
  }
}

/**
 * an in-memory reMarkable account, answering at the {@link testHosts}
 *
 * Give a client its {@link FakeCloud.fetch | `fetch`}, and its
 * {@link FakeCloud.connect | `connect`} for notifications, with the test hosts
 * and a session from {@link sessionToken}. With `checks` on, the default, it
 * logs every request and refuses what the account refuses: a token that
 * proves nothing, a blob whose name, checksum or hash is wrong, a root write
 * at another generation or naming a blob never sent. Off, as for a benchmark,
 * it logs nothing and only refuses a root write at another generation.
 *
 * Seed it with {@link FakeCloud.seeding | `seeding`}, break it with the failure
 * switches, and read back what a client left with
 * {@link FakeCloud.items | `items`}, {@link FakeCloud.file | `file`} and
 * {@link FakeCloud.isWhole | `isWhole`}. A switch that takes a `count`
 * replaces what is left of the last one, so `0` turns it off.
 *
 * @example
 * ```ts
 * const cloud = new FakeCloud();
 * cloud.seeding().folder(cloud.newItemId(), "reading").put();
 * const client = Client.fromSession(SessionToken.parse(sessionToken()), {
 *   ...testHosts(),
 *   fetch: cloud.fetch,
 *   connect: cloud.connect,
 * });
 * ```
 */
export class FakeCloud {
  readonly #inner: cloudWasm.FakeCloud;

  /** an empty account */
  constructor(options: CloudOptions = {}) {
    this.#inner = new cloudWasm.FakeCloud(options);
  }

  /** the device this cloud's device token names */
  get deviceId(): string {
    return this.#inner.deviceId;
  }

  /** the account every token this cloud issues names */
  get accountId(): string {
    return this.#inner.accountId;
  }

  /** the token of the device {@link FakeCloud.deviceId}, as registering returns it */
  get deviceToken(): string {
    return this.#inner.deviceToken;
  }

  /** a new item id, minted in order, so a test makes the same ids each run */
  newItemId(): string {
    return this.#inner.newItemId();
  }

  /** a new page id, minted in order */
  newPageId(): string {
    return this.#inner.newPageId();
  }

  /** items to add as another device would, written in one root write */
  seeding(): Seeding {
    return new Seeding(this.#inner.seeding());
  }

  /** the hash of the root index */
  get rootHash(): string {
    return this.#inner.rootHash;
  }

  /** the account's generation, which each move of the root raises */
  get generation(): number {
    return Number(this.#inner.generation);
  }

  /** every item the root index lists, in the order of their ids */
  items(): CloudItem[] {
    return this.#inner.items();
  }

  /** the item listed as `id`, if the account has one */
  item(id: string): CloudItem | undefined {
    return this.#inner.item(id);
  }

  /** the item `id`'s `.metadata`, if it has a readable one */
  metadata(id: string): Metadata | undefined {
    const name = this.fileNames(id).find((file) => file.endsWith(".metadata"));
    const bytes = name === undefined ? undefined : this.file(id, name);
    try {
      return bytes === undefined ? undefined : Metadata.parse(bytes);
    } catch (error) {
      if (error instanceof ValidationError) {
        return undefined;
      } else {
        throw error;
      }
    }
  }

  /** the names of the item `id`'s files, as its index lists them */
  fileNames(id: string): string[] {
    return this.#inner.fileNames(id);
  }

  /** the item `id`'s file named `name` in full, such as `<id>.content`, if it has one */
  file(id: string, name: string): Uint8Array | undefined {
    return this.#inner.file(id, name);
  }

  /** the blob stored under `hash`, whether seeded or sent by a client */
  blob(hash: string): Uint8Array | undefined {
    return this.#inner.blob(hash);
  }

  /** whether every blob the account's indexes name is stored */
  isWhole(): boolean {
    return this.#inner.isWhole();
  }

  /**
   * write the item `id`'s file `name` as another device would, moving the
   * generation, and give the hash of the item's new index
   */
  writeFile(id: string, name: string, bytes: Uint8Array): string {
    return this.#inner.writeFile(id, name, bytes);
  }

  /**
   * drop the item `id`'s file `name`, as a half-written upload leaves it,
   * moving the generation, and give the hash of the item's new index
   */
  removeFile(id: string, name: string): string {
    return this.#inner.removeFile(id, name);
  }

  /** remove the item `id` from the root index, as a purge by another device does */
  removeItem(id: string): void {
    this.#inner.removeItem(id);
  }

  /** the item `id`'s `.metadata` to edit and put back, if it has a readable one */
  metadataEdit(id: string): MetadataEdit | undefined {
    const edit = this.#inner.metadataEdit(id);
    return edit === undefined ? undefined : new MetadataEdit(edit);
  }

  /** forget every blob larger than `bytes`, so large uploads are not kept */
  forgetBlobsOver(bytes: number): void {
    this.#inner.forgetBlobsOver(bytes);
  }

  /** how many requests of each kind the cloud was sent */
  traffic(): Traffic {
    return this.#inner.traffic();
  }

  /** every request the cloud was sent, in order, kept only with `checks` on */
  requests(): LoggedRequest[] {
    return this.#inner.requests();
  }

  /** forget the requests sent and their counts */
  resetTraffic(): void {
    this.#inner.resetTraffic();
  }

  /** make the next `count` root writes lose, as though another device wrote first */
  stealRaces(count: number): void {
    this.#inner.stealRaces(count);
  }

  /** fail the next `count` requests at the transport before acting on them */
  dropRequests(count: number): void {
    this.#inner.dropRequests(count);
  }

  /** act on the next `count` requests and then fail each at the transport, the answer lost */
  loseAnswers(count: number): void {
    this.#inner.loseAnswers(count);
  }

  /** fail every request and every socket at the transport, as with no network, or stop */
  setOffline(offline: boolean): void {
    this.#inner.setOffline(offline);
  }

  /** answer the next `count` requests with a 503, doing nothing */
  serverErrors(count: number): void {
    this.#inner.serverErrors(count);
  }

  /** answer the next `count` requests other than a token's with a 401, as for an expired session */
  refuseSessions(count: number): void {
    this.#inner.refuseSessions(count);
  }

  /** answer every request that carries the session token `token` with a 401, as once it expired */
  expireSession(token: string): void {
    this.#inner.expireSession(token);
  }

  /** answer every request that carries a session token issued so far with a 401 */
  expireAllSessions(): void {
    this.#inner.expireAllSessions();
  }

  /** answer every session fetch with a 401, as for a device token that was revoked */
  revokeDevice(): void {
    this.#inner.revokeDevice();
  }

  /** answer the next `count` session fetches with a 503, as a busy auth host does */
  busyAuth(count: number): void {
    this.#inner.busyAuth(count);
  }

  /** answer the next `count` root reads with the root before the latest move */
  serveStaleRoots(count: number): void {
    this.#inner.serveStaleRoots(count);
  }

  /** answer the next `count` blob reads with a 200 and only the first half of the blob */
  truncateReads(count: number): void {
    this.#inner.truncateReads(count);
  }

  /** answer every read of the blob `hash` with a 503, as a server failing one file would */
  refuseReadsOf(hash: string): void {
    this.#inner.refuseReadsOf(hash);
  }

  /** answer the reads of the blob `hash` again */
  allowReadsOf(hash: string): void {
    this.#inner.allowReadsOf(hash);
  }

  /** answer the next request with `status` and `body`, doing nothing; queued in order */
  answerNext(status: number, body: Uint8Array = new Uint8Array()): void {
    this.#inner.answerNext(status, body);
  }

  /**
   * whether a root write that asks to tell other devices sends a sync event to
   * every open socket (default: true)
   */
  setNotifyOnRootWrite(notify: boolean): void {
    this.#inner.setNotifyOnRootWrite(notify);
  }

  /** how many notification sockets are open */
  get openSockets(): number {
    return Number(this.#inner.openSockets);
  }

  /** the headers of every notification socket handshake, in order */
  handshakes(): [string, string][][] {
    return this.#inner.handshakes();
  }

  /** tell every open notification socket that `device` sent `event` */
  announce(device: string, event: string = "SyncComplete"): void {
    this.#inner.announce(device, event);
  }

  /** close every open notification socket from the account's side, as it does every few minutes */
  hangUp(): void {
    this.#inner.hangUp();
  }

  /**
   * answer one request as the network and the account would, throwing a
   * `TypeError` where it failed at the transport
   */
  answer(request: PlatformRequest): PlatformResponse {
    return this.#inner.answer(request);
  }

  /** the account's http, as a client's `fetch` */
  readonly fetch = async (
    url: string | URL,
    init: RequestInit = {},
  ): Promise<Response> => {
    const body =
      init.body === undefined || init.body === null
        ? undefined
        : new Uint8Array(await new Response(init.body).arrayBuffer());
    // hand control back once, as a real request would
    await Promise.resolve();
    const answered = this.answer({
      method: (init.method ?? "GET").toUpperCase() as PlatformRequest["method"],
      url: url.toString(),
      headers: [...new Headers(init.headers)],
      body,
      retryable: false,
      statusOnly: false,
    });
    return new Response(
      answered.body.length === 0 ? null : (answered.body as BodyInit),
      { status: answered.status },
    );
  };

  /** the notification socket, as a platform's `connect` */
  readonly connect = async (
    request: PlatformRequest,
  ): Promise<PlatformSocket | PlatformResponse> => this.#inner.connect(request);
}
