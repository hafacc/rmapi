/**
 * the Rust core's in-memory cloud, with its checks off, behind a `fetch`, for
 * the benchmarks
 *
 * The account is the cloud's sample account, which the Rust benchmarks seed
 * too. Given a {@link Network}, every request also takes as long as it would
 * over one: a jittered round trip, the time its bytes take at the bandwidth,
 * and a wait for one of a limited number of connections.
 *
 * What the cloud takes to answer is counted in {@link cloudMs}.
 *
 * Nothing here touches the cloud's module until a cloud is made, so a runtime
 * loads it first with {@link initCloud}, by url or from disk, as it loads the
 * core's.
 */

import { FakeCloud } from "../src/fake-cloud.js";
import type {
  PlatformRequest,
  PlatformResponse,
  PlatformSocket,
} from "../src/lazy.js";

export { initCloud } from "../src/cloud-wasm.js";
export { sessionToken, testHosts } from "../src/fake-cloud.js";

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

let answeringMs = 0;

/**
 * how long every {@link BenchCloud} has spent answering requests, in
 * milliseconds, which the benchmarks take off their times so that they measure
 * the package alone; the cloud answers on the one JavaScript thread, so this
 * is processor time too
 */
export function cloudMs(): number {
  return answeringMs;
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

/** a {@link FakeCloud} with its checks off, whose requests take as long as {@link BenchCloud.network} says */
export class BenchCloud {
  /** the account, to seed, break and read back */
  readonly cloud = new FakeCloud({ checks: false });
  /** called on every request, for sampling memory while the client works */
  onRequest: () => void = () => {};
  /** the connection requests travel over; none unless set */
  network: Network | undefined = undefined;
  #jitter = 0x9e3779b9;
  #inFlight = 0;
  #queued: (() => void)[] = [];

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

  /** an account of `items`: a tenth folders, half pdfs, the rest notebooks of one to three of `pages` */
  static seed({ items, pages }: AccountShape): BenchCloud {
    const bench = new BenchCloud();
    bench.cloud.seeding().sampleAccount(items, pages).put();
    return bench;
  }

  /** adds a notebook holding `pages`, each a page id and its `.rm` file, and gives its id */
  addNotebook(pages: readonly (readonly [string, Uint8Array])[]): string {
    const id = this.cloud.newItemId();
    this.cloud
      .seeding()
      .notebook(
        id,
        "drawn",
        pages.map(([page, rm]) => ({ id: page, rm })),
      )
      .put();
    return id;
  }

  /** opens a notification socket, whose messages each arrive half a round trip late */
  readonly connect = async (
    request: PlatformRequest,
  ): Promise<PlatformSocket | PlatformResponse> => {
    await this.#travel(0);
    const start = performance.now();
    // the cloud answers before the promise is first awaited
    const answer = this.cloud.connect(request);
    answeringMs += performance.now() - start;
    const opened = await answer;
    if ("status" in opened) {
      return opened;
    } else {
      return {
        receive: async () => {
          const message = await opened.receive();
          if (this.network !== undefined) {
            await wait(this.#roundTrip(this.network) / 2);
          }
          return message;
        },
        close: () => opened.close(),
      };
    }
  };

  /** the account's http, as a client's `fetch`, waiting on the network */
  readonly fetch = async (
    url: string | URL,
    init: RequestInit = {},
  ): Promise<Response> => {
    this.onRequest();
    const body =
      init.body === undefined || init.body === null
        ? undefined
        : init.body instanceof Uint8Array
          ? init.body
          : new Uint8Array(await new Response(init.body).arrayBuffer());
    const start = performance.now();
    const answered = this.cloud.answer({
      method: (init.method ?? "GET").toUpperCase() as PlatformRequest["method"],
      url: url.toString(),
      // a platform sends pairs already, which the cloud matches without regard to case
      headers: Array.isArray(init.headers)
        ? (init.headers as [string, string][])
        : [...new Headers(init.headers)],
      body,
      retryable: false,
      statusOnly: false,
    });
    const response = new Response(answered.body as BodyInit, {
      status: answered.status,
    });
    answeringMs += performance.now() - start;
    await this.#travel((body?.length ?? 0) + answered.body.length);
    return response;
  };
}
