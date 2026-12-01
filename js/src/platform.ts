import {
  type Body,
  type BodyHashes,
  type BodySource,
  crc32cAppend,
  type HashedResponse,
  type Platform,
  type PlatformRequest,
  type PlatformResponse,
  type PlatformSocket,
  type StateStore,
  type Store,
  type Stored,
} from "../wasm/rmapi_wasm.js";
import { integer, optionalInteger, U32_MAX } from "./check.js";
import { UnavailableError } from "./errors.js";
import { toHex } from "./hex.js";
import { MemoryState } from "./state.js";
import { MemoryStore } from "./store.js";

export type {
  Body,
  BodyHashes,
  BodySource,
  HashedBody,
  HashedResponse,
  Platform,
  PlatformRequest,
  PlatformResponse,
  PlatformSocket,
  SavedState,
  StateStore,
  Store,
  Stored,
} from "../wasm/rmapi_wasm.js";

/** the part of `fetch` the platform calls */
export type FetchFunction = (
  url: string,
  init: RequestInit,
) => Promise<Response>;

/** the parts {@link fetchPlatform} is made of, each replaceable */
export interface PlatformOptions {
  /**
   * the function requests go through
   *
   * @defaultValue the global `fetch`, looked up on every request
   */
  fetch?: FetchFunction;

  /**
   * how many times to retry a request after a network failure, a 5xx or a 429
   *
   * Only requests the core marks as safe to repeat are retried: never a root
   * write, a registration, or an upload to the ingestion endpoint.
   *
   * @defaultValue 3
   */
  maxTransientRetries?: number;

  /**
   * how many requests of a batch are in flight at once
   *
   * @defaultValue 32
   */
  concurrency?: number;

  /**
   * the most requests one batch carries, and the most blobs one `has` or
   * `put` of the store
   *
   * @defaultValue 1024
   */
  maxBatch?: number;

  /**
   * how long a request may wait for its answer, or for the next piece of the
   * answer's body, before it is given up as unanswered, in milliseconds;
   * `Infinity`, or anything above 2^31 - 1, for no limit
   *
   * A body sent is not timed: how long one takes depends on its size.
   *
   * @defaultValue 60000
   */
  requestTimeoutMs?: number;

  /**
   * where blobs are kept: document bodies, and the pages and copies the
   * offline library works on
   *
   * @defaultValue a {@link MemoryStore}
   */
  store?: Store;

  /**
   * where a library keeps its saved state
   *
   * @defaultValue a {@link MemoryState}
   */
  state?: StateStore;

  /**
   * opens the notification socket
   *
   * @defaultValue {@link connectWebSocket}, asking through `fetch` whether a
   *   handshake that failed was refused
   */
  connect?: Platform["connect"];
}

/** base backoff in milliseconds for a transient retry, doubled per attempt */
const TRANSIENT_BASE_MS = 200;

/** the longest a retry waits, whatever the server asks for */
const RETRY_WAIT_CAP_MS = 30_000;

/** the status the cloud answers when it wants a client to slow down */
const TOO_MANY_REQUESTS = 429;

/** the longest delay a timer keeps; a longer one fires at once */
const MAX_TIMER_MS = 2 ** 31 - 1;

/** waits `millis`, rejecting with `stop`'s reason as soon as it aborts */
function sleep(millis: number, stop?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (stop?.aborted === true) {
      reject(stop.reason);
      return;
    }
    const aborted = (): void => {
      clearTimeout(timer);
      reject(stop?.reason);
    };
    const timer = setTimeout(() => {
      stop?.removeEventListener("abort", aborted);
      resolve();
    }, millis);
    stop?.addEventListener("abort", aborted, { once: true });
  });
}

/** waits before retry `attempt`, for at least `atLeast` milliseconds */
function backoff(
  attempt: number,
  atLeast: number,
  stop: AbortSignal | undefined,
): Promise<void> {
  const capped = Math.min(TRANSIENT_BASE_MS * 2 ** attempt, RETRY_WAIT_CAP_MS);
  return sleep(
    Math.max(Math.random() * capped, Math.min(atLeast, RETRY_WAIT_CAP_MS)),
    stop,
  );
}

