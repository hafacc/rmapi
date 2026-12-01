/**
 * the errors the core throws: one class for each way a call can fail, all
 * under {@link RmapiError}
 *
 * A call that can fail several ways throws the class of the way it failed,
 * so `instanceof` tells them apart. A failure to reach or read the account
 * is a {@link TransportError}, a {@link ResponseError},
 * a {@link GenerationConflictError}, a {@link ValidationError} or an
 * {@link UnansweredError}, whichever call it ends.
 */
import type { CrdtId, Sequence } from "./blocks.js";
import type { FileName } from "./files.js";
import type { Library, LibraryOptions } from "./library.js";
import type { ItemKind, ItemRef } from "./refs.js";

/** a failure of the core; each way of failing is a subclass */
export class RmapiError extends Error {
  /**
   * whether the same call may succeed later: no answer, a 408, 429 or 5xx, a
   * lost race, or a blob that did not match its hash
   */
  declare readonly transient: boolean;
}
RmapiError.prototype.name = "RmapiError";
Object.defineProperty(RmapiError.prototype, "transient", {
  value: false,
  writable: true,
});

/** a request got no answer; `cause` is what the platform threw */
export class TransportError extends RmapiError {}

/** the account answered outside 2xx */
export class ResponseError extends RmapiError {
  /** the http status */
  declare readonly status: number;
  /** the body, as text */
  declare readonly body: string;
}

/**
 * the account refused the session with a 401 or 403, and it could not be
 * renewed
 */
export class UnauthorizedError extends ResponseError {}

/** another client wrote the root first, through every retry */
export class GenerationConflictError extends RmapiError {
  /** the stale generation this client sent */
  declare readonly sent: bigint;
}

/** something the account sent is not what the core reads */
export class ValidationError extends RmapiError {
  /** the text that failed, if the account sent it */
  declare readonly text?: string;
  /** what was wrong with it, such as `"hashMismatch"` or `"json"` */
  declare readonly kind: string;
}

/** the platform gave a different number of answers than it was asked for */
export class UnansweredError extends RmapiError {
  /** the number of requests sent */
  declare readonly asked: number;
  /** the number of answers back */
  declare readonly answered: number;
}

/** the account no longer lists the item */
export class NotFoundError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
}

/**
 * the account lists the item at another hash than the one given; read it
 * again through `current`
 */
export class HashChangedError extends RmapiError {
  /** the item as the account lists it now */
  declare readonly current: ItemRef;
}

/** the item is of another kind than the one asked for */
export class WrongKindError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
  /** the kind asked for */
  declare readonly expected: ItemKind;
  /** the kind it is */
  declare readonly actual: ItemKind;
}

/** the folder asked for does not exist */
export class ParentNotFoundError extends RmapiError {
  /** the item that would have gone there, if one did */
  declare readonly id?: string;
  /** the folder's id */
  declare readonly parent: string;
}

/** the folder asked for is the item or is inside it */
export class ParentInsideItemError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
  /** the folder's id */
  declare readonly parent: string;
}

/** the folder asked for is in the trash */
export class ParentInTrashError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
  /** the folder's id */
  declare readonly parent: string;
}

/** neither the item nor a folder it is in is in the trash */
export class NotInTrashError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
}

/** the document does not list the page */
export class PageNotFoundError extends RmapiError {
  /** the document's id, where known */
  declare readonly id?: string;
  /** the page's id: the first of `pages` when several were missing */
  declare readonly page: string;
  /** every page not found, when several were asked for */
  declare readonly pages?: string[];
}

/** a copy of the page is already held, until it is disposed of */
export class AlreadyOpenError extends RmapiError {
  /** the document's id */
  declare readonly id: string;
  /** the page's id */
  declare readonly page: string;
}

/** the document has no body of the kind asked for */
export class NoBodyError extends RmapiError {
  /** the document's id */
  declare readonly id: string;
  /** the kind asked for, if one was */
  declare readonly kind?: "pdf" | "epub";
}

/** the platform could not read a body to upload; `cause` is what it threw */
export class BodyReadError extends RmapiError {}

