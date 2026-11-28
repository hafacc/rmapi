/**
 * an in-memory reMarkable cloud behind a `fetch`, after `rust/src/fake.rs`, for
 * an app's tests, exported as `rmapi-js/testing` in node and bun only
 *
 * Give a client its {@link FakeCloud.fetch} and the three test hosts, and a
 * session from {@link sessionToken}. Only the compare-and-swap moves the root,
 * and nothing validates an index, so a client that commits an index naming a
 * blob it never uploaded leaves the same broken account it would for real;
 * {@link FakeCloud.isWhole} checks.
 *
 * @module
 */

import { createHash } from "node:crypto";
import "./load.js";
import {
  crc32c,
  type PlatformRequest,
  type PlatformResponse,
  type PlatformSocket,
} from "./platform.js";

/** the auth host the cloud answers at, a client's `authHost` */
export const AUTH_HOST = "https://auth.test";
/** the storage host the cloud answers at, a client's `rawHost` */
export const RAW_HOST = "https://raw.test";
/** the ingestion host the cloud answers at, a client's `uploadHost` */
export const UPLOAD_HOST = "https://upload.test";

/** the device id carried by the session tokens this cloud issues */
export const DEVICE_ID = "5bd526e8-a264-4e7b-ac82-78fbd72960b8";

/** the account of the device tokens this cloud issues */
export const ACCOUNT_ID = "auth0|an-account";

/**
 * the device token this cloud issues, a made-up jwt naming {@link DEVICE_ID}
 * and {@link ACCOUNT_ID}
 */
export const DEVICE_TOKEN =
  "a.eyJkZXZpY2UtaWQiOiI1YmQ1MjZlOC1hMjY0LTRlN2ItYWM4Mi03OGZiZDcyOTYwYjgiLCJhdXRoMC11c2VyaWQiOiJhdXRoMHxhbi1hY2NvdW50In0.device";

/**
 * a device token this cloud does not know, a made-up jwt of
 * `{"device-id":"someone","auth0-userid":"auth0|an-account"}`
 */
export const UNKNOWN_DEVICE_TOKEN =
  "a.eyJkZXZpY2UtaWQiOiJzb21lb25lIiwiYXV0aDAtdXNlcmlkIjoiYXV0aDB8YW4tYWNjb3VudCJ9.unknown";

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** the `x-goog-hash` an upload of `bytes` carries */
export function crc32cHeader(bytes: Uint8Array): string {
  const packed = new Uint8Array(4);
  new DataView(packed.buffer).setUint32(0, crc32c(bytes), false);
  return `crc32c=${btoa(String.fromCharCode(...packed))}`;
}