/** an abort that fires once `millis` pass without a call to `touch` */
interface IdleTimer {
  readonly signal: AbortSignal;
  touch(): void;
  end(): void;
}

/** an {@link IdleTimer}, or nothing for a limit too long to time */
function idleTimer(millis: number): IdleTimer | undefined {
  if (!(millis <= MAX_TIMER_MS)) {
    return undefined;
  }
  const controller = new AbortController();
  const expire = (): void => {
    controller.abort(
      new DOMException(`no answer for ${millis} ms`, "TimeoutError"),
    );
  };
  let timer = setTimeout(expire, millis);
  return {
    signal: controller.signal,
    touch() {
      clearTimeout(timer);
      timer = setTimeout(expire, millis);
    },
    end() {
      clearTimeout(timer);
    },
  };
}

function ignore(): void {}

/** how long an answer's `Retry-After` asks to wait, in milliseconds */
function retryAfter(response: Response): number {
  const asked = response.headers.get("retry-after");
  if (asked === null) {
    return 0;
  } else {
    const seconds = Number(asked);
    const millis = Number.isNaN(seconds)
      ? Date.parse(asked) - Date.now()
      : seconds * 1000;
    return Number.isNaN(millis) ? 0 : Math.max(millis, 0);
  }
}

/**
 * runs every task, at most `limit` at a time, and settles each in its own
 * place as `Promise.allSettled` does
 */
async function settleBounded<Value>(
  tasks: (() => Promise<Value>)[],
  limit: number,
): Promise<PromiseSettledResult<Value>[]> {
  const settled = new Array<PromiseSettledResult<Value>>(tasks.length);
  // one iterator shared by every worker, so each task is taken once
  const waiting = tasks.entries();
  async function work(): Promise<void> {
    for (const [index, task] of waiting) {
      [settled[index]] = await Promise.allSettled([task()]);
    }
  }
  const workers = Math.min(Math.max(limit, 1), tasks.length);
  await Promise.all(Array.from({ length: workers }, work));
  return settled;
}

/**
 * `node:crypto`'s one-shot `hash` where the runtime has it, as node and bun
 * do, looked up at run time so a browser bundle imports nothing of node
 */
const nodeHash = (
  (
    globalThis as {
      process?: { getBuiltinModule?: (id: string) => unknown };
    }
  ).process?.getBuiltinModule?.("node:crypto") as
    | Partial<Pick<typeof import("node:crypto"), "hash">>
    | undefined
)?.hash;

/** the hex sha-256 of no bytes */
const EMPTY_SHA256 =
  "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/**
 * the hex sha-256 of `bytes`, from `node:crypto` where there is one, since for
 * a small body it is several times faster than `crypto.subtle`
 */
async function sha256Hex(bytes: Uint8Array): Promise<string> {
  if (nodeHash === undefined) {
    return toHex(
      new Uint8Array(
        await crypto.subtle.digest("SHA-256", bytes as BufferSource),
      ),
    );
  } else {
    return nodeHash("sha256", bytes, "hex");
  }
}

// copied into the module a chunk at a time, so a large body never sits in its memory
const CRC_CHUNK = 1 << 16;

/** the crc32c of `bytes`, unsigned */
export function crc32c(bytes: Uint8Array): number {
  let crc = 0;
  for (let at = 0; at < bytes.length; at += CRC_CHUNK) {
    crc = crc32cAppend(crc, bytes.subarray(at, at + CRC_CHUNK));
  }
  return crc;
}

/** the hashes of `bytes`: the runtime's sha-256 and the core's crc32c */
export async function hashBytes(bytes: Uint8Array): Promise<BodyHashes> {
  return {
    sha256: await sha256Hex(bytes),
    crc32c: crc32c(bytes),
    size: bytes.length,
  };
}

async function bytesOf(body: Blob | Uint8Array): Promise<Uint8Array> {
  return body instanceof Uint8Array
    ? body
    : new Uint8Array(await body.arrayBuffer());
}

function isHashed(body: Body): body is Extract<Body, { hashes: BodyHashes }> {
  return "hashes" in body && "body" in body;
}