/** an archive could not be written or read */
export class ArchiveError extends RmapiError {
  /** why: the archive cannot be read or written, or what in it is wrong */
  declare readonly reason:
    | "unreadable"
    | "unwritable"
    | "tooLarge"
    | "noMetadata"
    | "nestedMetadata"
    | "misnamedFile"
    | "unusableName"
    | "metadata"
    | "notADocument";
  /** the most bytes it may unpack to, for `"tooLarge"` */
  declare readonly limit?: bigint;
  /** the path in the archive of the file at fault */
  declare readonly path?: string;
  /** the id a misnamed file names */
  declare readonly id?: string;
  /** the kind of item its metadata names, for `"notADocument"` */
  declare readonly kind?: string;
}

/** an archive's document would go into an item that is not a folder */
export class ParentNotAFolderError extends RmapiError {
  /** the document's id */
  declare readonly id: string;
  /** the id of the item it would go into */
  declare readonly parent: string;
}

/** a connect code is not eight characters */
export class ConnectCodeError extends RmapiError {
  /** the number of characters it has */
  declare readonly found: number;
}

/**
 * a token is not a JWT, a session token names no device, or a device token no
 * device or account
 */
export class TokenError extends RmapiError {
  /** which of these it is */
  declare readonly reason: "notAJwt" | "noDeviceId" | "noAccount";
}

/** a session belongs to another device than the client's */
export class OtherDeviceError extends RmapiError {
  /** the client's device */
  declare readonly expected: string;
  /** the device found */
  declare readonly found: string;
}

/** an edit of a `.content`'s page list was refused */
export class ContentEditError extends RmapiError {
  /**
   * why: the document lists no page ids, no ordering key fits between the
   * neighbors, the author table is full or damaged, the counters are used up,
   * its page ids come from `cPages`, the ids list a page twice, it is not an
   * epub, or it has a pdf, which fixes its page count
   */
  declare readonly reason:
    | "noPageList"
    | "noRoom"
    | "authorsFull"
    | "damagedAuthorTable"
    | "countersUsedUp"
    | "hasPageList"
    | "duplicatePage"
    | "notEpub"
    | "hasPdf";
  /** the page listed twice, for `"duplicatePage"` */
  declare readonly page?: string;
}

/** two versions of a `.content` cannot be merged */
export class ContentMergeError extends RmapiError {}

/**
 * a put of the file is running: until it returns, the file cannot be edited
 * or put again
 */
export class PutRunningError extends RmapiError {}

/** a file added to a client's batch was read through another client */
export class OtherClientError extends RmapiError {}

/**
 * a template's `.metadata` and its definition, pushed together, each give it
 * a different new name
 */
export class TwoNamesError extends RmapiError {
  /** the template's id */
  declare readonly id: string;
}

/**
 * a client's batch was given two copies of one file, or one file twice, or a
 * put of many pages' files was given one file object or one page twice, which
 * would each write over the other
 */
export class FileTwiceError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
  /** which of the item's files */
  declare readonly file: FileName;
}

/** the library was signed out of */
export class SignedOutError extends RmapiError {}

/** the library holds no such item, or no longer does */
export class NotHeldError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
}

/** the platform's blob store failed; `cause` is what it threw */
export class StoreError extends RmapiError {}

/** the library could not be saved; `cause` is what the state store threw */
export class SaveError extends RmapiError {}

/** the store does not hold a blob it was asked for */
export class UnavailableError extends RmapiError {
  /** the blob's hash */
  declare readonly hash: string;
}

/** the item's `.content` is not of the kind the call needs */
export class WrongContentError extends RmapiError {
  /** the item's id */
  declare readonly id: string;
  /** the item's kind */
  declare readonly kind: ItemKind;
}

/** the template has no `.template`, its definition */
export class NoDefinitionError extends RmapiError {
  /** the template's id */
  declare readonly id: string;
}

/**
 * the template is one the tablet holds that rmapi has no version of, such as
 * a paper of other firmware or one put on the tablet by hand
 */
export class OnTabletError extends RmapiError {}

/** the document lists no page ids, so its pages cannot be opened */
export class NoPageIdsError extends RmapiError {
  /** the document's id */
  declare readonly id: string;
}

/** the page belongs to another document than the one it was given to */
export class OtherDocumentError extends RmapiError {
  /** the page's id */
  declare readonly page: string;
}

/**
 * the library's own copy of a page cannot be used: it is not a version 6
 * page, the store lost it, or it could not be read back
 */