/** the hex SHA-256 of `bytes`, the hash the account names a blob by */
export function sha256(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

/** a token shaped like the ones reMarkable mints, but unsigned */
export function sessionToken(
  issued: number = 0,
  device: string = DEVICE_ID,
): string {
  const payload = Buffer.from(
    JSON.stringify({ "device-id": device, iat: issued }),
  ).toString("base64url");
  return `header.${payload}.signature`;
}

interface IndexEntry {
  hash: string;
  id: string;
  subfiles: number;
  size: number;
}

/** a schema 4 index, entries sorted by id as the cloud writes them */
function serializeIndex(id: string, entries: readonly IndexEntry[]): string {
  const sorted = [...entries].sort((left, right) =>
    left.id < right.id ? -1 : left.id > right.id ? 1 : 0,
  );
  const size = sorted.reduce((total, entry) => total + entry.size, 0);
  const lines = [
    "4",
    `0:${id}:${sorted.length}:${size}`,
    ...sorted.map(
      ({ hash, id, subfiles, size }) => `${hash}:0:${id}:${subfiles}:${size}`,
    ),
  ];
  return `${lines.join("\n")}\n`;
}

function parseIndex(text: string): IndexEntry[] {
  const [schema, ...lines] = text.split("\n").filter((line) => line);
  const entries = schema === "4" ? lines.slice(1) : lines;
  return entries.map((line) => {
    const [hash = "", , id = "", subfiles = "0", size = "0"] = line.split(":");
    return { hash, id, subfiles: Number(subfiles), size: Number(size) };
  });
}

/** one request as it arrived */
export interface LoggedRequest {
  /** the http method */
  method: string;
  /** the url */
  url: string;
  /** the headers */
  headers: Headers;
  /** the body, if it had one */
  body: Uint8Array | undefined;
}

/** the fields of a `.metadata` the tests look at, and the rest */
export interface AccountMetadata {
  /** the item's name */
  visibleName?: string;
  /** the id of its folder, `""` for the root or `"trash"` */
  parent?: string;
  /** when it was last changed, in epoch milliseconds as text */
  lastModified?: string;
  /** any other field */
  [field: string]: unknown;
}

/** an item as the account holds it */
export interface AccountItem {
  /** the item's id */
  id: string;
  /** the hash of its index */
  hash: string;
  /** its `.metadata` */
  metadata: AccountMetadata;
  /** its files by name */
  files: Map<string, Uint8Array>;
}

/** a document `.content` for a pdf, as the ingestion endpoint writes one */
function pdfContent(size: number): Record<string, unknown> {
  return {
    coverPageNumber: -1,
    documentMetadata: {},
    extraMetadata: {},
    fileType: "pdf",
    fontName: "",
    formatVersion: 1,
    lineHeight: -1,
    margins: 125,
    orientation: "portrait",
    originalPageCount: 1,
    pageCount: 1,
    sizeInBytes: `${size}`,
    textAlignment: "justify",
    textScale: 1,
  };
}

function metadata(
  visibleName: string,
  type: "DocumentType" | "CollectionType" | "TemplateType",
  parent: string,
): Record<string, unknown> {
  return {
    createdTime: "1000",
    lastModified: "1000",
    parent,
    pinned: false,
    type,
    visibleName,
  };
}

/** an in-memory reMarkable account, answering at the test hosts */
export class FakeCloud {
  /** every blob, by its hash */
  readonly blobs = new Map<string, Uint8Array>();
  /** every request, in the order it arrived */
  readonly requests: LoggedRequest[] = [];
  /** the hash of the root index */
  root: string;
  /** the root's generation, which each move of the root raises */
  generation = 1;
  /** how many more root writes to refuse, as though another client got there first */
  stealRaces = 0;
  /** whether requests fail without an answer, as with no network */
  offline = false;
  /** whether every request is answered with a 503, as by a server in trouble */
  troubled = false;
  /** session tokens the storage host answers with a 401, as once they expire */
  readonly expired = new Set<string>();
  /** every notification socket handshake, as the headers it came with */
  readonly handshakes: [string, string][][] = [];
  #uploads = 0;
  #sockets = new Set<(frame: string | null) => void>();

  /** an empty account */
  constructor() {
    this.root = this.#store(serializeIndex(".", []));
  }

  #store(content: string | Uint8Array): string {
    const bytes =
      typeof content === "string" ? encoder.encode(content) : content;
    const hash = sha256(bytes);
    this.blobs.set(hash, bytes);
    return hash;
  }

  #text(hash: string): string {
    return decoder.decode(this.blobs.get(hash) ?? new Uint8Array());
  }

  #rootEntries(): IndexEntry[] {
    return parseIndex(this.#text(this.root));
  }

  #moveRoot(entries: IndexEntry[]): void {
    this.root = this.#store(serializeIndex(".", entries));
    this.generation += 1;
  }

  /** writes an item made of exactly `files` under `id`, moving the generation */
  insertFiles(id: string, files: Iterable<[string, Uint8Array]>): string {
    const entries = [...files].map(([name, bytes]) => ({
      hash: this.#store(bytes),
      id: name,
      subfiles: 0,
      size: bytes.length,
    }));
    const text = serializeIndex(id, entries);
    const hash = this.#store(text);
    const root = this.#rootEntries().filter((entry) => entry.id !== id);
    root.push({
      hash,
      id,
      subfiles: entries.length,
      size: entries.reduce((total, entry) => total + entry.size, 0),
    });
    this.#moveRoot(root);
    return hash;
  }

  /** adds a folder as though another client had */
  insertFolder(id: string, visibleName: string, parent: string = ""): string {
    return this.insertFiles(id, [
      [
        `${id}.metadata`,
        encoder.encode(
          JSON.stringify(metadata(visibleName, "CollectionType", parent)),
        ),
      ],
      [`${id}.content`, encoder.encode(JSON.stringify({ tags: [] }))],
    ]);
  }

  /** adds a template of the `.template` `definition` as though another client had */
  insertTemplate(
    id: string,
    visibleName: string,
    definition: Uint8Array,
    parent: string = "",
  ): string {
    return this.insertFiles(id, [
      [
        `${id}.metadata`,
        encoder.encode(
          JSON.stringify(metadata(visibleName, "TemplateType", parent)),
        ),
      ],
      [`${id}.content`, encoder.encode("null")],
      [`${id}.template`, definition],
    ]);
  }

  /** adds a pdf as though another client had */
  insertPdf(
    id: string,
    visibleName: string,
    pdf: Uint8Array,
    parent: string = "",
  ): string {
    return this.insertFiles(id, [
      [
        `${id}.metadata`,
        encoder.encode(
          JSON.stringify(metadata(visibleName, "DocumentType", parent)),
        ),
      ],
      [`${id}.content`, encoder.encode(JSON.stringify(pdfContent(pdf.length)))],
      [`${id}.pdf`, pdf],
    ]);
  }

  /** adds a notebook whose pages are listed in `cPages`, some drawn on */
  insertNotebook(
    id: string,
    visibleName: string,
    pages: readonly [string, Uint8Array | undefined][],
  ): string {
    const content = {
      coverPageNumber: 0,
      documentMetadata: {},
      extraMetadata: {},
      fileType: "notebook",
      fontName: "",
      formatVersion: 2,
      lineHeight: -1,
      orientation: "portrait",
      pageCount: pages.length,
      textAlignment: "justify",
      textScale: 1,
      cPages: {
        lastOpened: { timestamp: "1:1", value: pages[0]?.[0] ?? "" },
        original: { timestamp: "0:0", value: -1 },
        pages: pages.map(([page], index) => ({
          id: page,
          idx: {
            timestamp: "1:2",
            value: `b${String.fromCharCode(97 + index)}`,
          },
          template: { timestamp: "1:1", value: "Blank" },
        })),
        uuids: [{ first: "11111111-2222-4333-8444-555555555555", second: 1 }],
      },
    };
    const files: [string, Uint8Array][] = [
      [
        `${id}.metadata`,
        encoder.encode(
          JSON.stringify(metadata(visibleName, "DocumentType", "")),
        ),
      ],
      [`${id}.content`, encoder.encode(JSON.stringify(content))],
    ];
    for (const [page, bytes] of pages) {
      if (bytes !== undefined) {
        files.push([`${id}/${page}.rm`, bytes]);
      }
    }
    return this.insertFiles(id, files);
  }

  /** every item the account holds */
  items(): AccountItem[] {
    return this.#rootEntries().map(({ id, hash }) => {
      const files = new Map(
        parseIndex(this.#text(hash)).map((file) => [
          file.id,
          this.blobs.get(file.hash) ?? new Uint8Array(),
        ]),
      );
      const meta = files.get(`${id}.metadata`);
      return {
        id,
        hash,
        metadata:
          meta === undefined
            ? {}
            : (JSON.parse(decoder.decode(meta)) as AccountMetadata),
        files,
      };
    });
  }

  /** the item with this id */
  item(id: string): AccountItem | undefined {
    return this.items().find((item) => item.id === id);
  }

  /** rewrites one item's metadata as though the tablet had */
  editMetadata(id: string, edit: (metadata: AccountMetadata) => void): void {
    const item = this.item(id);
    if (item === undefined) {
      throw new Error(`no item ${id}`);
    }
    edit(item.metadata);
    item.files.set(
      `${id}.metadata`,
      encoder.encode(JSON.stringify(item.metadata)),
    );
    this.insertFiles(id, item.files);
  }

  /** writes one of an item's files as though the tablet had, dating the item */
  putFile(id: string, name: string, bytes: Uint8Array, lastModified: number) {
    this.editMetadata(id, (metadata) => {
      metadata.lastModified = `${lastModified}`;
    });
    const item = this.item(id);
    item?.files.set(name, bytes);
    this.insertFiles(id, item?.files ?? []);
  }

  /** whether every blob the account's indexes name is stored */
  isWhole(): boolean {
    return this.#rootEntries().every(
      (entry) =>
        this.blobs.has(entry.hash) &&
        parseIndex(this.#text(entry.hash)).every((file) =>
          this.blobs.has(file.hash),
        ),
    );
  }

  /** how many notification sockets are open */
  get listening(): number {
    return this.#sockets.size;
  }

  /** tells every open socket that `device` finished a sync */
  announce(device: string, event: string = "SyncComplete"): void {
    const frame = JSON.stringify({
      message: {
        attributes: {
          auth0UserID: "auth0|1",
          event,
          eventType: "SyncEventNotification",
          sourceDeviceID: device,
        },
        messageid: "1",
      },
      subscription: "sub",
    });
    for (const send of this.#sockets) {
      send(frame);
    }
  }

  /** hangs up on every open socket, as the account does every few minutes */
  hangUp(): void {
    for (const send of this.#sockets) {
      send(null);
    }
  }

  /** the notification socket, as a platform's `connect` */
  readonly connect = async ({
    headers,
  }: PlatformRequest): Promise<PlatformSocket | PlatformResponse> => {
    this.handshakes.push(headers);
    const bearer = new Headers(headers)
      .get("authorization")
      ?.replace(/^Bearer /, "");
    if (this.offline) {
      throw new TypeError("socket failed");
    } else if (bearer === undefined || this.expired.has(bearer)) {
      return { status: 401, body: encoder.encode("token expired") };
    }
    const arrived: (string | null)[] = [];
    let waiting: (() => void) | undefined;
    const send = (frame: string | null) => {
      arrived.push(frame);
      if (frame === null) {
        this.#sockets.delete(send);
      }
      waiting?.();
    };
    this.#sockets.add(send);
    return {
      receive: async () => {
        while (arrived.length === 0) {
          await new Promise<void>((resolve) => {
            waiting = resolve;
          });
        }
        return arrived.shift() ?? null;
      },
      close: () => {
        send(null);
      },
    };
  };

  /** the account's http, as a client's `fetch` */
  readonly fetch = async (
    input: string | URL | Request,
    init: RequestInit = {},
  ): Promise<Response> => {
    const url = typeof input === "string" ? input : input.toString();
    const method = init.method ?? "GET";
    const headers = new Headers(init.headers);
    const body =
      init.body === undefined || init.body === null
        ? undefined
        : new Uint8Array(await new Response(init.body).arrayBuffer());
    this.requests.push({ method, url, headers, body });
    // hand control back once, as a real request would
    await Promise.resolve();
    if (this.offline) {
      throw new TypeError("fetch failed");
    } else if (this.troubled) {
      return new Response("down", { status: 503 });
    }
    return this.#answer(method, url, headers, body);
  };

  #answer(
    method: string,
    url: string,
    headers: Headers,
    body: Uint8Array | undefined,
  ): Response {
    const json = (value: unknown) =>
      new Response(JSON.stringify(value), { status: 200 });
    const bearer = headers.get("authorization")?.replace(/^Bearer /, "");
    if (url.startsWith(RAW_HOST) && bearer && this.expired.has(bearer)) {
      return new Response("token expired", { status: 401 });
    }
    if (url === `${RAW_HOST}/sync/v4/root` && method === "GET") {
      return json({
        hash: this.root,
        generation: this.generation,
        schemaVersion: 4,
      });
    } else if (url === `${RAW_HOST}/sync/v3/root` && method === "PUT") {
      const sent = JSON.parse(decoder.decode(body)) as {
        hash: string;
        generation: number;
      };
      if (this.stealRaces > 0) {
        this.stealRaces -= 1;
        this.generation += 1;
      }
      if (sent.generation !== this.generation) {
        return new Response('{"message":"precondition failed"}\n', {
          status: 412,
        });
      } else {
        this.root = sent.hash;
        this.generation += 1;
        return json({ hash: this.root, generation: this.generation });
      }
    } else if (url.startsWith(`${RAW_HOST}/sync/v3/files/`)) {
      const hash = url.slice(`${RAW_HOST}/sync/v3/files/`.length);
      if (method === "HEAD") {
        return new Response('{"message":"method not allowed"}', {
          status: 405,
        });
      } else if (method === "GET" && headers.has("range")) {
        // the real store refuses the ranges tried on it, whether or not it holds the blob
        return new Response('{"message":"invalid range request"}', {
          status: 416,
        });
      } else if (method === "GET") {
        const found = this.blobs.get(hash);
        return found === undefined
          ? new Response('{"message":"file not found"}', { status: 404 })
          : new Response(found as BodyInit, { status: 200 });
      } else {
        const bytes = body ?? new Uint8Array();
        const text = decoder.decode(bytes.subarray(0, 2));
        const isIndex = text === "3\n" || text === "4\n";
        if (isIndex && !headers.get("rm-filename")?.endsWith(".docSchema")) {
          return new Response("unexpected 'rm-filename' http header", {
            status: 400,
          });
        } else if (sha256(bytes) !== hash) {
          return new Response("hash mismatch", { status: 400 });
        } else if (headers.get("x-goog-hash") !== crc32cHeader(bytes)) {
          return new Response("checksum mismatch", { status: 400 });
        } else {
          this.blobs.set(hash, bytes);
          return new Response("", { status: 200 });
        }
      }
    } else if (url === `${UPLOAD_HOST}/doc/v2/files` && method === "POST") {
      this.#uploads += 1;
      const id = `11111111-2222-3333-4444-${this.#uploads.toString(16).padStart(12, "0")}`;
      const hash = this.insertPdf(id, "uploaded", body ?? new Uint8Array());
      return json({ docID: id, hash });
    } else if (url === `${AUTH_HOST}/token/json/2/device/new`) {
      return new Response(DEVICE_TOKEN, { status: 200 });
    } else if (url === `${AUTH_HOST}/token/json/2/user/new`) {
      return headers.get("authorization") === `Bearer ${DEVICE_TOKEN}`
        ? new Response(sessionToken(), { status: 200 })
        : new Response("unknown device", { status: 401 });
    } else {
      return new Response(`no route for ${method} ${url}`, { status: 404 });
    }
  }
}
