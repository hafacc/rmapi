/**
 * the blocks of a version 6 page as the file stores them, and what they
 * resolve to
 *
 * {@link BlocksPage.read} keeps every block of a file in order, and
 * {@link BlocksPage.resolve} gives the {@link Scene} they show. A
 * {@link CrdtId} names an item in every copy of a page. To edit a page, use a
 * {@link Page}, which {@link Page.fromBlocks} makes of blocks.
 *
 * Every value here is a plain object: an id's counter is a `bigint`, bytes
 * are a `Uint8Array`, a pen, color or paragraph style is its code, and a
 * choice of forms is an object of a `type` and a `value`.
 *
 * @example
 * ```ts
 * const page = blocks.BlocksPage.read(Page.blank("RM110").toBytes());
 * const scene = page.resolve();
 * console.log(scene.layers().length);
 * ```
 *
 * @module
 */

import { integer } from "./check.js";
import type {
  Color,
  InlineFormat,
  ParagraphStyle,
  Pen,
  Rectangle,
} from "./page.js";
import { wasm } from "./wasm.js";

/** the bytes in a `.rm` header */
export const HEADER_LENGTH = 43;

/** the id of an item, the same in every copy of a page */
export interface CrdtId {
  /** the author's number in the page's author table */
  author: number;
  /** the author's counter */
  counter: bigint;
}

/** the id before the first item and after the last of a sequence */
export const END: CrdtId = Object.freeze({ author: 0, counter: 0n });

/** the scene tree's root node, whose items are the page's layers */
export const ROOT: CrdtId = Object.freeze({ author: 0, counter: 1n });

/** whether two ids are the same */
export function sameId(left: CrdtId, right: CrdtId): boolean {
  return left.author === right.author && left.counter === right.counter;
}

/** a value with the id of the write that set it, the latest of which wins */
export interface LwwValue<T> {
  /** the id of the write */
  timestamp: CrdtId;
  /** the value */
  value: T;
}

/** a string as the file stores it */
export interface WireString {
  /** the text */
  text: string;
  /** the byte the file stores beside it, normally 1 */
  isAscii: number;
}

/** a block of a version 6 page */
export interface Block {
  /** the reserved header byte, normally zero */
  reserved: number;
  /** the oldest reader version that understands the block */
  minVersion: number;
  /** the version that wrote it */
  currentVersion: number;
  /** the contents */
  body: BlockBody;
  /** bytes after the last field read */
  tail: Uint8Array;
}

/** the contents of a block, by type */
export type BlockBody =
  | {
      /** `0x00`, the page's migration record */
      type: "migrationInfo";
      /** the record */
      value: MigrationInfo;
    }
  | {
      /** `0x01`, a node's place in the scene tree */
      type: "sceneTree";
      /** the entry */
      value: SceneTree;
    }
  | {
      /** `0x02`, a node's name and visibility */
      type: "treeNode";
      /** the node's registers */
      value: TreeNode;
    }
  | {
      /** `0x03`, a highlight of underlying text */
      type: "highlight";
      /** the item */
      value: SceneItem<WireHighlight>;
    }
  | {
      /** `0x04`, a child node in a node's sequence */
      type: "group";
      /** the item, whose value is the child */
      value: SceneItem<CrdtId>;
    }
  | {
      /** `0x05`, a stroke */
      type: "stroke";
      /** the item */
      value: SceneItem<Stroke>;
    }
  | {
      /** `0x06`, a text item with an undecoded value */
      type: "text";
      /** the item */
      value: SceneItem<UnparsedItem>;
    }
  | {
      /** `0x07`, the page's typed text */
      type: "rootText";
      /** the text */
      value: RootText;
    }
  | {
      /** `0x08`, an erased item */
      type: "tombstone";
      /** the item */
      value: SceneItem<UnparsedItem>;
    }
  | {
      /** `0x09`, the author table */
      type: "authorIds";
      /** the rows */
      value: AuthorId[];
    }
  | {
      /** `0x0a`, counts the tablet keeps about the page */
      type: "pageInfo";
      /** the counts */
      value: PageInfo;
    }
  | {
      /** `0x0d`, the page's own registers */
      type: "sceneInfo";
      /** the registers */
      value: SceneInfo;
    }
  | {
      /** a block of an unknown type, or one that did not parse */
      type: "unparsed";
      /** the block's bytes */
      value: Unparsed;
    };

const BLOCK_TYPES = {
  migrationInfo: 0x00,
  sceneTree: 0x01,
  treeNode: 0x02,
  highlight: 0x03,
  group: 0x04,
  stroke: 0x05,
  text: 0x06,
  rootText: 0x07,
  tombstone: 0x08,
  authorIds: 0x09,
  pageInfo: 0x0a,
  sceneInfo: 0x0d,
} as const;

