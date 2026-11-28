/**
 * an in-memory cloud behind a `fetch`, for the benchmarks
 *
 * The routes and index format are those of `src/test-cloud.ts`, cut down so
 * the package pays as little as possible for the network: no request log,
 * no hash check on upload, and an account seeded in one pass rather than one
 * root write per item. Hashing uses `crypto.subtle`, so it runs in node, bun
 * and a browser alike.
 *
 * Given a {@link Network}, every request also takes as long as it would over
 * one: a jittered round trip, the time its bytes take at the bandwidth, and a
 * wait for one of a limited number of connections.
 */

export const RAW_HOST = "https://raw.test";
export const UPLOAD_HOST = "https://upload.test";
export const AUTH_HOST = "https://auth.test";

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export async function sha256(bytes: Uint8Array): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", bytes as BufferSource);
  return [...new Uint8Array(digest)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
}

/** a session token shaped like reMarkable's, carrying a device id */
export function sessionToken(): string {
  const payload = btoa(
    JSON.stringify({
      "device-id": "5bd526e8-a264-4e7b-ac82-78fbd72960b8",
      iat: 0,
    }),
  )
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replace(/=+$/, "");
  return `header.${payload}.signature`;
}

interface IndexEntry {
  hash: string;
  id: string;
  subfiles: number;
  size: number;
}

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

/** a connection to simulate */
export interface Network {
  /** the round trip of a request with no body to speak of, in milliseconds */
  roundTripMs: number;
  /** how far a round trip may stray either way, as a fraction of it */
  jitter: number;
  /** bytes a second, each way */
  bandwidth: number;
  /** how many requests are in flight at once; the rest wait their turn */
  concurrency: number;
}

/** a home connection to a cloud bucket: 80 ms ± 25%, 50 Mbit/s, sixteen at once */
export const HOME: Network = {
  roundTripMs: 80,
  jitter: 0.25,
  bandwidth: 50_000_000 / 8,
  concurrency: 16,
};

/** what a notification socket hands over: a frame, or `null` once closed */
export interface BenchSocket {
  receive(): Promise<string | null>;
  close(): void;
}

function wait(millis: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, millis));
}

/** the shape of the seeded account */
export interface AccountShape {
  /** how many items in all */
  items: number;
  /** the real `.rm` pages the notebooks draw from, in a fixed order */
  pages: readonly Uint8Array[];
}

function uuid(kind: number, index: number): string {
  const tail = index.toString(16).padStart(12, "0");
  return `aaaaaaaa-bbbb-4ccc-8ddd-${kind}${tail.slice(1)}`;
}

function metadata(
  visibleName: string,
  type: "DocumentType" | "CollectionType",
  parent: string,
): string {
  return JSON.stringify({
    createdTime: "1700000000000",
    lastModified: "1700000000000",
    parent,
    pinned: false,
    type,
    visibleName,
  });
}

function pdfContent(size: number): string {
  return JSON.stringify({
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
  });
}

function notebookContent(pageIds: readonly string[]): string {
  return JSON.stringify({
    coverPageNumber: 0,
    documentMetadata: {},
    extraMetadata: {},
    fileType: "notebook",
    fontName: "",
    formatVersion: 2,
    lineHeight: -1,
    orientation: "portrait",
    pageCount: pageIds.length,
    textAlignment: "justify",
    textScale: 1,
    cPages: {
      lastOpened: { timestamp: "1:1", value: pageIds[0] ?? "" },
      original: { timestamp: "0:0", value: -1 },
      pages: pageIds.map((id, index) => ({
        id,
        idx: {
          timestamp: "1:2",
          value: `b${String.fromCharCode(97 + index)}`,
        },
        template: { timestamp: "1:1", value: "Blank" },
      })),
      uuids: [{ first: "11111111-2222-4333-8444-555555555555", second: 1 }],
    },
  });
}

/** a small pdf body, of a different size per item as real ones are */
function smallPdf(index: number): Uint8Array {
  return encoder.encode(`%PDF-1.4 item ${index} ${"x".repeat(2000 + index)}`);
}