/**
 * a {@link Platform} made of `fetch`, the runtime's sha-256 (`node:crypto`
 * where there is one, `crypto.subtle` in a browser), a {@link Store} and
 * `WebSocket`
 *
 * A batch goes out a few requests at a time, each retried, answered or failed
 * on its own, and each answer's body hashed as it arrives. A body is read
 * whole to be hashed, and a download is stored only once all of it has
 * arrived. Replace a part with an option; any other method by spreading the
 * result and overriding it. A {@link Client} builds one from its own options
 * unless given a whole `platform`.
 *
 * @throws RangeError if `maxTransientRetries` is not an integer from 0, or
 * `concurrency` or `maxBatch` one from 1, to 2^32 - 1, or if
 * `requestTimeoutMs` is below 0 or not a number
 *
 * @example
 * ```ts
 * const platform = fetchPlatform({
 *   store: await IndexedDbStore.open(device.account),
 * });
 * const client = new Client(device, {
 *   platform: {
 *     ...platform,
 *     upload: (request, source) => {
 *       console.log("uploading to", request.url);
 *       return platform.upload(request, source);
 *     },
 *   },
 * });
 * ```
 */
export function fetchPlatform(options: PlatformOptions = {}): Platform {
  const {
    fetch: fetcher,
    maxTransientRetries = 3,
    concurrency = 32,
    maxBatch,
    requestTimeoutMs = 60_000,
    store = new MemoryStore(),
    state = new MemoryState(),
  } = options;
  integer(maxTransientRetries, "a retry count");
  integer(concurrency, "a concurrency", [1, U32_MAX]);
  optionalInteger(maxBatch, "a batch size", [1, U32_MAX]);
  if (typeof requestTimeoutMs !== "number") {
    throw new TypeError(
      `a timeout is a number, not ${typeof requestTimeoutMs}`,
    );
  } else if (!(requestTimeoutMs >= 0)) {
    throw new RangeError(`a timeout is from 0, not ${requestTimeoutMs}`);
  }
  const send: FetchFunction =
    fetcher ?? ((url, init) => globalThis.fetch(url, init));
  const connect: Platform["connect"] =
    options.connect ??
    (({ url, headers }) => connectWebSocket(url, headers, send));

  /**
   * sends `request` and reads its answer with `read`, retrying a network
   * failure, one while the answer arrives, a 5xx or a 429 while the request
   * allows; each try is given up after `idleMs` without a byte arriving
   */
  async function sendRetrying<Value>(
    { method, url, headers, retryable }: PlatformRequest,
    body: BodyInit | undefined,
    read: (response: Response, touch: () => void) => Promise<Value>,
    idleMs: number = Number.POSITIVE_INFINITY,
    stop?: AbortSignal,
  ): Promise<Value> {
    for (let attempt = 0; ; attempt += 1) {
      stop?.throwIfAborted();
      const retriesLeft = retryable && attempt < maxTransientRetries;
      const idle = idleTimer(idleMs);
      const signals = [
        ...(idle === undefined ? [] : [idle.signal]),
        ...(stop === undefined ? [] : [stop]),
      ];
      let wait = 0;
      try {
        const response = await send(url, {
          method,
          headers,
          body,
          ...(signals.length > 0 ? { signal: AbortSignal.any(signals) } : {}),
        });
        const { status } = response;
        if (retriesLeft && (status >= 500 || status === TOO_MANY_REQUESTS)) {
          // an answer nobody reads would otherwise hold its connection
          void response.body?.cancel().catch(() => undefined);
          wait = retryAfter(response);
        } else {
          return await read(response, idle?.touch ?? ignore);
        }
      } catch (error) {
        if (!retriesLeft || stop?.aborted === true) {
          throw error;
        }
      } finally {
        idle?.end();
      }
      await backoff(attempt, wait, stop);
    }
  }

  async function answered(response: Response): Promise<PlatformResponse> {
    return {
      status: response.status,
      body: new Uint8Array(await response.arrayBuffer()),
    };
  }

  /** what `source` names: the store's blob, or the body handed in */
  async function resolve(source: BodySource): Promise<Blob | Uint8Array> {
    if (typeof source === "string") {
      const held = await platform.store.get(source);
      if (held === undefined) {
        throw Object.assign(
          new UnavailableError(`the store does not hold ${source}`),
          { hash: source },
        );
      } else {
        return held;
      }
    } else if (isHashed(source)) {
      return source.body;
    } else {
      return source;
    }
  }

  const platform: Platform = {
    store,
    state,
    connect,
    ...(maxBatch === undefined ? {} : { maxBatch }),

    sendMany(
      requests: PlatformRequest[],
    ): Promise<PromiseSettledResult<HashedResponse>[]> {
      return settleBounded(
        requests.map((request) => async () => {
          const { status, body } = await sendRetrying(
            request,
            request.body as BodyInit | undefined,
            async (response, touch) => {
              if (request.statusOnly) {
                void response.body?.cancel().catch(() => undefined);
                return { status: response.status, body: undefined };
              } else {
                const bytes = await arriving(response, touch);
                return { status: response.status, body: bytes };
              }
            },
            requestTimeoutMs,
          );
          return body === undefined
            ? { status, body: new Uint8Array(), sha256: EMPTY_SHA256 }
            : { status, body, sha256: await sha256Hex(body) };
        }),
        concurrency,
      );
    },

    async upload(
      request: PlatformRequest,
      source: BodySource,
    ): Promise<PlatformResponse> {
      const body = await resolve(source);
      return await sendRetrying(request, body as BodyInit, answered);
    },

    async download(
      request: PlatformRequest,
      received: (bytes: number) => void,
      signal: AbortSignal,
    ): Promise<Stored | PlatformResponse> {
      const { status, body } = await sendRetrying(
        request,
        undefined,
        async (response, touch) => ({
          status: response.status,
          body: await arriving(
            response,
            response.ok
              ? (bytes) => {
                  touch();
                  received(bytes);
                }
              : touch,
          ),
        }),
        requestTimeoutMs,
        signal,
      );
      if (status >= 200 && status < 300) {
        const sha256 = await sha256Hex(body);
        await platform.store.put([[sha256, body]]);
        return { size: body.length, sha256 };
      } else {
        return { status, body };
      }
    },

    async hash(source: BodySource): Promise<BodyHashes> {
      if (typeof source !== "string" && isHashed(source)) {
        return source.hashes;
      } else {
        return await hashBytes(await bytesOf(await resolve(source)));
      }
    },

    async keep(body: Body): Promise<BodyHashes> {
      const bytes = await bytesOf(isHashed(body) ? body.body : body);
      // hashed here whatever came with it, since the hash is where it is stored
      const hashes = await hashBytes(bytes);
      const [held] = await platform.store.has([hashes.sha256]);
      if (!held) {
        await platform.store.put([[hashes.sha256, bytes]]);
      }
      return hashes;
    },
  };
  return platform;
}