export class CopyError extends RmapiError {
  /** which of these it is */
  declare readonly reason: "notEditable" | "unavailable" | "damaged" | "other";
  /** the copy's hash, for `"unavailable"` and `"damaged"` */
  declare readonly hash?: string;
}

/** what the library saved cannot be loaded */
export class LoadError extends RmapiError {
  /**
   * why: the state store failed, the state is of another version, is not a
   * snapshot or log entry, or the log is missing entries
   */
  declare readonly reason: "state" | "version" | "malformed" | "gap";
  /** the version or log entry found, for `"version"` and `"gap"` */
  declare readonly found?: number | bigint;
  /** the version or log entry expected, for `"version"` and `"gap"` */
  declare readonly expected?: number | bigint;
  /**
   * clear the platform's state store and start an empty library of the
   * client the load was given, which drops the edits the state held; the
   * blobs in the store stay. `Library.load` sets it on the error it throws,
   * once; it throws a `LoadError` with reason `"state"` if the state store
   * could not be cleared
   */
  declare readonly startFresh?: (options?: LibraryOptions) => Promise<Library>;
}

/** a sync until sent ran out of time; everything stays queued */
export class TimedOutError extends RmapiError {}

/** a sync until sent could not send some items' edits */
export class WithheldError extends RmapiError {
  /** the ids of the items held back */
  declare readonly ids: string[];
}

/**
 * the library cannot be signed out of while an open page of it is held or a
 * call on it runs
 */
export class LibraryInUseError extends RmapiError {}

/** a library file kept after a conflict could not be read */
export class ConflictError extends RmapiError {}

/** the bytes are not a `.rm` page the core reads */
export class ReadError extends RmapiError {
  /**
   * which way it failed: too short, not a `.rm` header, not a version 6
   * header, more blocks than a page may hold, a version the core does not
   * read, or a version 3 or 5 page counting more than its bytes hold
   */
  declare readonly reason:
    | "tooShort"
    | "notRm"
    | "notVersion6"
    | "tooManyBlocks"
    | "unsupportedVersion"
    | "countTooLarge";
  /** the bytes where a header would be, for `"notRm"` */
  declare readonly header?: Uint8Array;
  /** the version character in the header, for `"unsupportedVersion"` */
  declare readonly version?: string;
  /** the count, for `"countTooLarge"` */
  declare readonly count?: number;
  /** the bytes left, for `"countTooLarge"` */
  declare readonly remaining?: number;
}

/** why a page could not be resolved: its items give no one order */
export class ResolveError extends RmapiError {
  /**
   * which way: an item names a neighbor not in its sequence, two items
   * share an id, the neighbors contradict each other, a node contains
   * itself, two items place one node, a node is nested more than
   * `MAX_NESTING` deep, or the typed text shows more than `MAX_TEXT_CHARS`
   * characters
   */
  declare readonly reason:
    | "missingNeighbor"
    | "duplicateItem"
    | "cycle"
    | "nestedCycle"
    | "nodePlacedTwice"
    | "nestedTooDeep"
    | "textTooLong";
  /** the sequence, for `"missingNeighbor"`, `"duplicateItem"` and `"cycle"` */
  declare readonly sequence?: Sequence;
  /** the item, for `"missingNeighbor"` and `"duplicateItem"` */
  declare readonly item?: CrdtId;
  /** the neighbor it names, for `"missingNeighbor"` */
  declare readonly neighbor?: CrdtId;
  /**
   * the node, for `"nestedCycle"`, `"nodePlacedTwice"` and
   * `"nestedTooDeep"`
   */
  declare readonly node?: CrdtId;
}

/** why two author tables cannot be combined, or take no further author */
export class AuthorError extends RmapiError {
  /**
   * which way: a table names an author ambiguously, the tables give one
   * uuid different numbers, every number is taken, or an author would move
   * past ids that cannot be read
   */
  declare readonly reason: "damaged" | "moved" | "full" | "unmovable";
  /** the author number, for `"damaged"` and `"unmovable"` */
  declare readonly author?: number;
  /** the uuid, for `"moved"` */
  declare readonly uuid?: string;
}

/** an edit of a page could not start */
export class EditError extends RmapiError {
  /**
   * which way: the page can only be read, its author table takes no
   * further author, or it has no room for one
   */
  declare readonly reason: "readOnly" | "authors" | "tooLarge";
  /** why the author table takes no author, for `"authors"` */
  declare readonly error?: AuthorError;
}