export class BenchCloud {
  readonly blobs = new Map<string, Uint8Array>();
  root = "";
  generation = 1;
  requests = 0;
  /** called on every request, for sampling memory while the client works */
  onRequest: () => void = () => {};
  /** the connection requests travel over; none unless set */
  network: Network | undefined = undefined;
  #jitter = 0x9e3779b9;
  #inFlight = 0;
  #queued: (() => void)[] = [];
  #sockets = new Set<(frame: string | null) => void>();
  #listed: IndexEntry[] = [];

  /** one round trip, jittered, from a fixed sequence so two runs wait alike */
  #roundTrip({ roundTripMs, jitter }: Network): number {
    this.#jitter ^= this.#jitter << 13;
    this.#jitter ^= this.#jitter >>> 17;
    this.#jitter ^= this.#jitter << 5;
    const unit = ((this.#jitter >>> 0) % 10_000) / 10_000;
    return roundTripMs * (1 + jitter * (2 * unit - 1));
  }

  /** takes as long as `bytes` would, there and back, once a connection is free */
  async #travel(bytes: number): Promise<void> {
    const network = this.network;
    if (network === undefined) {
      return;
    }
    if (this.#inFlight >= network.concurrency) {
      await new Promise<void>((resolve) => {
        this.#queued.push(resolve);
      });
    } else {
      this.#inFlight += 1;
    }
    await wait(this.#roundTrip(network) + (bytes * 1000) / network.bandwidth);
    const next = this.#queued.shift();
    if (next === undefined) {
      this.#inFlight -= 1;
    } else {
      next();
    }
  }

  /** tells every open socket that a device finished a sync, half a round trip later */
  #announce(): void {
    const frame = JSON.stringify({
      message: {
        attributes: {
          auth0UserID: "auth0|bench",
          event: "SyncComplete",
          eventType: "SyncEventNotification",
          sourceDeviceID: "another device",
        },
        messageid: `${this.generation}`,
      },
    });
    const delay =
      this.network === undefined ? 0 : this.#roundTrip(this.network) / 2;
    for (const send of this.#sockets) {
      setTimeout(() => {
        send(frame);
      }, delay);
    }
  }