/** the whole of a response's body, calling `received` with its bytes so far as each piece arrives */
async function arriving(
  response: Response,
  received: (bytes: number) => void,
): Promise<Uint8Array> {
  received(0);
  if (response.body === null) {
    return new Uint8Array(0);
  }
  const pieces: Uint8Array[] = [];
  let arrived = 0;
  const reader = response.body.getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) {
      break;
    }
    pieces.push(value);
    arrived += value.length;
    received(arrived);
  }
  const whole = new Uint8Array(arrived);
  let at = 0;
  for (const piece of pieces) {
    whole.set(piece, at);
    at += piece.length;
  }
  return whole;
}

/** the part of `chrome.declarativeNetRequest` {@link SocketAuthorization} uses */
export interface SessionRules {
  /** takes out the rules with these ids, then adds the given ones */
  updateSessionRules(update: {
    removeRuleIds?: number[];
    addRules?: unknown[];
  }): Promise<void>;
}

/** the id of the session rule {@link SocketAuthorization} installs unless told another */
const SOCKET_RULE_ID = 0x726d;

interface ExtensionApi {
  declarativeNetRequest?: SessionRules;
  runtime?: { id?: string };
}

/** the rule for this extension's own sockets, in a Chrome extension allowed to set one */
function ownSocketAuthorization(): SocketAuthorization | undefined {
  const { chrome } = globalThis as { chrome?: ExtensionApi };
  const rules = chrome?.declarativeNetRequest;
  return rules === undefined
    ? undefined
    : new SocketAuthorization(rules, { initiator: chrome?.runtime?.id });
}

