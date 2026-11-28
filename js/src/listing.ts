import type { RmapiError } from "./errors.js";
import {
  type Content,
  type Metadata,
  type MetadataView,
  newMetadata,
  wrapContent,
} from "./files.js";
import { type ItemKind, type ItemRef, makeRef, type TypedRef } from "./refs.js";
import { KIND, Reader, ViewList } from "./views.js";
import type { wasm } from "./wasm.js";

const HEADER = 16;
const ITEM = 152;

const KINDS: readonly ItemKind[] = ["folder", "document", "template"];

function number(value: number): number | undefined {
  return Number.isNaN(value) ? undefined : value;
}

/** the fields of one listed `.metadata`, read from the buffer */
class ListedFields implements MetadataView {
  readonly #reader: Reader;
  readonly #at: number;

  constructor(reader: Reader, at: number) {
    this.#reader = reader;
    this.#at = at;
  }

  get name(): string {
    return this.#reader.text(this.#at + 64) ?? "";
  }

  get parent(): string {
    switch (this.#reader.u8(this.#at + 137)) {
      case 0:
        return "";
      case 1:
        return "trash";
      default:
        return this.#reader.itemId(this.#at + 48);
    }
  }

  get starred(): boolean {
    return this.#reader.u8(this.#at + 138) === 1;
  }

  get kind(): ItemKind {
    return KINDS[this.#reader.u8(this.#at + 136)] ?? "document";
  }

  get lastModified(): number {
    return this.#reader.u64(this.#at + 72);
  }

  #time(at: number, bit: number): number | undefined {
    return (this.#reader.u8(this.#at + 144) & bit) === 0
      ? undefined
      : this.#reader.u64(this.#at + at);
  }

  get createdTime(): number | undefined {
    return this.#time(80, 1);
  }

  get lastOpened(): number | undefined {
    return this.#time(88, 2);
  }

  get lastOpenedPage(): number | undefined {
    return number(this.#reader.f64(this.#at + 120));
  }

  get deleted(): boolean | undefined {
    return this.#reader.flag(this.#at + 139);
  }

  get metadataModified(): boolean | undefined {
    return this.#reader.flag(this.#at + 140);
  }

  get modified(): boolean | undefined {
    return this.#reader.flag(this.#at + 141);
  }

  get synced(): boolean | undefined {
    return this.#reader.flag(this.#at + 142);
  }

  get isNew(): boolean | undefined {
    return this.#reader.flag(this.#at + 143);
  }

  get source(): string | undefined {
    return this.#reader.text(this.#at + 96);
  }

  get version(): number | undefined {
    return number(this.#reader.f64(this.#at + 128));
  }
}

/** one item of a {@link Listing}: its reference, `.metadata` and `.content` */
export class ListedItem {
  readonly #listing: wasm.Listing;
  readonly #reader: Reader;
  readonly #index: number;
  #item: TypedRef | undefined;
  #metadata: Metadata | undefined;
  #content: Content | null | undefined;

  private constructor(listing: wasm.Listing, reader: Reader, index: number) {
    this.#listing = listing;
    this.#reader = reader;
    this.#index = index;
  }

  get #at(): number {
    return HEADER + this.#index * ITEM;
  }

  /** the item at the state listed, as a reference of its kind */
  get item(): TypedRef {
    if (this.#item === undefined) {
      const at = this.#at;
      const kind = KINDS[this.#reader.u8(at + 136)] ?? "document";
      this.#item = makeRef(
        this.#reader.itemId(at),
        this.#reader.hex(at + 16, 32),
        kind,
      ) as TypedRef;
    }
    return this.#item;
  }

  /**
   * its `.metadata`; fields are read from the listing until an edit, which
   * reads the whole file from the core first
   */
  get metadata(): Metadata {
    if (this.#metadata === undefined) {
      const listing = this.#listing;
      const index = this.#index;
      this.#metadata = new newMetadata(
        () => listing.metadata(index) as wasm.Metadata,
        new ListedFields(this.#reader, this.#at),
      );
    }
    return this.#metadata;
  }

  /** its `.content`, if the listing read them */
  get content(): Content | undefined {
    if (this.#content === undefined) {
      const inner = this.#listing.content(this.#index);
      this.#content = inner === undefined ? null : wrapContent(inner);
    }
    return this.#content ?? undefined;
  }
}

const newListedItem = ListedItem as unknown as new (
  listing: wasm.Listing,
  reader: Reader,
  index: number,
) => ListedItem;

/** the items of a {@link Listing}, in the order the root index lists them */
export class ListedItems extends ViewList<ListedItem> {
  readonly #listing: wasm.Listing;
  readonly #reader: Reader;

  private constructor(listing: wasm.Listing, reader: Reader, count: number) {
    super(count);
    this.#listing = listing;
    this.#reader = reader;
  }

  /** @internal */
  protected override make(index: number): ListedItem {
    return new newListedItem(this.#listing, this.#reader, index);
  }
}

const newListedItems = ListedItems as unknown as new (
  listing: wasm.Listing,
  reader: Reader,
  count: number,
) => ListedItems;

/**
 * every item of the account the client could read, and those it could not
 *
 * The listing is held as one buffer copied out of the core once, and an
 * item's fields become JavaScript values only when read.
 */
export class Listing {
  /** each item the client could read, in the order the root index lists them */
  readonly items: ListedItems;
  readonly #listing: wasm.Listing;

  private constructor(listing: wasm.Listing) {
    const reader = new Reader(listing.buffer(), KIND.items);
    const count = reader.u32(8);
    reader.need(HEADER, count * ITEM);
    this.items = new newListedItems(listing, reader, count);
    this.#listing = listing;
  }

  /** each item whose files could not be read, with why */
  unreadable(): [ItemRef, RmapiError][] {
    return this.#listing.unreadable() as [ItemRef, RmapiError][];
  }
}

/** @internal */
export const newListing = Listing as unknown as new (
  listing: wasm.Listing,
) => Listing;