/** the type byte of a block of `body` */
export function blockType(body: BlockBody): number {
  return body.type === "unparsed"
    ? body.value.blockType
    : BLOCK_TYPES[body.type];
}

/** a block kept as bytes */
export interface Unparsed {
  /** the type byte */
  blockType: number;
  /** the body */
  data: Uint8Array;
  /** the length the header declared, if it ran past the end of the file */
  declaredLength?: number;
}

/** `0x00`, the page's migration record */
export interface MigrationInfo {
  /** the migration's id */
  migrationId: CrdtId;
  /** whether the migration ran on the device */
  isDevice: boolean;
  /** a flag whose meaning is unconfirmed against the tablet */
  unknownFlag?: boolean;
}

/** `0x01`, a node's place in the scene tree */
export interface SceneTree {
  /** the tree entry's id */
  treeId: CrdtId;
  /** the node it describes */
  nodeId: CrdtId;
  /** whether this updates an earlier entry */
  isUpdate: boolean;
  /** the parent node */
  parentId: CrdtId;
}

/** `0x02`, a node's name and visibility */
export interface TreeNode {
  /** the node */
  nodeId: CrdtId;
  /** the layer name */
  label: LwwValue<WireString>;
  /** whether the layer is shown */
  visible: LwwValue<boolean>;
  /** where the node is anchored, if anywhere */
  anchor?: Anchor;
}

/** the registers of an anchored node */
export interface Anchor {
  /** the node anchored to */
  id: LwwValue<CrdtId>;
  /** the anchor type */
  kind: LwwValue<number>;
  /** the anchor threshold */
  threshold: LwwValue<number>;
  /** the anchor's horizontal origin */
  originX: LwwValue<number>;
}

/** an item in a node's sequence */
export interface SceneItem<V> {
  /** the node whose sequence this is in */
  parentId: CrdtId;
  /** the item */
  item: SequenceItem<V>;
}

/** an element of a sequence, placed between the neighbors it was inserted between */
export interface SequenceItem<V> {
  /** the item's own id */
  itemId: CrdtId;
  /** the neighbor to its left at insertion */
  leftId: CrdtId;
  /** the neighbor to its right at insertion */
  rightId: CrdtId;
  /** how many ids an erased item takes */
  deletedLength: number;
  /** the value, or none for an erased item */
  value?: V;
}

/** an item value kept as bytes */
export interface UnparsedItem {
  /** the value's type byte */
  itemType: number;
  /** the value */
  data: Uint8Array;
}

/** a stroke as the file stores it */
export interface Stroke {
  /** the pen code, named by {@link Pen} */
  pen: number;
  /** the color code, named by {@link Color} */
  color: number;
  /** the pen size it was drawn at, which scales its width */
  thicknessScale: number;
  /** how far along the stroke its first point lies */
  startingLength: number;
  /** the sampled points */
  points: Points;
  /** the stroke's timestamp, if any */
  timestampId?: CrdtId;
  /** the stroke's move id, if any */
  moveId?: CrdtId;
  /** the color of a highlighter stroke as `0xAARRGGBB` */
  colorRgba?: number;
}

/** a stroke's points: six floats each in version 1 blocks, packed in later ones */
export type Points =
  | {
      /** six floats per point, in version 1 blocks */
      type: "float";
      /** the points */
      value: FloatPoint[];
    }
  | {
      /** packed points, in blocks of version 2 and later */
      type: "packed";
      /** the points */
      value: PackedPoint[];
    };

/**
 * a point of six floats
 *
 * Over a document page, a version 6 page measures 227/72 units per PDF point
 * whatever the page's size or zoom (unverified on Paper Pro), and a version 3
 * or 5 page measures device pixels of the page fitted to the 1404×1872 screen,
 * `min(1404 / width, 1872 / height)` per point. A notebook page measures
 * device pixels of the screen.
 */
export interface FloatPoint {
  /**
   * the horizontal position, from the page's center line on a version 6 page
   * and from its left edge on a version 3 or 5 page
   */
  x: number;
  /** the vertical position, from the page's top */
  y: number;
  /** the pen's speed */
  speed: number;
  /** the pen's direction */
  direction: number;
  /** the line's width */
  width: number;
  /** the pen's pressure */
  pressure: number;
}

/** a packed point */
export interface PackedPoint {
  /** the horizontal position from the page's center line, in the units of {@link FloatPoint} */
  x: number;
  /** the vertical position from the page's top, in the units of {@link FloatPoint} */
  y: number;
  /** the pen's speed, scaled */
  speed: number;
  /** the line's width, scaled */
  width: number;
  /** the pen's direction, scaled */
  direction: number;
  /** the pen's pressure, scaled */
  pressure: number;
}

