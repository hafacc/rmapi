/**
 * reading the offline library's items out of a buffer of kind 3
 */
import { KIND, Reader } from "./views.js";

const HEADER = 32;
const ITEM = 112;
const FILE = 64;

const ROLES = [
  ".content",
  ".metadata",
  ".pagedata",
  ".pdf",
  ".epub",
  ".template",
] as const;

/** one of the files the account lists for an item */
export interface ItemFileView {
  /** its name in the item's index */
  name: string;
  /** its hash */
  hash: string;
  /** its size in bytes */
  size: bigint;
  /** which of an item's once-only files it is, if one */
  role: (typeof ROLES)[number] | undefined;
}

/** one item record of a buffer, read as its fields are asked for */
export class ItemView {
  readonly #reader: Reader;
  readonly #at: number;
  /** the item's id */
  readonly id: string;

  constructor(reader: Reader, at: number) {
    this.#reader = reader;
    this.#at = at;
    this.id = reader.itemId(at);
  }

  #flag(bit: number): boolean {
    return (this.#reader.u8(this.#at + 100) & bit) !== 0;
  }

  get isFolder(): boolean {
    return this.#flag(1);
  }

  get isTemplate(): boolean {
    return this.#flag(64);
  }

  get starred(): boolean {
    return this.#flag(2);
  }

  get unreadable(): boolean {
    return this.#flag(128);
  }

  get hasPdf(): boolean {
    return this.#flag(8);
  }

  get hasEpub(): boolean {
    return this.#flag(16);
  }

  get hash(): string | undefined {
    return this.#flag(4) ? this.#reader.hex(this.#at + 32, 32) : undefined;
  }

  get accountSizeBytes(): bigint {
    return this.#reader.bigU64(this.#at + 64);
  }

  get modifiedAt(): number {
    return this.#reader.u64(this.#at + 72);
  }

  get name(): string {
    return this.#reader.text(this.#at + 80) ?? "";
  }

  get tags(): string[] {
    const reader = this.#reader;
    const [count, first] = reader.list(this.#at + 88);
    const tags: string[] = [];
    for (let index = 0; index < count; index += 1) {
      tags.push(reader.text(first + index * 8) ?? "");
    }
    return tags;
  }

  get files(): ItemFileView[] {
    const reader = this.#reader;
    const [count, first] = reader.list(this.#at + 92);
    const files: ItemFileView[] = [];
    for (let index = 0; index < count; index += 1) {
      const entry = first + index * FILE;
      const shape = reader.u8(entry);
      const role = shape === 0 ? ROLES[reader.u8(entry + 1)] : undefined;
      files.push({
        name: this.#fileName(entry, shape, role),
        hash: reader.hex(entry + 24, 32),
        size: reader.bigU64(entry + 56),
        role,
      });
    }
    return files;
  }

  #fileName(entry: number, shape: number, role: string | undefined): string {
    const reader = this.#reader;
    switch (shape) {
      case 0:
        return `${this.id}${role ?? ""}`;
      case 1:
        return `${this.id}/${reader.itemId(entry + 8)}.rm`;
      case 2:
        return `${this.id}/${reader.itemId(entry + 8)}-metadata.json`;
      case 3:
        return `${this.id}.highlights/${reader.itemId(entry + 8)}.json`;
      default:
        return reader.text(entry + 8) ?? "";
    }
  }

  /** 0 a pdf, 1 an epub, 2 a notebook; 0 for a folder or a template */
  get documentKind(): number {
    return this.#reader.u8(this.#at + 101);
  }

  /** 0 the root, 1 the trash, 2 a folder, 3 a folder the library does not hold */
  get parentKind(): number {
    return this.#reader.u8(this.#at + 102);
  }

  /** the folder's id, for a parent kind of 2 or 3 */
  get parentId(): string {
    return this.#reader.itemId(this.#at + 16);
  }

  /** 0 the root, 1 the trash, 2 stray */
  get top(): number {
    return this.#reader.u8(this.#at + 103);
  }

  /** the place in the page order of the page last opened, if one was */
  get lastOpenedIndex(): number | undefined {
    return this.#flag(32) ? this.#reader.u32(this.#at + 104) : undefined;
  }
}

/** what one buffer holds */
export interface TreeView {
  /** the version's stamp */
  stamp: number;
  /** the version's number */
  number: bigint;
  /** whether `items` is every item, rather than the changed ones */
  whole: boolean;
  /** the items, in id order */
  items: ItemView[];
  /** the ids gone since, for a buffer of changes */
  removed: string[];
}

/** read a buffer of kind 3 */
export function readTree(bytes: Uint8Array): TreeView {
  const reader = new Reader(bytes, KIND.library);
  const count = reader.u32(24);
  const removedCount = reader.u32(28);
  reader.need(HEADER, count * ITEM + removedCount * 16);
  const items: ItemView[] = [];
  for (let index = 0; index < count; index += 1) {
    items.push(new ItemView(reader, HEADER + index * ITEM));
  }
  const removed: string[] = [];
  const first = HEADER + count * ITEM;
  for (let index = 0; index < removedCount; index += 1) {
    removed.push(reader.itemId(first + index * 16));
  }
  return {
    stamp: reader.u32(16),
    number: reader.bigU64(8),
    whole: reader.u8(20) === 1,
    items,
    removed,
  };
}
