import type { Store } from "../wasm/rmapi_wasm.js";
import type { AccountId } from "./auth.js";

/**
 * a {@link Store} in memory, gone when the process is; for node, bun and tests
 *
 * A blob is held as it was handed over, not copied.
 */
export class MemoryStore implements Store {
  /** the blobs held, by hash */
  readonly blobs = new Map<string, Uint8Array>();

  /** whether each blob is held, in the order asked */
  async has(hashes: string[]): Promise<boolean[]> {
    return hashes.map((hash) => this.blobs.has(hash));
  }

  /** a blob, or `undefined` if it is not held */
  async get(hash: string): Promise<Uint8Array | undefined> {
    return this.blobs.get(hash);
  }

  /** stores every blob under its hash */
  async put(blobs: [string, Uint8Array][]): Promise<void> {
    for (const [hash, bytes] of blobs) {
      this.blobs.set(hash, bytes);
    }
  }

  /** deletes every blob `keep` does not name */
  async retain(keep: string[]): Promise<void> {
    const kept = new Set(keep);
    for (const hash of this.blobs.keys()) {
      if (!kept.has(hash)) {
        this.blobs.delete(hash);
      }
    }
  }
}

/**
 * the result of an IndexedDB request, once it succeeds
 *
 * @internal
 */
export function done<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => {
      resolve(request.result);
    };
    request.onerror = () => {
      reject(request.error);
    };
  });
}

/**
 * the deletion of a database, once it is done or waits only on connections
 * other pages hold, which it outlasts
 *
 * @internal
 */
export function deleted(request: IDBOpenDBRequest): Promise<void> {
  return new Promise((resolve, reject) => {
    request.onsuccess = request.onblocked = () => {
      resolve();
    };
    request.onerror = () => {
      reject(request.error);
    };
  });
}

/**
 * a database of an account's opened by name, which can be opened again after
 * it is deleted
 *
 * @internal
 */
export interface OwnedDatabase {
  /** the database's name */
  name: string;
  /** the factory it was opened from */
  factory: IDBFactory;
  /** open it, making it if it is not there */
  open: () => Promise<IDBDatabase>;
}

/**
 * a {@link Store} in IndexedDB, for a browser: each call is one transaction,
 * so a batch is stored whole or not at all
 *
 * One opened with {@link IndexedDbStore.open | `open`} is the account's own
 * database, which a `retain` that keeps nothing, as on signing out, deletes.
 */
export class IndexedDbStore implements Store {
  #db: IDBDatabase | undefined;
  readonly #name: string;
  #owned: OwnedDatabase | undefined;

  /**
   * @param db - an open database
   * @param name - the object store blobs go in, by hash, with no key path
   */
  constructor(db: IDBDatabase, name: string = "blobs") {
    this.#db = db;
    this.#name = name;
  }

  /**
   * open the database of `account`'s blobs, `rmapi-blobs-` and the account's
   * {@link AccountId.storageName | `storageName`}, making it if it is not there
   */
  static async open(
    account: AccountId,
    factory: IDBFactory = indexedDB,
  ): Promise<IndexedDbStore> {
    const name = `rmapi-blobs-${account.storageName}`;
    const open = async (): Promise<IDBDatabase> => {
      const request = factory.open(name, 1);
      request.onupgradeneeded = () => {
        request.result.createObjectStore("blobs");
      };
      return await done(request);
    };
    const store = new IndexedDbStore(await open());
    store.#owned = { name, factory, open };
    return store;
  }

  /** runs `body` in one transaction, resolving once it has committed */
  async #transact<T>(
    mode: IDBTransactionMode,
    body: (blobs: IDBObjectStore) => Promise<T>,
  ): Promise<T> {
    this.#db ??= await (this.#owned as OwnedDatabase).open();
    const transaction = this.#db.transaction(this.#name, mode);
    const committed = new Promise<void>((resolve, reject) => {
      transaction.oncomplete = () => {
        resolve();
      };
      transaction.onerror = transaction.onabort = () => {
        reject(transaction.error);
      };
    });
    const [result] = await Promise.all([
      body(transaction.objectStore(this.#name)),
      committed,
    ]);
    return result;
  }

  /** whether each blob is held, in the order asked */
  async has(hashes: string[]): Promise<boolean[]> {
    return await this.#transact("readonly", async (blobs) => {
      const counts = await Promise.all(
        hashes.map((hash) => done(blobs.count(hash))),
      );
      return counts.map((count) => count > 0);
    });
  }

  /** a blob, or `undefined` if it is not held */
  async get(hash: string): Promise<Uint8Array | undefined> {
    return await this.#transact("readonly", async (blobs) => {
      const found: unknown = await done(blobs.get(hash));
      return found instanceof Uint8Array ? found : undefined;
    });
  }

  /** stores every blob under its hash, all of them or none */
  async put(blobs: [string, Uint8Array][]): Promise<void> {
    await this.#transact("readwrite", async (store) => {
      await Promise.all(
        blobs.map(([hash, bytes]) => done(store.put(bytes, hash))),
      );
    });
  }

  /**
   * deletes every blob `keep` does not name, and the account's database when
   * it keeps nothing
   */
  async retain(keep: string[]): Promise<void> {
    const kept = new Set(keep);
    await this.#transact("readwrite", async (blobs) => {
      const hashes = await done(blobs.getAllKeys());
      await Promise.all(
        hashes
          .filter((hash) => typeof hash !== "string" || !kept.has(hash))
          .map((hash) => done(blobs.delete(hash))),
      );
    });
    if (kept.size === 0 && this.#owned !== undefined) {
      this.#db?.close();
      this.#db = undefined;
      await deleted(this.#owned.factory.deleteDatabase(this.#owned.name));
    }
  }
}
