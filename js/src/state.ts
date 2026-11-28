import type { SavedState, StateStore } from "../wasm/rmapi_wasm.js";
import type { AccountId } from "./auth.js";
import { deleted, done, type OwnedDatabase } from "./store.js";

/** a {@link StateStore} in memory, gone when the process is; for tests */
export class MemoryState implements StateStore {
  #snapshot: Uint8Array | undefined;
  #records: Uint8Array[] = [];

  /** adds the records after those held */
  async append(records: Uint8Array[]): Promise<void> {
    this.#records.push(...records);
  }

  /** replaces everything held with this snapshot and no records */
  async replace(snapshot: Uint8Array): Promise<void> {
    this.#snapshot = snapshot;
    this.#records = [];
  }

  /** everything held */
  async load(): Promise<SavedState> {
    return this.#snapshot === undefined
      ? { records: [...this.#records] }
      : { snapshot: this.#snapshot, records: [...this.#records] };
  }

  /** removes everything held */
  async clear(): Promise<void> {
    this.#snapshot = undefined;
    this.#records = [];
  }
}

const SNAPSHOT = "snapshot";

/**
 * a {@link StateStore} in IndexedDB, for a browser: the snapshot under one
 * key and the records under increasing keys, each call one transaction
 *
 * One opened with {@link IndexedDbState.open | `open`} is the account's own
 * database, which `clear`, as on signing out, deletes.
 */
export class IndexedDbState implements StateStore {
  #db: IDBDatabase | undefined;
  readonly #snapshots: string;
  readonly #records: string;
  #owned: OwnedDatabase | undefined;

  /**
   * @param db - an open database
   * @param snapshots - the object store the snapshot goes in, with no key path
   * @param records - the object store records go in, with an auto-incremented key
   */
  constructor(
    db: IDBDatabase,
    snapshots: string = "snapshot",
    records: string = "records",
  ) {
    this.#db = db;
    this.#snapshots = snapshots;
    this.#records = records;
  }

  /**
   * open the database of `account`'s saved state, `rmapi-state-` and the
   * account's {@link AccountId.storageName | `storageName`}, making it if it
   * is not there
   */
  static async open(
    account: AccountId,
    factory: IDBFactory = indexedDB,
  ): Promise<IndexedDbState> {
    const name = `rmapi-state-${account.storageName}`;
    const open = async (): Promise<IDBDatabase> => {
      const request = factory.open(name, 1);
      request.onupgradeneeded = () => {
        request.result.createObjectStore("snapshot");
        request.result.createObjectStore("records", { autoIncrement: true });
      };
      return await done(request);
    };
    const state = new IndexedDbState(await open());
    state.#owned = { name, factory, open };
    return state;
  }

  async #transact<T>(
    mode: IDBTransactionMode,
    body: (snapshots: IDBObjectStore, records: IDBObjectStore) => Promise<T>,
  ): Promise<T> {
    this.#db ??= await (this.#owned as OwnedDatabase).open();
    const transaction = this.#db.transaction(
      [this.#snapshots, this.#records],
      mode,
    );
    const committed = new Promise<void>((resolve, reject) => {
      transaction.oncomplete = () => {
        resolve();
      };
      transaction.onerror = transaction.onabort = () => {
        reject(transaction.error);
      };
    });
    const [result] = await Promise.all([
      body(
        transaction.objectStore(this.#snapshots),
        transaction.objectStore(this.#records),
      ),
      committed,
    ]);
    return result;
  }

  /** adds the records after those held */
  async append(records: Uint8Array[]): Promise<void> {
    await this.#transact("readwrite", async (_snapshots, held) => {
      await Promise.all(records.map((record) => done(held.add(record))));
    });
  }

  /** replaces everything held with this snapshot and no records */
  async replace(snapshot: Uint8Array): Promise<void> {
    await this.#transact("readwrite", async (snapshots, records) => {
      await Promise.all([
        done(snapshots.put(snapshot, SNAPSHOT)),
        done(records.clear()),
      ]);
    });
  }

  /** everything held */
  async load(): Promise<SavedState> {
    return await this.#transact("readonly", async (snapshots, records) => {
      const [snapshot, held] = await Promise.all([
        done(snapshots.get(SNAPSHOT)) as Promise<unknown>,
        done(records.getAll()) as Promise<unknown[]>,
      ]);
      const kept = held.filter(
        (record): record is Uint8Array => record instanceof Uint8Array,
      );
      return snapshot instanceof Uint8Array
        ? { snapshot, records: kept }
        : { records: kept };
    });
  }

  /** removes everything held, and the account's database */
  async clear(): Promise<void> {
    await this.#transact("readwrite", async (snapshots, records) => {
      await Promise.all([done(snapshots.clear()), done(records.clear())]);
    });
    if (this.#owned !== undefined) {
      this.#db?.close();
      this.#db = undefined;
      await deleted(this.#owned.factory.deleteDatabase(this.#owned.name));
    }
  }
}