/** an edit of a page's layer was refused; the page is as it was */
export class LayerError extends RmapiError {
  /**
   * which way: the counters are used up, the edit is more than a page may
   * hold, a slot names no item of the layer, or the page is damaged
   */
  declare readonly reason:
    | "countersUsedUp"
    | "tooLarge"
    | "slotNotFound"
    | "damaged";
  /** the slot, for `"slotNotFound"` */
  declare readonly slot?: bigint;
  /** why the page's items give no order, for `"damaged"` when that is the damage */
  declare readonly error?: ResolveError;
}

/** an edit of a page's typed text was refused; the page is as it was */
export class TextError extends RmapiError {
  /**
   * which way: the counters are used up, the edit is more than a page may
   * hold, a range is backward or past the text, an offset splits a
   * character, or the page is damaged
   */
  declare readonly reason:
    | "countersUsedUp"
    | "tooLarge"
    | "badTextRange"
    | "notOnCharBoundary"
    | "damaged";
  /** the range's start in UTF-16 code units, for `"badTextRange"` */
  declare readonly start?: number;
  /** the range's end in UTF-16 code units, for `"badTextRange"` */
  declare readonly end?: number;
  /** the text's length in UTF-16 code units, for `"badTextRange"` */
  declare readonly endOfText?: number;
  /** the offset in UTF-16 code units, for `"notOnCharBoundary"` */
  declare readonly offset?: number;
  /** why the page's items give no order, for `"damaged"` when that is the damage */
  declare readonly error?: ResolveError;
}

/** a part of a page that must be the same on both sides of a merge */
export type MergePart =
  | {
      /** the file header */
      kind: "header";
    }
  | {
      /** the bytes after the last block */
      kind: "trailing";
    }
  | {
      /** the author table block's header or unread bytes */
      kind: "authorIds";
    }
  | {
      /** the migration info block */
      kind: "migrationInfo";
    }
  | {
      /** the page info block's header or unread bytes */
      kind: "pageInfo";
    }
  | {
      /** the scene info block's header or unread bytes */
      kind: "sceneInfo";
    }
  | {
      /** the scene tree entry for a node */
      kind: "sceneTree";
      /** the node */
      node: CrdtId;
    }
  | {
      /** the tree node block for a node */
      kind: "treeNode";
      /** the node */
      node: CrdtId;
    }
  | {
      /** the typed text block's id or header */
      kind: "text";
    }
  | {
      /** the block of an erased item */
      kind: "item";
      /** the sequence */
      sequence: Sequence;
      /** the item */
      item: CrdtId;
    }
  | {
      /** the blocks the core cannot read */
      kind: "unknown";
    };

/** two copies of a page cannot be merged without guessing */
export class MergeError extends RmapiError {
  /**
   * which way: a side is not a version 6 page, holds something a merge
   * cannot write back, the author tables cannot be combined, an id has a
   * different value or different neighbors on each side, a part that must
   * be the same differs, or the merged page does not resolve
   */
  declare readonly reason:
    | "unreadable"
    | "unrepresentable"
    | "authors"
    | "values"
    | "neighbors"
    | "differs"
    | "unresolved";
  /** the side, for `"unreadable"` and `"unrepresentable"` */
  declare readonly side?: "ours" | "theirs";
  /**
   * why, for `"unreadable"`, `"authors"` and `"unresolved"`; also the
   * `cause`
   */
  declare readonly error?: ReadError | AuthorError | ResolveError;
  /** the sequence, for `"values"` and `"neighbors"` */
  declare readonly sequence?: Sequence;
  /** the item, for `"values"` and `"neighbors"` */
  declare readonly item?: CrdtId;
  /** the part, for `"differs"` */
  declare readonly part?: MergePart;
}

/** a buffer the core handed over is not what it should be */
export class ViewError extends RmapiError {}

/** a template could not be laid out */
export class LayoutError extends RmapiError {
  /**
   * why: the template names something nothing defines, holds a value that is
   * not as the format writes it or is too large to draw, or takes more work or
   * draws more than a page could
   */
  declare readonly reason: "undefined" | "malformed" | "tooLarge";
}

/**
 * a failure reaching or reading the account, which any call that fetches can
 * throw
 */
export type AccountError =
  | TransportError
  | ResponseError
  | GenerationConflictError
  | ValidationError
  | UnansweredError;

