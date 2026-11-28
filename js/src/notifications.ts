import type { wasm } from "./wasm.js";

/** the kind of a notification */
export type SyncEventKind = "syncComplete";

/** what another device's sync says */
export interface SyncEventAttributes {
  /** the kind of event */
  event: SyncEventKind;
  /** the device that synced, a tablet's serial or a client's registered id */
  sourceDeviceId: string;
  /** the account that synced, as an auth0 id */
  auth0UserId: string;
  /** the user's id, if sent */
  userId?: string;
  /** the event's type, if sent */
  eventType?: string;
  /** the event's version, if sent */
  eventVersion?: string;
  /** the organization's id, if sent */
  orgId?: string;
  /** the attributes the core does not read */
  extra: Record<string, unknown>;
}

/** a sync the account announced */
export class SyncEvent {
  /** what happened */
  readonly attributes: SyncEventAttributes;
  /** the notification's id, if sent */
  readonly messageId?: string;
  /** the keys the core does not read */
  readonly extra: Record<string, unknown>;

  private constructor({
    attributes,
    messageId,
    extra,
  }: Pick<SyncEvent, "attributes" | "messageId" | "extra">) {
    this.attributes = attributes;
    if (messageId !== undefined) {
      this.messageId = messageId;
    }
    this.extra = extra;
  }

  /** whether the device `device` synced, as a client's own writes show */
  isFrom(device: string): boolean {
    return this.attributes.sourceDeviceId === device;
  }
}

const newSyncEvent = SyncEvent as unknown as new (
  raw: Pick<SyncEvent, "attributes" | "messageId" | "extra">,
) => SyncEvent;

/** what the account's notifications give */
export type Notification =
  | {
      /** a device finished syncing */
      kind: "synced";
      /** the sync */
      event: SyncEvent;
    }
  | {
      /**
       * the socket opened again after the last one ended, so a sync in
       * between may have been missed; read the account again
       */
      kind: "reconnected";
    };

type RawNotification =
  | {
      kind: "synced";
      event: Pick<SyncEvent, "attributes" | "messageId" | "extra">;
    }
  | { kind: "reconnected" };

/**
 * the account's notifications, read with `for await`
 *
 * Nothing is opened until the first is asked for. A socket that ends is
 * opened again, waiting longer after each failure, and then gives a
 * `"reconnected"` notification. A refused session rejects with an
 * `UnauthorizedError`, as does the next read once the client's library signs
 * out, and a socket the account refuses for a reason no retry would change
 * rejects with a `ResponseError`; iterating again starts over. Leaving the
 * loop, or disposing of it with `await using`, closes the socket.
 *
 * @example
 * ```ts
 * await using notifications = client.notifications();
 * for await (const notification of notifications) {
 *   if (
 *     notification.kind === "reconnected" ||
 *     !notification.event.isFrom(client.deviceId)
 *   ) {
 *     await library.sync();
 *   }
 * }
 * ```
 */
export class Notifications
  implements AsyncIterable<Notification>, AsyncDisposable
{
  readonly #stream: wasm.Notifications;
  #closed = false;

  private constructor(stream: wasm.Notifications) {
    this.#stream = stream;
  }

  async #next(): Promise<IteratorResult<Notification, undefined>> {
    const raw = this.#closed
      ? null
      : ((await this.#stream.next()) as RawNotification | null);
    if (raw === null) {
      return { done: true, value: undefined };
    } else if (raw.kind === "synced") {
      return {
        done: false,
        value: { kind: "synced", event: new newSyncEvent(raw.event) },
      };
    } else {
      return { done: false, value: raw };
    }
  }

  /** every notification, until closed */
  [Symbol.asyncIterator](): AsyncIterator<Notification, undefined> {
    return {
      next: () => this.#next(),
      return: async () => {
        await this[Symbol.asyncDispose]();
        return { done: true, value: undefined };
      },
    };
  }

  /** close the socket and end an iteration that is waiting */
  async [Symbol.asyncDispose](): Promise<void> {
    if (!this.#closed) {
      this.#closed = true;
      await this.#stream.close();
      this.#stream.free();
    }
  }
}

/** @internal */
export const newNotifications = Notifications as unknown as new (
  stream: wasm.Notifications,
) => Notifications;