/** a highlight over underlying text, as the file stores it */
export interface WireHighlight {
  /** the offset into the underlying text, if any */
  start?: number;
  /** the length, if any */
  length?: number;
  /** the color code, named by {@link Color} */
  color: number;
  /** the highlighted text */
  text: WireString;
  /** the highlight's rectangles */
  rectangles: Rectangle[];
  /** the color as `0xAARRGGBB`, if any */
  colorRgba?: number;
}

/** `0x07`, the page's typed text */
export interface RootText {
  /** the block's id */
  blockId: CrdtId;
  /** the text as runs, each a string or a format code */
  items: SequenceItem<TextRun>[];
  /** paragraph styles, keyed by the character that starts the paragraph */
  styles: TextStyle[];
  /** the text box's left edge */
  posX: number;
  /** the text box's top edge */
  posY: number;
  /** the text box's width */
  width: number;
  /** the text box's width with the id of the write that set it, if written */
  stampedWidth?: LwwValue<number>;
}

/** the value of a text run, whose characters take consecutive ids from the item's id */
export interface TextRun {
  /** the text, empty for a format code */
  text: WireString;
  /** an inline format code, named by {@link InlineFormat} */
  format?: number;
}

/** a paragraph style register */
export interface TextStyle {
  /** the character the paragraph starts after, or {@link END} for the first */
  charId: CrdtId;
  /** the style */
  style: LwwValue<StyleValue>;
}

/** a paragraph style as the file stores it */
export interface StyleValue {
  /** the byte before the style */
  marker: number;
  /** the style code, named by {@link ParagraphStyle} */
  style: number;
}

/** a row of a page's author table */
export interface AuthorId {
  /** the author's uuid as the page stores it, with its first three fields little-endian */
  uuid: Uint8Array;
  /** the author number */
  author: number;
}

/**
 * the author table row giving the install `install`, a uuid, the number
 * `author`
 *
 * @throws RangeError if `author` is not an integer from 0 to 65535
 */
export function authorId(install: string, author: number): AuthorId {
  const number = integer(author, "an author number", [0, 0xffff]);
  return wasm.authorIdOf(install, number) as AuthorId;
}

/** the install id an author table row names */
export function authorInstall(row: AuthorId): string {
  return wasm.authorIdInstall(row.uuid);
}

/** `0x0a`, counts the tablet keeps about the page */
export interface PageInfo {
  /** how many times the page has been loaded */
  loadsCount: number;
  /** how many times the page has been merged */
  mergesCount: number;
  /** the number of typed characters */
  textCharsCount: number;
  /** the number of typed lines */
  textLinesCount: number;
  /** the type-folio use count, if any */
  typeFolioUseCount?: number;
}

/** `0x0d`, the page's own registers */
export interface SceneInfo {
  /** the selected layer */
  currentLayer: LwwValue<CrdtId>;
  /** whether the template is shown, if set */
  backgroundVisible?: LwwValue<boolean>;
  /** whether the underlying document is shown, if set */
  rootDocumentVisible?: LwwValue<boolean>;
  /** the page size in device pixels as whole numbers, if written */
  paperSize?: [width: number, height: number];
  /** a rectangle, if written, whose meaning is unconfirmed against the tablet */
  unidentifiedRectangle?: LwwValue<Rectangle>;
  /** the page size in device pixels, if written */
  paperSizeF64?: [width: number, height: number];
  /** the page size with the id of the write that set it, if written */
  stampedPaperSize?: LwwValue<[width: number, height: number]>;
  /** the byte of the typed text's width setting, if written */
  textWidthSetting?: LwwValue<number>;
}

/** the sequence a {@link ResolveError} or a {@link MergeError} is in */
export type Sequence =
  | {
      /** the items of a scene tree node */
      kind: "node";
      /** the node */
      node: CrdtId;
    }
  | {
      /** the characters of the typed text */
      kind: "text";
    };

/** a node of the scene tree, either a layer or a group within one */
export interface SceneNode {
  /** the node's id */
  id: CrdtId;
  /** the name, if set */
  label?: string;
  /** whether it is shown, if set */
  visible?: boolean;
  /** the items it holds, in order */
  items: NodeItem[];
}

/** an item in a node */
export type NodeItem =
  | {
      /** a nested node */
      kind: "node";
      /** the node */
      node: SceneNode;
    }
  | {
      /** a stroke */
      kind: "stroke";
      /** the item's id */
      id: CrdtId;
      /** the stroke */
      stroke: Stroke;
    }
  | {
      /** a highlight */
      kind: "highlight";
      /** the item's id */
      id: CrdtId;
      /** the highlight */
      highlight: WireHighlight;
    }
  | {
      /** a text item with an undecoded value */
      kind: "text";
      /** the item's id */
      id: CrdtId;
      /** the value */
      value: UnparsedItem;
    };