  /** opens a notification socket, which hears of every root write after it */
  readonly connect = async (): Promise<BenchSocket> => {
    await this.#travel(0);
    const arrived: (string | null)[] = [];
    let waiting: (() => void) | undefined;
    const send = (frame: string | null) => {
      arrived.push(frame);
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
        this.#sockets.delete(send);
        send(null);
      },
    };
  };

  async #store(content: string | Uint8Array): Promise<string> {
    const bytes =
      typeof content === "string" ? encoder.encode(content) : content;
    const hash = await sha256(bytes);
    this.blobs.set(hash, bytes);
    return hash;
  }

  async #item(id: string, files: [string, Uint8Array][]): Promise<IndexEntry> {
    const entries: IndexEntry[] = [];
    for (const [name, bytes] of files) {
      entries.push({
        hash: await this.#store(bytes),
        id: name,
        subfiles: 0,
        size: bytes.length,
      });
    }
    return {
      hash: await this.#store(serializeIndex(id, entries)),
      id,
      subfiles: entries.length,
      size: entries.reduce((total, entry) => total + entry.size, 0),
    };
  }

  /**
   * one tenth folders, half pdfs, the rest notebooks of one to three real
   * pages, spread over the folders
   */
  static async seed({ items, pages }: AccountShape): Promise<BenchCloud> {
    const cloud = new BenchCloud();
    const folders = Math.max(1, Math.floor(items / 10));
    const pdfs = Math.floor(items / 2);
    const root: IndexEntry[] = [];
    let nextPage = 0;
    for (let index = 0; index < items; index += 1) {
      const parent = index < folders ? "" : uuid(1, index % folders);
      if (index < folders) {
        const id = uuid(1, index);
        root.push(
          await cloud.#item(id, [
            [
              `${id}.metadata`,
              encoder.encode(
                metadata(`folder ${index}`, "CollectionType", parent),
              ),
            ],
            [`${id}.content`, encoder.encode('{"tags":[]}')],
          ]),
        );
      } else if (index < folders + pdfs) {
        const id = uuid(2, index);
        const pdf = smallPdf(index);
        root.push(
          await cloud.#item(id, [
            [
              `${id}.metadata`,
              encoder.encode(metadata(`pdf ${index}`, "DocumentType", parent)),
            ],
            [`${id}.content`, encoder.encode(pdfContent(pdf.length))],
            [`${id}.pdf`, pdf],
          ]),
        );
      } else {
        const id = uuid(3, index);
        const count = 1 + (index % 3);
        const pageIds = Array.from(
          { length: count },
          (_, page) =>
            `cccccccc-dddd-4eee-8fff-${((index << 4) | page).toString(16).padStart(12, "0")}`,
        );
        const files: [string, Uint8Array][] = [
          [
            `${id}.metadata`,
            encoder.encode(
              metadata(`notebook ${index}`, "DocumentType", parent),
            ),
          ],
          [`${id}.content`, encoder.encode(notebookContent(pageIds))],
        ];
        for (const page of pageIds) {
          const bytes = pages[nextPage % pages.length];
          nextPage += 1;
          if (bytes !== undefined) {
            files.push([`${id}/${page}.rm`, bytes]);
          }
        }
        root.push(await cloud.#item(id, files));
      }
    }
    cloud.#listed = root;
    cloud.root = await cloud.#store(serializeIndex(".", root));
    return cloud;
  }

  /** adds a notebook holding `pages`, each a page id and its `.rm` file, and gives its id */
  async addNotebook(
    pages: readonly (readonly [string, Uint8Array])[],
  ): Promise<string> {
    const id = uuid(4, this.#listed.length);
    const files: [string, Uint8Array][] = [
      [`${id}.metadata`, encoder.encode(metadata("drawn", "DocumentType", ""))],
      [
        `${id}.content`,
        encoder.encode(notebookContent(pages.map(([page]) => page))),
      ],
    ];
    for (const [page, bytes] of pages) {
      files.push([`${id}/${page}.rm`, bytes]);
    }
    this.#listed.push(await this.#item(id, files));
    this.root = await this.#store(serializeIndex(".", this.#listed));
    this.generation += 1;
    return id;
  }

  /** forgets uploaded blobs larger than `bytes`, so a big upload is not kept */
  dropLarge(bytes: number): void {
    for (const [hash, blob] of this.blobs) {
      if (blob.length > bytes) {
        this.blobs.delete(hash);
      }
    }
  }

  readonly fetch = async (
    input: string | URL | Request,
    init: RequestInit = {},
  ): Promise<Response> => {
    this.requests += 1;
    this.onRequest();
    const url = typeof input === "string" ? input : input.toString();
    const method = init.method ?? "GET";
    const body =
      init.body === undefined || init.body === null
        ? undefined
        : init.body instanceof Uint8Array
          ? init.body
          : typeof init.body === "string"
            ? encoder.encode(init.body)
            : new Uint8Array(await new Response(init.body).arrayBuffer());
    const { status, answer } = this.#answer(url, method, body);
    await this.#travel((body?.length ?? 0) + answer.length);
    return new Response(answer as BodyInit, { status });
  };

  #answer(
    url: string,
    method: string,
    body: Uint8Array | undefined,
  ): { status: number; answer: Uint8Array } {
    const json = (value: unknown) => ({
      status: 200,
      answer: encoder.encode(JSON.stringify(value)),
    });
    const text = (status: number, value: string) => ({
      status,
      answer: encoder.encode(value),
    });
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
      if (sent.generation !== this.generation) {
        return text(412, '{"message":"precondition failed"}\n');
      } else {
        this.root = sent.hash;
        this.generation += 1;
        this.#announce();
        return json({ hash: this.root, generation: this.generation });
      }
    } else if (url.startsWith(`${RAW_HOST}/sync/v3/files/`)) {
      const hash = url.slice(`${RAW_HOST}/sync/v3/files/`.length);
      if (method === "GET") {
        const found = this.blobs.get(hash);
        return found === undefined
          ? text(404, "no such blob")
          : { status: 200, answer: found };
      } else {
        this.blobs.set(hash, body ?? new Uint8Array());
        return text(200, "");
      }
    } else {
      return text(404, `no route for ${method} ${url}`);
    }
  }
}
