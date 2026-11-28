/**
 * references to items: an item's id and the state it was read at
 */

const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const HASH = /^[0-9a-f]{64}$/;

// set while the core's own ids and hashes are made into references, which need no check
let trusted = false;

/** whether `text` is an item or page id as the account writes one: a lower-case uuid */
export function isId(text: string): boolean {
  return ID.test(text);
}

/** whether `text` is a file hash: 64 lower-case hex digits */
export function isFileHash(text: string): boolean {
  return HASH.test(text);
}

/** a new random item or page id */
export function mintId(): string {
  return crypto.randomUUID();
}

/** the kind of an item */
export type ItemKind = "document" | "folder" | "template";

/** the plain form of a reference, as JSON holds it */
export interface ItemRefJson {
  /** the item's id */
  id: string;
  /** the hash of the item's state */
  hash: string;
}

/**
 * an item at one state: its id and the hash of its index
 *
 * An edit takes the reference and fails with a `HashChangedError` if the item
 * changed since; an edit that keeps the item returns its new reference. A
 * listing, a create and {@link Client.checkKind} give a reference of the
 * item's kind, a {@link DocumentRef}, {@link FolderRef} or
 * {@link TemplateRef}, which the calls for that kind take. One made here
 * has no kind.
 */
export class ItemRef {
  /** the item's id */
  readonly id: string;
  /** the hash of the item's state */
  readonly hash: string;

  /** a reference of no kind from an id and a hash, as `toJSON` gave them */
  constructor(id: string, hash: string) {
    if (!trusted && !ID.test(id)) {
      throw new TypeError(`'${id}' is not a lower-case uuid`);
    } else if (!trusted && !HASH.test(hash)) {
      throw new TypeError(`'${hash}' is not a lower-case hex sha-256`);
    }
    this.id = id;
    this.hash = hash;
  }

  /** the item's kind, where the reference knows it */
  get kind(): ItemKind | undefined {
    return undefined;
  }

  /** whether `other` names the same item at the same state */
  equals(other: ItemRef): boolean {
    return this.id === other.id && this.hash === other.hash;
  }

  /** the reference as `{ id, hash }`; read it back with the constructor */
  toJSON(): ItemRefJson {
    return { id: this.id, hash: this.hash };
  }
}

const made = new WeakSet<ItemRef>();

/** a reference to a document */
export class DocumentRef extends ItemRef {
  private constructor(id: string, hash: string) {
    super(id, hash);
  }

  /** a document */
  override get kind(): "document" {
    return "document";
  }

  /** @internal */
  declare readonly isDocument: true;
}

/** a reference to a folder */
export class FolderRef extends ItemRef {
  private constructor(id: string, hash: string) {
    super(id, hash);
  }

  /** a folder */
  override get kind(): "folder" {
    return "folder";
  }

  /** @internal */
  declare readonly isFolder: true;
}

/** a reference to a template */
export class TemplateRef extends ItemRef {
  private constructor(id: string, hash: string) {
    super(id, hash);
  }

  /** a template */
  override get kind(): "template" {
    return "template";
  }

  /** @internal */
  declare readonly isTemplate: true;
}

/** `refClass`, private to keep typed references the core's own, made callable */
function typed<T extends TypedRef>(refClass: {
  prototype: T;
}): new (
  id: string,
  hash: string,
) => T {
  return refClass as unknown as new (
    id: string,
    hash: string,
  ) => T;
}

/** a reference of a known kind */
export type TypedRef = DocumentRef | FolderRef | TemplateRef;

/**
 * the reference of `kind` the core gave
 *
 * @internal
 */
export function makeRef(
  id: string,
  hash: string,
  kind: ItemKind | undefined,
): ItemRef {
  trusted = true;
  let item: ItemRef;
  try {
    switch (kind) {
      case "document":
        item = new (typed(DocumentRef))(id, hash);
        break;
      case "folder":
        item = new (typed(FolderRef))(id, hash);
        break;
      case "template":
        item = new (typed(TemplateRef))(id, hash);
        break;
      default:
        return new ItemRef(id, hash);
    }
  } finally {
    trusted = false;
  }
  made.add(item);
  return item;
}

/**
 * the kind `item` was made with by the core, or `undefined` for a reference
 * of no kind, or one of a kind made outside it
 *
 * @internal
 */
export function kindOf(item: ItemRef): ItemKind | undefined {
  return made.has(item) ? item.kind : undefined;
}

/**
 * where an item is created or moved to: the root, the trash or a folder
 */
export type Destination = "root" | "trash" | FolderRef;

/**
 * a destination as the core's calls take it: the place, and a folder's id and
 * hash
 *
 * @internal
 */
export function destinationArgs(
  destination: Destination,
): [string, string | undefined, string | undefined] {
  if (destination === "root" || destination === "trash") {
    return [destination, undefined, undefined];
  } else if (kindOf(destination) === "folder") {
    return ["folder", destination.id, destination.hash];
  } else {
    throw new TypeError('a destination is "root", "trash" or a FolderRef');
  }
}