/**
 * what an edit or read of a library document's `.content` throws: its page
 * list, tags, fields and pages
 */
export type ContentError =
  | StoreError
  | NotHeldError
  | WrongContentError
  | PageNotFoundError
  | OtherDocumentError
  | CopyError
  | ContentEditError;

/** what a read of a library page, or of its highlights, throws */
export type PageError =
  | AccountError
  | StoreError
  | NotHeldError
  | WrongContentError
  | PageNotFoundError
  | CopyError;

/** what opening a library page throws */
export type OpenPageError = PageError | NoPageIdsError | AlreadyOpenError;

/** what a read or put of a library template's definition throws */
export type DefinitionError =
  | AccountError
  | StoreError
  | NotHeldError
  | NoDefinitionError
  | CopyError;

/** what a library's template drawing throws */
export type DrawingError =
  | AccountError
  | StoreError
  | NotHeldError
  | NoDefinitionError
  | OnTabletError
  | CopyError
  | LayoutError;

/**
 * what a library document's archive throws; an {@link ArchiveError} with
 * reason `"unwritable"` when the zip could not be written
 */
export type ExportError =
  | AccountError
  | StoreError
  | NotHeldError
  | CopyError
  | ArchiveError;

// spelled out rather than read off each class, whose own `name` a minifier changes
const NAMED: [string, new (message: string) => Error][] = [
  ["TransportError", TransportError],
  ["ResponseError", ResponseError],
  ["UnauthorizedError", UnauthorizedError],
  ["GenerationConflictError", GenerationConflictError],
  ["ValidationError", ValidationError],
  ["UnansweredError", UnansweredError],
  ["NotFoundError", NotFoundError],
  ["HashChangedError", HashChangedError],
  ["WrongKindError", WrongKindError],
  ["ParentNotFoundError", ParentNotFoundError],
  ["ParentInsideItemError", ParentInsideItemError],
  ["ParentInTrashError", ParentInTrashError],
  ["NotInTrashError", NotInTrashError],
  ["PageNotFoundError", PageNotFoundError],
  ["AlreadyOpenError", AlreadyOpenError],
  ["NoBodyError", NoBodyError],
  ["BodyReadError", BodyReadError],
  ["ArchiveError", ArchiveError],
  ["ParentNotAFolderError", ParentNotAFolderError],
  ["ConnectCodeError", ConnectCodeError],
  ["TokenError", TokenError],
  ["OtherDeviceError", OtherDeviceError],
  ["ContentEditError", ContentEditError],
  ["ContentMergeError", ContentMergeError],
  ["PutRunningError", PutRunningError],
  ["OtherClientError", OtherClientError],
  ["TwoNamesError", TwoNamesError],
  ["FileTwiceError", FileTwiceError],
  ["SignedOutError", SignedOutError],
  ["NotHeldError", NotHeldError],
  ["StoreError", StoreError],
  ["SaveError", SaveError],
  ["UnavailableError", UnavailableError],
  ["WrongContentError", WrongContentError],
  ["NoDefinitionError", NoDefinitionError],
  ["OnTabletError", OnTabletError],
  ["NoPageIdsError", NoPageIdsError],
  ["OtherDocumentError", OtherDocumentError],
  ["CopyError", CopyError],
  ["LoadError", LoadError],
  ["TimedOutError", TimedOutError],
  ["WithheldError", WithheldError],
  ["LibraryInUseError", LibraryInUseError],
  ["ConflictError", ConflictError],
  ["ReadError", ReadError],
  ["ResolveError", ResolveError],
  ["AuthorError", AuthorError],
  ["EditError", EditError],
  ["LayerError", LayerError],
  ["TextError", TextError],
  ["MergeError", MergeError],
  ["ViewError", ViewError],
  ["LayoutError", LayoutError],
];

const CLASSES = new Map<string, new (message: string) => Error>([
  ["RmapiError", RmapiError],
  ["TypeError", TypeError],
  ["RangeError", RangeError],
]);

for (const [name, Class] of NAMED) {
  Class.prototype.name = name;
  CLASSES.set(name, Class);
}

/**
 * the error the core throws for a failure it names `name`; the core sets the
 * class's fields afterwards
 *
 * @internal
 */
export function makeError(name: string, message: string): Error {
  const Class = CLASSES.get(name) ?? RmapiError;
  return new Class(message);
}