/** a page's typed text */
export interface SceneText {
  /** the paragraphs, in order */
  paragraphs: Paragraph[];
  /** the text box's left edge */
  x: number;
  /** the text box's top edge */
  y: number;
  /** the text box's width */
  width: number;
}

/** a paragraph of typed text */
export interface Paragraph {
  /** the newline that starts it, or {@link END} for the first paragraph */
  start: CrdtId;
  /** its text, without the newline */
  text: string;
  /** inline format codes, each with the number of characters of `text` before it */
  formats: [before: number, code: number][];
  /** its style code, if set */
  style?: number;
}

/** a page's resolved contents */
export class Scene {
  /** the scene tree's root node, whose items are the page's layers */
  readonly root: SceneNode;
  /** the typed text, if any */
  readonly text?: SceneText;
  /** the selected layer, if set */
  readonly currentLayer?: CrdtId;
  /** whether the template is shown, if set */
  readonly backgroundVisible?: boolean;
  /** whether the underlying document is shown, if set */
  readonly rootDocumentVisible?: boolean;
  /** the page size in device pixels, if set */
  readonly paperSize?: [width: number, height: number];

  private constructor(shown: Omit<Scene, "layers" | "strokes">) {
    this.root = shown.root;
    if (shown.text !== undefined) this.text = shown.text;
    if (shown.currentLayer !== undefined)
      this.currentLayer = shown.currentLayer;
    if (shown.backgroundVisible !== undefined)
      this.backgroundVisible = shown.backgroundVisible;
    if (shown.rootDocumentVisible !== undefined)
      this.rootDocumentVisible = shown.rootDocumentVisible;
    if (shown.paperSize !== undefined) this.paperSize = shown.paperSize;
  }

  /** the page's layers, in order */
  layers(): SceneNode[] {
    return this.root.items.flatMap((item) =>
      item.kind === "node" ? [item.node] : [],
    );
  }

  /** every stroke in drawing order, including those in nested layers */
  *strokes(): Generator<[id: CrdtId, stroke: Stroke]> {
    const open = [this.root.items[Symbol.iterator]()];
    for (let items = open.at(-1); items !== undefined; items = open.at(-1)) {
      const next = items.next();
      if (next.done) {
        open.pop();
      } else if (next.value.kind === "node") {
        open.push(next.value.node.items[Symbol.iterator]());
      } else if (next.value.kind === "stroke") {
        yield [next.value.id, next.value.stroke];
      }
    }
  }
}

const newScene = Scene as unknown as new (
  shown: Omit<Scene, "layers" | "strokes">,
) => Scene;

/** a version 6 page as the blocks it was read from, in file order */
export class BlocksPage {
  /** every block, in file order */
  blocks: Block[];
  readonly #header: Uint8Array;
  readonly #trailing: Uint8Array;

  /** a version 6 page of `blocks` */
  constructor(blocks: Block[]);
  /** @internal */
  constructor(blocks: Block[], header: Uint8Array, trailing: Uint8Array);
  constructor(blocks: Block[], header?: Uint8Array, trailing?: Uint8Array) {
    this.blocks = blocks;
    this.#header = header ?? wasm.blocksHeader();
    this.#trailing = trailing ?? new Uint8Array();
  }

  /** the header as read, a new array each call */
  get header(): Uint8Array {
    return this.#header.slice();
  }

  /** the bytes after the last block, a new array each call */
  get trailing(): Uint8Array {
    return this.#trailing.slice();
  }

  /**
   * read a version 6 page; a `ReadError` if the bytes do not start with a
   * version 6 header or hold more than `MAX_BLOCKS` blocks
   */
  static read(bytes: Uint8Array): BlocksPage {
    return BlocksPage.of(wasm.blocksRead(bytes));
  }

  /** @internal */
  static of(held: unknown): BlocksPage {
    const { header, blocks, trailing } = held as {
      header: Uint8Array;
      blocks: Block[];
      trailing: Uint8Array;
    };
    return new BlocksPage(blocks, header, trailing);
  }

  /** the page as bytes */
  toBytes(): Uint8Array {
    return wasm.blocksWrite(this.#header, this.blocks, this.#trailing);
  }

  /**
   * the layers, items and typed text the page shows; a `ResolveError` if the
   * items' neighbors do not give one order
   */
  resolve(): Scene {
    return new newScene(wasm.blocksResolve(this.blocks) as Scene);
  }

  /**
   * the ids in a node's sequence in order, erased items included, or none
   * for an unknown node; a `ResolveError` if the items' neighbors do not
   * give one order
   */
  sequence(node: CrdtId): CrdtId[] {
    return wasm.blocksSequence(this.blocks, node) as CrdtId[];
  }
}