/**
 * the headers a Chrome extension's notification socket is opened with, which
 * a browser's `WebSocket` cannot set itself: a `declarativeNetRequest`
 * session rule adds them to the websocket requests of one host
 *
 * The manifest needs the `declarativeNetRequestWithHostAccess` permission and
 * the notification host among its `host_permissions`, as
 * `https://eu.tectonic.remarkable.com/*`.
 */
export class SocketAuthorization {
  readonly #rules: SessionRules;
  readonly #ruleId: number;
  readonly #initiator: string | undefined;

  /**
   * @param rules - `chrome.declarativeNetRequest`
   * @param options - `ruleId`, the id the rule goes under, if the default is
   *   taken; and `initiator`, `chrome.runtime.id`, to leave the sockets pages
   *   open to the same host alone
   */
  constructor(
    rules: SessionRules,
    {
      ruleId = SOCKET_RULE_ID,
      initiator,
    }: { ruleId?: number; initiator?: string | undefined } = {},
  ) {
    this.#rules = rules;
    this.#ruleId = ruleId;
    this.#initiator = initiator;
  }

  /**
   * add `headers` to every websocket request to the host of `url`, replacing
   * what was installed before; call again whenever the session token changes
   */
  async install(url: string, headers: [string, string][]): Promise<void> {
    await this.#rules.updateSessionRules({
      removeRuleIds: [this.#ruleId],
      addRules: [
        {
          id: this.#ruleId,
          priority: 1,
          action: {
            type: "modifyHeaders",
            requestHeaders: headers.map(([header, value]) => ({
              header,
              operation: "set",
              value,
            })),
          },
          condition: {
            urlFilter: `||${new URL(url).host}/`,
            resourceTypes: ["websocket"],
            ...(this.#initiator === undefined
              ? {}
              : { initiatorDomains: [this.#initiator] }),
          },
        },
      ],
    });
  }

  /** take the rule out, when signing out */
  async remove(): Promise<void> {
    await this.#rules.updateSessionRules({ removeRuleIds: [this.#ruleId] });
  }
}

/**
 * remove the rule {@link connectWebSocket} installed in a Chrome extension,
 * when signing out; does nothing anywhere else
 */
export async function removeSocketAuthorization(): Promise<void> {
  await ownSocketAuthorization()?.remove();
}

type SocketConstructor = new (
  url: string,
  options?: { headers: Record<string, string> },
) => WebSocket;

/**
 * a socket opened with `headers`, as node, bun and deno open one, or
 * `undefined` where `WebSocket` takes none: a browser's reads its second
 * argument as protocols, and throws for one that is not a list of names
 */
function socketWithHeaders(
  url: string,
  headers: [string, string][],
): WebSocket | undefined {
  const Socket = WebSocket as unknown as SocketConstructor;
  try {
    return new Socket(url, { headers: Object.fromEntries(headers) });
  } catch {
    return undefined;
  }
}

let lastAuthorized: Promise<unknown> = Promise.resolve();

/**
 * runs `open` once every earlier one has finished: the rule that authorizes a
 * socket is one for the whole host, so two handshakes at once would both go
 * out with whichever headers were installed last
 */
function oneAtATime<Value>(open: () => Promise<Value>): Promise<Value> {
  const opened = lastAuthorized.then(open, open);
  lastAuthorized = opened.catch(() => undefined);
  return opened;
}

/** the status a refused session token comes back with */
const UNAUTHORIZED = 401;

/**
 * the answer that says a session is refused, if the host a socket did not open
 * to gives one to a request carrying the same `headers`
 *
 * The request is for the root pointer, the smallest thing the host serves
 * behind the same authorization as the socket.
 */
async function refusal(
  url: string,
  headers: [string, string][],
  send: FetchFunction,
): Promise<PlatformResponse | undefined> {
  const root = new URL(url);
  root.protocol = root.protocol === "ws:" ? "http:" : "https:";
  root.pathname = "/sync/v4/root";
  root.search = "";
  let response: Response;
  try {
    response = await send(root.href, {
      method: "GET",
      headers: Object.fromEntries(headers),
    });
  } catch {
    return undefined;
  }
  return response.status === UNAUTHORIZED
    ? {
        status: response.status,
        body: new Uint8Array(await response.arrayBuffer()),
      }
    : undefined;
}

/**
 * open a websocket with the runtime's own `WebSocket`
 *
 * Node, bun and deno send `headers` with the handshake. A browser cannot, so
 * in a Chrome extension a {@link SocketAuthorization} rule is installed first,
 * again on every open so a new session token is picked up, and one handshake
 * at a time so each goes out with its own; in a page, the socket opens
 * without them and the account refuses it.
 *
 * No runtime says how a handshake was refused. So when one fails, the host is
 * asked once for the root pointer with the same `headers`: if it answers 401
 * the session is refused, and this resolves with that answer, which ends the
 * notifications rather than having the handshake tried again. Anything else
 * rejects, and is tried again.
 *
 * @param fetch - the function that request goes through, the global `fetch`
 *   if omitted
 */
export async function connectWebSocket(
  url: string,
  headers: [string, string][],
  fetch: FetchFunction = (input, init) => globalThis.fetch(input, init),
): Promise<PlatformSocket | PlatformResponse> {
  const withHeaders = socketWithHeaders(url, headers);
  const authorization =
    withHeaders === undefined ? ownSocketAuthorization() : undefined;
  try {
    if (withHeaders !== undefined) {
      return await openedSocket(withHeaders);
    } else if (authorization === undefined) {
      return await openedSocket(new WebSocket(url));
    } else {
      return await oneAtATime(async () => {
        await authorization.install(url, headers);
        return await openedSocket(new WebSocket(url));
      });
    }
  } catch (error) {
    const refused = await refusal(url, headers, fetch);
    if (refused === undefined) {
      throw error;
    } else {
      return refused;
    }
  }
}

/** how many messages {@link openedSocket} holds for a reader that has fallen behind */
const UNREAD_MESSAGES = 256;

/**
 * `socket` as the core reads one, once it is open
 *
 * Messages nobody has read yet are held, the newest 256 of them: a
 * notification says only that the account changed, so an older one a reader
 * never got to tells it nothing the newer ones do not.
 */
export function openedSocket(socket: WebSocket): Promise<PlatformSocket> {
  socket.binaryType = "arraybuffer";
  const arrived: (string | Uint8Array | null | Error)[] = [];
  let waiting: (() => void) | undefined;
  const push = (message: string | Uint8Array | null | Error) => {
    if (arrived.length >= UNREAD_MESSAGES) {
      arrived.shift();
    }
    arrived.push(message);
    waiting?.();
  };
  socket.addEventListener("message", ({ data }: MessageEvent) => {
    push(typeof data === "string" ? data : new Uint8Array(data as ArrayBuffer));
  });
  socket.addEventListener("close", () => {
    push(null);
  });
  const reading: PlatformSocket = {
    async receive(): Promise<string | Uint8Array | null> {
      while (arrived.length === 0) {
        await new Promise<void>((resolve) => {
          waiting = resolve;
        });
      }
      const message = arrived.shift() ?? null;
      if (message instanceof Error) {
        throw message;
      } else {
        return message;
      }
    },
    close(): void {
      socket.close();
    },
  };
  return new Promise((resolve, reject) => {
    let settled = false;
    socket.addEventListener("open", () => {
      settled = true;
      resolve(reading);
    });
    socket.addEventListener("error", () => {
      const error = new Error("the notification socket failed");
      if (settled) {
        push(error);
      } else {
        settled = true;
        reject(error);
      }
    });
    socket.addEventListener("close", () => {
      if (!settled) {
        settled = true;
        reject(new Error("the notification socket closed before it opened"));
      }
    });
  });
}
