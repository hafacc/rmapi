/**
 * `.rm` pages: read as layers, strokes, highlights and typed text, edited as
 * one install, and followed through what changes between versions
 */
import { BlocksPage } from "./blocks.js";
import { integer } from "./check.js";
import type { DeviceModel } from "./devices.js";
import { type ResolveError, ViewError } from "./errors.js";
import type { Orientation } from "./files.js";
import { type OnConflict, pullOne, pushOne } from "./held.js";
import { toHex } from "./hex.js";
import { LegacyPage } from "./legacy.js";
import type { DocumentPage } from "./library.js";
import type { DocumentRef } from "./refs.js";
import { PageSize } from "./template.js";
import {
  ABSENT,
  FORMAT_VERSION,
  KIND,
  optionalBool,
  Reader,
  ViewList,
} from "./views.js";
import { wasm } from "./wasm.js";

/** how many numbers a point is: x, y, speed, width, direction, pressure */
export const POINT_FIELDS = 6;

/** the pen codes a stroke is drawn with; a code not named here reads as itself */
export const Pen = {
  /** brush */
  Brush: 0,
  /** pencil */
  Pencil: 1,
  /** ballpoint */
  Ballpoint: 2,
  /** marker */
  Marker: 3,
  /** fineliner */
  Fineliner: 4,
  /** highlighter */
  Highlighter: 5,
  /** eraser */
  Eraser: 6,
  /** mechanical pencil */
  MechanicalPencil: 7,
  /** erase area */
  EraseArea: 8,
  /** brush 2 */
  Brush2: 12,
  /** mechanical pencil 2 */
  MechanicalPencil2: 13,
  /** pencil 2 */
  Pencil2: 14,
  /** ballpoint 2 */
  Ballpoint2: 15,
  /** marker 2 */
  Marker2: 16,
  /** fineliner 2 */
  Fineliner2: 17,
  /** highlighter 2 */
  Highlighter2: 18,
  /** calligraphy */
  Calligraphy: 21,
  /** shader */
  Shader: 23,
} as const;

/** the color codes of strokes and highlights; a code not named here reads as itself */
export const Color = {
  /** black */
  Black: 0,
  /** gray */
  Gray: 1,
  /** white */
  White: 2,
  /** yellow */
  Yellow: 3,
  /** green */
  Green: 4,
  /** pink */
  Pink: 5,
  /** blue */
  Blue: 6,
  /** red */
  Red: 7,
  /** gray overlap */
  GrayOverlap: 8,
  /** highlight */
  Highlight: 9,
  /** green 2 */
  Green2: 10,
  /** cyan */
  Cyan: 11,
  /** magenta */
  Magenta: 12,
  /** yellow 2 */
  Yellow2: 13,
} as const;

/** the inline format codes of typed text, which start or end bold or italic */
export const InlineFormat = {
  /** bold on */
  BoldOn: 1,
  /** bold off */
  BoldOff: 2,
  /** italic on */
  ItalicOn: 3,
  /** italic off */
  ItalicOff: 4,
} as const;

/** the paragraph style codes of typed text */
export const ParagraphStyle = {
  /** basic */
  Basic: 0,
  /** plain */
  Plain: 1,
  /** heading */
  Heading: 2,
  /** bold */
  Bold: 3,
  /** bullet */
  Bullet: 4,
  /** bullet 2 */
  Bullet2: 5,
  /** checkbox */
  Checkbox: 6,
  /** checkbox checked */
  CheckboxChecked: 7,
} as const;

/** how a stroke's points are stored: six floats a point, or the tablet's packed form */
export type PointEncoding = "float" | "packed";

/** the bytes in one point stored as `encoding` */
export function pointSize(encoding: PointEncoding): number {
  return encoding === "float" ? 24 : 14;
}

/** the name the tablet gives a page's first layer */
export const FIRST_LAYER_NAME = "Layer 1";

/** the deepest a node may be nested under the root, where a layer is 1 deep */
export const MAX_NESTING = 64;

/** the most blocks a page may hold */
export const MAX_BLOCKS = 1 << 18;

/** the most characters a page's typed text may show */
export const MAX_TEXT_CHARS = 1 << 18;

/** the tool a pen code draws as, whichever of its codes names it */
export type Tool =
  | "brush"
  | "pencil"
  | "ballpoint"
  | "marker"
  | "fineliner"
  | "highlighter"
  | "eraser"
  | "mechanicalPencil"
  | "eraseArea"
  | "calligraphy"
  | "shader";

const TOOLS: ReadonlyMap<number, Tool> = new Map([
  [Pen.Brush, "brush"],
  [Pen.Brush2, "brush"],
  [Pen.Pencil, "pencil"],
  [Pen.Pencil2, "pencil"],
  [Pen.Ballpoint, "ballpoint"],
  [Pen.Ballpoint2, "ballpoint"],
  [Pen.Marker, "marker"],
  [Pen.Marker2, "marker"],
  [Pen.Fineliner, "fineliner"],
  [Pen.Fineliner2, "fineliner"],
  [Pen.Highlighter, "highlighter"],
  [Pen.Highlighter2, "highlighter"],
  [Pen.Eraser, "eraser"],
  [Pen.MechanicalPencil, "mechanicalPencil"],
  [Pen.MechanicalPencil2, "mechanicalPencil"],
  [Pen.EraseArea, "eraseArea"],
  [Pen.Calligraphy, "calligraphy"],
  [Pen.Shader, "shader"],
]);

/** the tool the pen code `pen` draws as, or `undefined` for an unknown code */
export function penTool(pen: number): Tool | undefined {
  return TOOLS.get(pen);
}

/** whether `tool` is one of the erasers, whose strokes are not drawn */
export function isEraser(tool: Tool): boolean {
  return tool === "eraser" || tool === "eraseArea";
}

/** whether `tool` is the highlighter, drawn see-through under the ink */
export function isHighlighter(tool: Tool): boolean {
  return tool === "highlighter";
}

/**
 * the color to draw the color code `color`, named by {@link Color}, in on a
 * white page, as `0xRRGGBB`; black for an unknown code
 *
 * @throws RangeError if `color` is not an integer from 0 to 2^32 - 1
 */
export function displayRgb(color: number): number {
  return wasm.colorDisplayRgb(integer(color, "a color code"));
}

/**
 * a point of a stroke, in the same units whichever way the page stores it
 *
 * Its place is in the page's own coordinates;
 * {@link PageView.frame | `frame`} maps it onto the page as it is shown.
 */
export interface StrokePoint {
  /**
   * horizontal position, from the page's center line on a version 6 page and
   * from its left edge on a version 3 or 5 page
   */
  x: number;
  /** vertical position, from the page's top */
  y: number;
  /** pen speed */
  speed: number;
  /** pen direction, in radians */
  direction: number;
  /** the width the stroke is drawn at here, in the units of `x` */
  width: number;
  /** pen pressure, from 0 to 1 */
  pressure: number;
}

const TAU = Math.fround(2 * Math.PI);

/** what a page's strokes are drawn over: a notebook page, or a pdf or epub page this many PDF points */
export type Over =
  | "notebook"
  | {
      /** the pdf page's width in PDF points */
      width: number;
      /** the pdf page's height in PDF points */
      height: number;
    };

/**
 * where a page's coordinates land on the page as it is shown, from
 * {@link PageView.frame | `frame`}
 *
 * Over a notebook page it gives the screen's pixels as the page stands, and
 * over a document page its PDF points, both from the top left corner.
 */
export class PageTransform {
  readonly #inner: wasm.PageTransform;

  private constructor(inner: wasm.PageTransform) {
    this.#inner = inner;
  }

  /** a stroke point's or a `.rm` highlight's place */
  point(x: number, y: number): [x: number, y: number] {
    const [shownX = 0, shownY = 0] = this.#inner.point(x, y);
    return [shownX, shownY];
  }

  /** a stroke's width, or any other length in the page's units */
  width(width: number): number {
    return this.#inner.width(width);
  }

  /** a highlight rectangle of the page's own file */
  rectangle({ x, y, width, height }: Rectangle): StrokeBounds {
    return bounds(this.#inner.rectangle(x, y, width, height));
  }

  /**
   * a rectangle of a `.highlights` file, such as a `PageHighlight`'s from one
   * or a `HighlightRect`, which counts from the left edge of the page fitted
   * to the screen, whatever the page's version
   */
  highlightRect({ x, y, width, height }: Rectangle): StrokeBounds {
    return bounds(this.#inner.highlightRect(x, y, width, height));
  }
}

const newPageTransform = PageTransform as unknown as new (
  inner: wasm.PageTransform,
) => PageTransform;

/**
 * what places a page's points on the page as it is shown: its format
 * version, the screen it was drawn on, and how far down it is written
 *
 * Get it from {@link PageView.geometry | `geometry`}, or from
 * {@link PageGeometry.blank | `blank`} for a page with no `.rm` file, such as
 * one with only highlights.
 */
export class PageGeometry {
  readonly #inner: wasm.PageGeometry;

  private constructor(inner: wasm.PageGeometry) {
    this.#inner = inner;
  }

  /** the geometry of a page with no `.rm` file, as `Page.blank(model)` has it */
  static blank(model: DeviceModel): PageGeometry {
    return new PageGeometry(wasm.PageGeometry.blank(model));
  }

  /** the `.rm` format version the page is written in: 3, 5 or 6 */
  get formatVersion(): 3 | 5 | 6 {
    return this.#inner.formatVersion() as 3 | 5 | 6;
  }

  /**
   * the screen the page was drawn on, upright, in its pixels: the size it
   * records, or the reMarkable 2's for a page that records none
   */
  get screen(): [width: number, height: number] {
    const [width = 0, height = 0] = this.#inner.screen();
    return [width, height];
  }

  /**
   * the page's size as a document standing `orientation` shows it, taller
   * than the screen for a version 6 page written further down than one
   * screen; the size to lay its template out on
   */
  size(orientation: Orientation): PageSize {
    const [width = 0, height = 0, pageHeight = 0] =
      this.#inner.pageSize(orientation);
    return new PageSize(width, height).scrolled(pageHeight);
  }

  /**
   * how the page's coordinates land on the page shown standing
   * `orientation` over `over`, as {@link PageView.frame | `frame`} says, or
   * `undefined` over a document page whose size is not a finite number above 0
   */
  frame(orientation: Orientation, over: Over): PageTransform | undefined {
    const [width, height] =
      over === "notebook" ? [undefined, undefined] : [over.width, over.height];
    const made = this.#inner.frame(orientation, width, height);
    return made === undefined ? undefined : new newPageTransform(made);
  }
}

const newPageGeometry = PageGeometry as unknown as new (
  inner: wasm.PageGeometry,
) => PageGeometry;

function bounds(raw: Float32Array): StrokeBounds {
  const [minX = 0, minY = 0, maxX = 0, maxY = 0] = raw;
  return { minX, minY, maxX, maxY };
}

/**
 * the width setting codes of a page's typed text; a page keeps a code not
 * listed here, which lays the text out as `Wide` does
 */
export const TextWidth = {
  /** the narrow column */
  Narrow: 0,
  /** the medium column */
  Medium: 1,
  /** the widest column */
  Wide: 2,
} as const;

/** a format a run of typed text is in */
export type TextFormat = "bold" | "italic";

/** where a new item goes in a layer: first, last, or after an item, erased or not */
export type At =
  | "start"
  | "end"
  | {
      /** the item's slot */
      after: bigint;
    };

/**
 * a page's version, which moves with every edit; pass it back to
 * {@link PageView.changesSince | `changesSince`}
 */
export interface PageVersion {
  /** the stamp of the page the version is of */
  readonly stamp: number;
  /** the version's number */
  readonly number: bigint;
}

const UNLISTED = 1;

/** an id that names an item of a page in every copy of it */
abstract class LastingId {
  /** @internal */
  readonly bytes: Uint8Array;

  protected constructor(bytes: Uint8Array) {
    this.bytes = bytes;
  }

  /**
   * the install that made the item, as a uuid, or `undefined` when the page's
   * author table does not list it
   */
  get install(): string | undefined {
    if (this.bytes[0] === UNLISTED) {
      return undefined;
    } else {
      const hex = toHex(this.bytes, 1, 16);
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    }
  }

  /** the making author's counter for the item */
  get counter(): bigint {
    return new DataView(
      this.bytes.buffer,
      this.bytes.byteOffset + 17,
      8,
    ).getBigUint64(0, true);
  }

  /** whether `other` names the same item */
  equals(other: LastingId): boolean {
    return this.key === other.key;
  }

  /** @internal */
  get key(): string {
    return toHex(this.bytes);
  }

  /** the install or the unlisted author number, a colon, and the counter */
  toString(): string {
    return `${this.install ?? this.bytes[1]}:${this.counter}`;
  }
}

/** the id of a layer, the same in every copy of a page */
export class LayerId extends LastingId {
  /** the page's root, which holds its layers and is not one itself */
  static readonly ROOT = new LayerId(
    Uint8Array.from([
      UNLISTED,
      0,
      ...new Array(15).fill(0),
      1,
      0,
      0,
      0,
      0,
      0,
      0,
      0,
    ]),
  );

  /** @internal */
  declare readonly isLayer: true;
}

const newLayerId = LayerId as unknown as new (bytes: Uint8Array) => LayerId;

/** the id of a stroke or highlight, the same in every copy of a page */
export class DrawnId extends LastingId {
  /** @internal */
  declare readonly isDrawn: true;
}

const newDrawnId = DrawnId as unknown as new (bytes: Uint8Array) => DrawnId;

function layerAt(reader: Reader, at: number): LayerId | undefined {
  const raw = reader.rawId(at);
  return raw === undefined ? undefined : new newLayerId(raw);
}

/** the smallest rectangle holding a stroke's points */
export interface StrokeBounds {
  /** the least x */
  minX: number;
  /** the least y */
  minY: number;
  /** the greatest x */
  maxX: number;
  /** the greatest y */
  maxY: number;
}

/**
 * a rectangle a highlight covers, placed like a version 6 {@link blocks.FloatPoint}:
 * x from the page's center line, y from its top
 */
export interface Rectangle {
  /** the left edge */
  x: number;
  /** the top edge */
  y: number;
  /** the width */
  width: number;
  /** the height */
  height: number;
}

const HEADER = 40;
const STEP = 96;
const STROKE = 96;
const HIGHLIGHT = 80;
const ITEM = 16;

const STROKE_HAS_RGBA = 1;
const STROKE_HAS_BOUNDS = 2;
const STROKE_ERASED = 4;
const HIGHLIGHT_HAS_RGBA = 1;
const HIGHLIGHT_HAS_START = 2;
const HIGHLIGHT_HAS_LENGTH = 4;
const HIGHLIGHT_ERASED = 8;

/**
 * a stroke of a page, read from the buffer that showed it as its fields are
 * asked for
 *
 * One erased by a later step of the same changes has nothing but its slot.
 */
export class Stroke {
  readonly #reader: Reader;
  readonly #at: number;
  #stored: Float32Array | undefined;
  #points: StrokePoint[] | undefined;

  private constructor(reader: Reader, at: number) {
    this.#reader = reader;
    this.#at = at;
  }

  /** the number that names it while the page is held */
  get slot(): bigint {
    return this.#reader.bigU64(this.#at);
  }

  /** whether a later step of the same changes erased it */
  get erased(): boolean {
    return (this.#reader.u8(this.#at + 32) & STROKE_ERASED) !== 0;
  }

  /** its id, the same in every copy of the page */
  get id(): DrawnId | undefined {
    const raw = this.#reader.rawId(this.#at + 64);
    return raw === undefined ? undefined : new newDrawnId(raw);
  }

  /** the pen code, named by {@link Pen} */
  get pen(): number {
    return this.#reader.u32(this.#at + 8);
  }

  /** the color code, named by {@link Color} */
  get color(): number {
    return this.#reader.u32(this.#at + 12);
  }

  /** the color as `0xAARRGGBB`, if it has one */
  get colorRgba(): number | undefined {
    return (this.#reader.u8(this.#at + 32) & STROKE_HAS_RGBA) === 0
      ? undefined
      : this.#reader.u32(this.#at + 16);
  }

  /** the length at which it starts */
  get startingLength(): number {
    return this.#reader.f32(this.#at + 20);
  }

  /** its width, scaled */
  get thicknessScale(): number {
    return this.#reader.f64(this.#at + 24);
  }

  /** how its points are stored, or `undefined` for a form this version cannot read */
  get encoding(): PointEncoding | undefined {
    switch (this.#reader.u8(this.#at + 33)) {
      case 1:
        return "float";
      case 2:
        return "packed";
      default:
        return undefined;
    }
  }

  /** how many points it has */
  get pointCount(): number {
    return this.#reader.u32(this.#at + 36);
  }

  /** the smallest rectangle holding its points, if the page records it */
  get bounds(): StrokeBounds | undefined {
    const reader = this.#reader;
    const at = this.#at;
    return (reader.u8(at + 32) & STROKE_HAS_BOUNDS) === 0
      ? undefined
      : {
          minX: reader.f32(at + 44),
          minY: reader.f32(at + 48),
          maxX: reader.f32(at + 52),
          maxY: reader.f32(at + 56),
        };
  }

  /** the points, in the same units whichever way the page stores them */
  points(): StrokePoint[] {
    this.#points ??= this.#decodePoints();
    return this.#points;
  }

  /**
   * the points as the page stores them, {@link POINT_FIELDS} numbers each: x,
   * y, speed, width, direction, pressure, as {@link NewStroke.points} takes
   * them; packed points keep speed and width in quarters, and direction and
   * pressure out of 255
   */
  storedPoints(): Float32Array {
    this.#stored ??= this.#readPoints();
    return this.#stored;
  }

  /**
   * the points as the page stores them, {@link pointSize} bytes each in its
   * {@link Stroke.encoding | `encoding`}
   */
  pointBytes(): Uint8Array {
    const reader = this.#reader;
    const encoding = this.encoding;
    const count = this.pointCount;
    if (encoding === undefined || count === 0) {
      return new Uint8Array();
    } else {
      const from = reader.u32(this.#at + 40);
      const length = count * pointSize(encoding);
      reader.need(from, length);
      const { view } = reader;
      return new Uint8Array(
        view.buffer,
        view.byteOffset + from,
        length,
      ).slice();
    }
  }

  #decodePoints(): StrokePoint[] {
    const stored = this.storedPoints();
    const packed = this.encoding === "packed";
    const points: StrokePoint[] = [];
    for (let at = 0; at < stored.length; at += POINT_FIELDS) {
      const [x = 0, y = 0, speed = 0, width = 0, direction = 0, pressure = 0] =
        stored.subarray(at, at + POINT_FIELDS);
      points.push(
        packed
          ? {
              x,
              y,
              speed: speed / 4,
              direction: Math.fround(Math.fround(direction * TAU) / 255),
              width: width / 4,
              pressure: Math.fround(pressure / 255),
            }
          : { x, y, speed, direction, width, pressure },
      );
    }
    return points;
  }

  #readPoints(): Float32Array {
    const reader = this.#reader;
    const { view } = reader;
    const count = this.pointCount;
    const packed = this.encoding === "packed";
    const points = new Float32Array(count * POINT_FIELDS);
    if (count === 0) {
      return points;
    }
    let from = reader.u32(this.#at + 40);
    reader.need(from, count * pointSize(packed ? "packed" : "float"));
    if (packed) {
      for (let to = 0; to < points.length; to += POINT_FIELDS) {
        points[to] = view.getFloat32(from, true);
        points[to + 1] = view.getFloat32(from + 4, true);
        points[to + 2] = view.getUint16(from + 8, true);
        points[to + 3] = view.getUint16(from + 10, true);
        points[to + 4] = view.getUint8(from + 12);
        points[to + 5] = view.getUint8(from + 13);
        from += 14;
      }
    } else {
      for (let to = 0; to < points.length; to += POINT_FIELDS) {
        points[to] = view.getFloat32(from, true);
        points[to + 1] = view.getFloat32(from + 4, true);
        points[to + 2] = view.getFloat32(from + 8, true);
        // the file keeps direction before width
        points[to + 3] = view.getFloat32(from + 16, true);
        points[to + 4] = view.getFloat32(from + 12, true);
        points[to + 5] = view.getFloat32(from + 20, true);
        from += 24;
      }
    }
    return points;
  }
}

const newStroke = Stroke as unknown as new (
  reader: Reader,
  at: number,
) => Stroke;

/**
 * a highlight of a page, read from the buffer that showed it as its fields
 * are asked for
 */
export class Highlight {
  readonly #reader: Reader;
  readonly #at: number;

  private constructor(reader: Reader, at: number) {
    this.#reader = reader;
    this.#at = at;
  }

  /** the number that names it while the page is held */
  get slot(): bigint {
    return this.#reader.bigU64(this.#at);
  }

  /** whether a later step of the same changes erased it */
  get erased(): boolean {
    return (this.#reader.u8(this.#at + 24) & HIGHLIGHT_ERASED) !== 0;
  }

  /** its id, the same in every copy of the page */
  get id(): DrawnId | undefined {
    const raw = this.#reader.rawId(this.#at + 48);
    return raw === undefined ? undefined : new newDrawnId(raw);
  }

  /** the color code, named by {@link Color} */
  get color(): number {
    return this.#reader.u32(this.#at + 8);
  }

  /** the color as `0xAARRGGBB`, if it has one */
  get colorRgba(): number | undefined {
    return this.#flag(HIGHLIGHT_HAS_RGBA, 12);
  }

  /** the offset into the underlying text, if recorded */
  get start(): number | undefined {
    return this.#flag(HIGHLIGHT_HAS_START, 16);
  }

  /** the length of the range, if recorded */
  get length(): number | undefined {
    return this.#flag(HIGHLIGHT_HAS_LENGTH, 20);
  }

  #flag(bit: number, at: number): number | undefined {
    return (this.#reader.u8(this.#at + 24) & bit) === 0
      ? undefined
      : this.#reader.u32(this.#at + at);
  }

  /** the highlighted text */
  get text(): string {
    return this.#reader.text(this.#at + 32) ?? "";
  }

  /** the rectangles it covers */
  rectangles(): Rectangle[] {
    const reader = this.#reader;
    const count = reader.u32(this.#at + 28);
    const first = reader.u32(this.#at + 40);
    const rectangles: Rectangle[] = [];
    for (let index = 0; index < count; index += 1) {
      const at = first + index * 32;
      rectangles.push({
        x: reader.f64(at),
        y: reader.f64(at + 8),
        width: reader.f64(at + 16),
        height: reader.f64(at + 24),
      });
    }
    return rectangles;
  }
}

const newHighlight = Highlight as unknown as new (
  reader: Reader,
  at: number,
) => Highlight;

/** one thing a layer shows, in order */
export type Shown =
  | {
      /** the item discriminant */
      kind: "layer";
      /** a nested layer */
      layer: LayerId;
    }
  | {
      /** the item discriminant */
      kind: "stroke";
      /** the stroke */
      stroke: Stroke;
    }
  | {
      /** the item discriminant */
      kind: "highlight";
      /** the highlight */
      highlight: Highlight;
    }
  | {
      /** the item discriminant */
      kind: "text";
      /** the text item's slot; its value is not read */
      slot: bigint;
    };

/** a page's typed text */
export interface PageText {
  /** the characters, paragraphs separated by newlines */
  text: string;
  /** inline format codes, each with its offset in `text` in UTF-16 code units */
  formats: [offset: number, code: number][];
  /** each paragraph's style code, `undefined` where none was set */
  styles: (number | undefined)[];
  /** the text box's left edge */
  x: number;
  /** the text box's top edge */
  y: number;
  /** the text box's width */
  width: number;
}

/**
 * what a reader of a page shows differently, as a step to apply in order
 *
 * An `index` counts the items its layer shows as they stand when the step is
 * applied, and text offsets count UTF-16 code units. A layer not seen before
 * starts with no items and no name.
 */
export type PageChange =
  | {
      /** a nested layer is shown */
      kind: "layerAdd";
      /** the layer holding it, {@link LayerId.ROOT} for a page's own layers */
      parent: LayerId;
      /** where */
      index: number;
      /** the layer */
      layer: LayerId;
    }
  | {
      /** a layer's name and visibility */
      kind: "layerSet";
      /** the layer */
      layer: LayerId;
      /** its name, if one was set */
      label?: string;
      /** whether it is shown, if that was set */
      visible?: boolean;
    }
  | {
      /** a stroke is shown */
      kind: "strokeAdd";
      /** the layer */
      layer: LayerId;
      /** where */
      index: number;
      /** the stroke */
      stroke: Stroke;
    }
  | {
      /** a highlight is shown */
      kind: "highlightAdd";
      /** the layer */
      layer: LayerId;
      /** where */
      index: number;
      /** the highlight */
      highlight: Highlight;
    }
  | {
      /** a text item is shown */
      kind: "textItemAdd";
      /** the layer */
      layer: LayerId;
      /** where */
      index: number;
      /** the item's slot */
      slot: bigint;
    }
  | {
      /** an item is no longer shown */
      kind: "itemRemove";
      /** the layer */
      layer: LayerId;
      /** where */
      index: number;
    }
  | {
      /** a layer's items, all of them */
      kind: "layerReset";
      /** the layer */
      layer: LayerId;
      /** what it shows, in order */
      items: Shown[];
    }
  | {
      /**
       * typed text is replaced
       *
       * The format codes strictly inside what goes go with it, and those at
       * either end of it stay at `start`, before what comes in.
       */
      kind: "textSplice";
      /** where */
      start: number;
      /** how many code units go */
      removed: number;
      /** what comes in their place */
      inserted: string;
      /** format codes that come in, at offsets into `inserted` */
      formats: [offset: number, code: number][];
    }
  | {
      /** the typed text, all of it */
      kind: "textReset";
      /** the text, or `undefined` when the page has none */
      text?: PageText;
    }
  | {
      /** a paragraph's style */
      kind: "paragraphStyle";
      /** the paragraph, counted from 0 */
      paragraph: number;
      /** its style code, if one was set */
      style?: number;
    }
  | {
      /** the page's own settings */
      kind: "scene";
      /** the selected layer */
      currentLayer?: LayerId;
      /** whether the template is shown */
      backgroundVisible?: boolean;
      /** whether the underlying document is shown */
      rootDocumentVisible?: boolean;
      /** the page size in device pixels */
      paperSize?: [width: number, height: number];
    };

/** leaves out the keys that hold `undefined`, as an optional property is left out */
function defined<T extends PageChange>(value: T): T {
  for (const key of Object.keys(value) as (keyof T)[]) {
    if (value[key] === undefined) {
      delete value[key];
    }
  }
  return value;
}

class Strokes extends ViewList<Stroke> {
  readonly #reader: Reader;
  readonly #first: number;

  constructor(reader: Reader, first: number, length: number) {
    super(length);
    this.#reader = reader;
    this.#first = first;
  }

  protected override make(index: number): Stroke {
    return new newStroke(this.#reader, this.#first + index * STROKE);
  }
}

class Highlights extends ViewList<Highlight> {
  readonly #reader: Reader;
  readonly #first: number;

  constructor(reader: Reader, first: number, length: number) {
    super(length);
    this.#reader = reader;
    this.#first = first;
  }

  protected override make(index: number): Highlight {
    return new newHighlight(this.#reader, this.#first + index * HIGHLIGHT);
  }
}

function listed<Value>(table: ViewList<Value>, index: number): Value {
  const found = table.at(index);
  if (found === undefined) {
    throw new ViewError(`${index} is outside a table of ${table.length}`);
  } else {
    return found;
  }
}

/**
 * what a page shows differently since a version, as steps to apply in order;
 * made by {@link PageView.changesSince | `changesSince`}
 *
 * It holds everything as one buffer, copied out of the core once, and each
 * step, stroke and point is read from it only when asked for.
 */
export class PageChanges implements Iterable<PageChange> {
  readonly #reader: Reader;
  readonly #steps: number;
  /** the page version these bring a reader to */
  readonly version: PageVersion;
  /**
   * whether to forget everything shown before applying them: they then show
   * the whole page from nothing
   */
  readonly reset: boolean;
  /** every stroke the steps show, in the order first shown */
  readonly strokes: ViewList<Stroke>;
  /** every highlight the steps show, in the order first shown */
  readonly highlights: ViewList<Highlight>;

  private constructor(bytes: Uint8Array) {
    const reader = new Reader(bytes, KIND.page);
    this.#reader = reader;
    this.version = { stamp: reader.u32(16), number: reader.bigU64(8) };
    this.reset = reader.u8(20) === 1;
    this.#steps = reader.u32(24);
    const strokes = reader.u32(28);
    const highlights = reader.u32(32);
    const strokesAt = HEADER + this.#steps * STEP;
    const highlightsAt = strokesAt + strokes * STROKE;
    reader.need(HEADER, highlightsAt + highlights * HIGHLIGHT - HEADER);
    this.strokes = new Strokes(reader, strokesAt, strokes);
    this.highlights = new Highlights(reader, highlightsAt, highlights);
  }

  /** whether there is nothing to apply */
  get isEmpty(): boolean {
    return this.#steps === 0 && !this.reset;
  }

  /**
   * the steps, in the order to apply them
   *
   * Throws a `ViewError` at a step this version of the package cannot read:
   * applying the ones after it would show a page that is not the one held.
   */
  *[Symbol.iterator](): Iterator<PageChange> {
    for (let index = 0; index < this.#steps; index += 1) {
      const change = this.#step(HEADER + index * STEP);
      if (change !== undefined) {
        yield change;
      }
    }
  }

  #formats(at: number): [number, number][] {
    const reader = this.#reader;
    const [count, first] = reader.list(at);
    const formats: [number, number][] = [];
    for (let index = 0; index < count; index += 1) {
      const entry = first + index * 8;
      formats.push([reader.u32(entry), reader.u32(entry + 4)]);
    }
    return formats;
  }

  #text(at: number): PageText {
    const reader = this.#reader;
    const [count, first] = reader.list(at + 32);
    const styles: (number | undefined)[] = [];
    for (let index = 0; index < count; index += 1) {
      const code = reader.u32(first + index * 4);
      styles.push(code === ABSENT ? undefined : code);
    }
    return {
      text: reader.text(at + 24) ?? "",
      formats: this.#formats(at + 20),
      styles,
      x: reader.f64(at),
      y: reader.f64(at + 8),
      width: reader.f32(at + 16),
    };
  }

  #items(at: number): Shown[] {
    const reader = this.#reader;
    const [count, first] = reader.list(at);
    const items: Shown[] = [];
    for (let index = 0; index < count; index += 1) {
      const entry = first + index * ITEM;
      const value = reader.u32(entry + 4);
      switch (reader.u8(entry)) {
        case 1:
          items.push({
            kind: "layer",
            layer: new newLayerId(reader.rawId(value) ?? LayerId.ROOT.bytes),
          });
          break;
        case 2:
          items.push({ kind: "stroke", stroke: listed(this.strokes, value) });
          break;
        case 3:
          items.push({
            kind: "highlight",
            highlight: listed(this.highlights, value),
          });
          break;
        case 4:
          items.push({ kind: "text", slot: reader.bigU64(entry + 8) });
          break;
        default:
          throw new ViewError(
            `a layer holds an item of kind ${reader.u8(entry)}`,
          );
      }
    }
    return items;
  }

  #step(at: number): PageChange | undefined {
    const reader = this.#reader;
    const flags = reader.u8(at + 1);
    const index = reader.u32(at + 4);
    const layer = layerAt(reader, at + 8) ?? LayerId.ROOT;
    const first = reader.u32(at + 80);
    switch (reader.u8(at)) {
      case 1:
        return {
          kind: "layerAdd",
          parent: layer,
          index,
          layer: layerAt(reader, at + 40) ?? LayerId.ROOT,
        };
      case 2:
        return defined({
          kind: "layerSet",
          layer,
          label: reader.text(at + 80),
          visible: optionalBool(flags & 3),
        });
      case 3:
        return {
          kind: "strokeAdd",
          layer,
          index,
          stroke: listed(this.strokes, first),
        };
      case 4:
        return {
          kind: "highlightAdd",
          layer,
          index,
          highlight: listed(this.highlights, first),
        };
      case 5:
        return {
          kind: "textItemAdd",
          layer,
          index,
          slot: reader.bigU64(at + 72),
        };
      case 6:
        return { kind: "itemRemove", layer, index };
      case 7:
        return { kind: "layerReset", layer, items: this.#items(at + 80) };
      case 8:
        return {
          kind: "textSplice",
          start: index,
          removed: first,
          inserted: reader.text(at + 84) ?? "",
          formats: this.#formats(at + 92),
        };
      case 9:
        return flags === 1
          ? { kind: "textReset", text: this.#text(first) }
          : { kind: "textReset" };
      case 10:
        return defined({
          kind: "paragraphStyle",
          paragraph: index,
          style: first === ABSENT ? undefined : first,
        });
      case 11:
        return defined({
          kind: "scene",
          currentLayer: layerAt(reader, at + 40),
          backgroundVisible: optionalBool(flags & 3),
          rootDocumentVisible: optionalBool((flags >> 2) & 3),
          paperSize:
            reader.u32(at + 88) === 1
              ? ([first, reader.u32(at + 84)] as [number, number])
              : undefined,
        });
      case 0:
        // something this format version cannot say, which a reset may leave out
        if (this.reset) {
          return undefined;
        } else {
          throw new ViewError("a step no page shows is among changes to one");
        }
      default:
        throw new ViewError(
          `a page changed by a step of kind ${reader.u8(at)}`,
        );
    }
  }
}

const newPageChanges = PageChanges as unknown as new (
  bytes: Uint8Array,
) => PageChanges;

/** a layer's state as the steps of a reset leave it */
interface NodeState {
  id: LayerId;
  label?: string;
  visible?: boolean;
  items: Shown[];
}

/** what a whole page shows, from a reset */
class Shows {
  readonly nodes = new Map<string, NodeState>();
  readonly strokes = new Map<bigint, Stroke>();
  readonly highlights = new Map<bigint, Highlight>();
  currentLayer: LayerId | undefined;
  paperSize: [number, number] | undefined;
  text: PageText | undefined;

  constructor(changes: PageChanges) {
    for (const stroke of changes.strokes) {
      this.strokes.set(stroke.slot, stroke);
    }
    for (const highlight of changes.highlights) {
      this.highlights.set(highlight.slot, highlight);
    }
    for (const change of changes) {
      this.#apply(change);
    }
  }

  node(id: LayerId): NodeState {
    let node = this.nodes.get(id.key);
    if (node === undefined) {
      node = { id, items: [] };
      this.nodes.set(id.key, node);
    }
    return node;
  }

  #apply(change: PageChange): void {
    switch (change.kind) {
      case "layerAdd":
        this.node(change.parent).items.splice(change.index, 0, {
          kind: "layer",
          layer: change.layer,
        });
        break;
      case "layerSet": {
        const node = this.node(change.layer);
        node.label = change.label ?? node.label;
        node.visible = change.visible ?? node.visible;
        break;
      }
      case "strokeAdd":
        this.node(change.layer).items.splice(change.index, 0, {
          kind: "stroke",
          stroke: change.stroke,
        });
        break;
      case "highlightAdd":
        this.node(change.layer).items.splice(change.index, 0, {
          kind: "highlight",
          highlight: change.highlight,
        });
        break;
      case "textItemAdd":
        this.node(change.layer).items.splice(change.index, 0, {
          kind: "text",
          slot: change.slot,
        });
        break;
      case "itemRemove":
        this.node(change.layer).items.splice(change.index, 1);
        break;
      case "layerReset":
        this.node(change.layer).items = [...change.items];
        break;
      case "textReset":
        this.text = change.text;
        break;
      case "scene":
        this.currentLayer = change.currentLayer;
        this.paperSize = change.paperSize;
        break;
      default:
        break;
    }
  }

  /** the strokes and highlights of `node`, nested layers included, in order */
  drawn(node: LayerId, out: Shown[], depth: number = 0): Shown[] {
    if (depth <= 64) {
      for (const item of this.nodes.get(node.key)?.items ?? []) {
        if (item.kind === "layer") {
          this.drawn(item.layer, out, depth + 1);
        } else if (item.kind !== "text") {
          out.push(item);
        }
      }
    }
    return out;
  }
}

/** a layer of a page as it stood when read */
export class Layer {
  readonly #shows: Shows;
  readonly #view: PageView;
  /** the id that names it in every copy of the page */
  readonly id: LayerId;
  /** its name, empty if it has none */
  readonly name: string;
  /** whether it is shown */
  readonly visible: boolean;
  /** whether it is the page's selected layer */
  readonly current: boolean;

  private constructor(shows: Shows, view: PageView, id: LayerId) {
    this.#shows = shows;
    this.#view = view;
    this.id = id;
    const node = shows.nodes.get(id.key);
    this.name = node?.label ?? "";
    this.visible = node?.visible ?? true;
    this.current = shows.currentLayer?.equals(id) ?? false;
  }

  /** its strokes, nested layers' included, in drawing order */
  strokes(): Stroke[] {
    return this.#shows
      .drawn(this.id, [])
      .flatMap((item) => (item.kind === "stroke" ? [item.stroke] : []));
  }

  /** its highlights, nested layers' included, in order */
  highlights(): Highlight[] {
    return this.#shows
      .drawn(this.id, [])
      .flatMap((item) => (item.kind === "highlight" ? [item.highlight] : []));
  }

  /** whether `slot` names a stroke or highlight of the layer, erased or not */
  contains(slot: bigint): boolean {
    return this.#view.host().layerContains(this.id.bytes, slot);
  }
}

const newLayer = Layer as unknown as new (
  shows: Shows,
  view: PageView,
  id: LayerId,
) => Layer;

/** what reads a page, which every page class has */
interface ReadHost {
  version(): unknown[];
  changesSince(stamp?: number, number?: bigint): Uint8Array;
  toBytes(): Uint8Array;
  authors(): string[];
  readOnly(): boolean;
  damage(): unknown;
  legacy(): unknown;
  toBlocks(): unknown;
  legacyVersion(): number | undefined;
  layerContains(layer: Uint8Array, slot: bigint): boolean;
  hasText(): boolean;
  textWidth(): number | undefined;
  contentBounds(): Float32Array | undefined;
  formatVersion(): number;
  screen(): Uint32Array;
  pageSize(orientation: string): Float32Array;
  frame(
    orientation: string,
    width: number | undefined,
    height: number | undefined,
  ): wasm.PageTransform | undefined;
  geometry(): wasm.PageGeometry;
}

/** what edits a page, which every editable page class has */
interface EditHost {
  addLayer(name: string): Uint8Array;
  drawingLayer(): Uint8Array;
  addStrokes(
    layer: Uint8Array,
    place: string,
    after: bigint | undefined,
    strokes: Uint8Array,
  ): BigUint64Array;
  addHighlight(
    layer: Uint8Array,
    place: string,
    after: bigint | undefined,
    highlight: NewHighlight,
  ): bigint;
  erase(layer: Uint8Array, slots: BigUint64Array): void;
  renameLayer(layer: Uint8Array, name: string): void;
  setLayerVisible(layer: Uint8Array, visible: boolean): void;
  makeLayerCurrent(layer: Uint8Array): void;
  createText(model: string): void;
  replaceText(start: number, end: number, text: string): void;
  insertFormatted(at: number, text: string, format: string): void;
  insertFormat(at: number, code: number): void;
  setTextWidth(code: number): void;
  setParagraphStyle(at: number, code: number): void;
}

/**
 * the reads every page shares: its layers, strokes, highlights and typed
 * text, and what changed since a version
 *
 * The reads come from one copy of the whole page out of the core, made again
 * only once the page's version has moved.
 */
export abstract class PageView {
  #shows: [PageVersion, Shows] | undefined;

  /** @internal */
  abstract host(): ReadHost;

  /** the page's version, which moves with every edit */
  get version(): PageVersion {
    const [stamp, number] = this.host().version() as [number, bigint];
    return { stamp, number };
  }

  /**
   * what a reader shows differently since `version`, as steps to apply in
   * order; or everything the page shows from nothing, when `version` is
   * omitted or too far back to say
   */
  changesSince(version?: PageVersion): PageChanges {
    return new newPageChanges(
      this.host().changesSince(version?.stamp, version?.number),
    );
  }

  #read(): Shows {
    const version = this.version;
    const held = this.#shows;
    if (
      held !== undefined &&
      held[0].stamp === version.stamp &&
      held[0].number === version.number
    ) {
      return held[1];
    } else {
      const shows = new Shows(this.changesSince());
      this.#shows = [version, shows];
      return shows;
    }
  }

  /** the page's layers, in order */
  layers(): Layer[] {
    const shows = this.#read();
    return (shows.nodes.get(LayerId.ROOT.key)?.items ?? []).flatMap((item) =>
      item.kind === "layer" ? [new newLayer(shows, this, item.layer)] : [],
    );
  }

  /** the layer with this id */
  layer(id: LayerId): Layer | undefined {
    return this.layers().find((layer) => layer.id.equals(id));
  }

  /** the stroke a slot names, if it names one */
  stroke(slot: bigint): Stroke | undefined {
    return this.#read().strokes.get(slot);
  }

  /** the highlight a slot names, if it names one */
  highlight(slot: bigint): Highlight | undefined {
    return this.#read().highlights.get(slot);
  }

  /** the typed text, if the page has any */
  text(): PageText | undefined {
    return this.#read().text;
  }

  /**
   * the typed text's width setting, named by {@link TextWidth}, if the page
   * records one
   */
  get textWidth(): number | undefined {
    return this.host().textWidth();
  }

  /** the page size in device pixels, if the page records one */
  get paperSize(): [width: number, height: number] | undefined {
    return this.#read().paperSize;
  }

  /** the `.rm` format version the page is written in: 3, 5 or 6 */
  get formatVersion(): 3 | 5 | 6 {
    return this.host().formatVersion() as 3 | 5 | 6;
  }

  /**
   * the screen the page was drawn on, upright, in its pixels: the size it
   * records, or the reMarkable 2's for a page that records none
   */
  get screen(): [width: number, height: number] {
    const [width = 0, height = 0] = this.host().screen();
    return [width, height];
  }

  /**
   * the page's size as a document standing `orientation` shows it, taller
   * than the screen for a version 6 page written further down than one
   * screen; the size to lay its template out on
   */
  size(orientation: Orientation): PageSize {
    const [width = 0, height = 0, pageHeight = 0] =
      this.host().pageSize(orientation);
    return new PageSize(width, height).scrolled(pageHeight);
  }

  /**
   * how the page's coordinates land on the page shown standing
   * `orientation` over `over`, or `undefined` over a document page whose size
   * is not a finite number above 0
   *
   * A version 6 page counts x from the page's center line and, over a
   * document page, 227 of its units to the inch of the PDF page; a version 3
   * or 5 page counts x from the left edge, fits a document page to the
   * 1404×1872 screen, and records a landscape page on the upright screen,
   * which the transform turns a quarter counterclockwise. The rectangles of a
   * `.highlights` file count as a version 5 page's do, upright.
   */
  frame(orientation: Orientation, over: Over): PageTransform | undefined {
    const [width, height] =
      over === "notebook" ? [undefined, undefined] : [over.width, over.height];
    const made = this.host().frame(orientation, width, height);
    return made === undefined ? undefined : new newPageTransform(made);
  }

  /**
   * what places the page's points on the page as it is shown, which
   * {@link PageGeometry.blank} gives for a page with no `.rm` file
   */
  geometry(): PageGeometry {
    return new newPageGeometry(this.host().geometry());
  }

  /**
   * the smallest rectangle holding everything on the page, or undefined for an
   * empty page; a `maxY` past the screen height is the height for
   * `PageSize.scrolled`
   */
  get contentBounds(): StrokeBounds | undefined {
    const raw = this.host().contentBounds();
    if (raw === undefined) {
      return undefined;
    } else {
      return bounds(raw);
    }
  }

  /** the install ids the page's author table lists */
  authors(): string[] {
    return this.host().authors();
  }

  /** whether the page can only be read: a version 3 or 5 page, or a damaged one */
  get readOnly(): boolean {
    return this.host().readOnly();
  }

  /** why the page's items give no order, if they do not */
  get damage(): ResolveError | undefined {
    return this.host().damage() as ResolveError | undefined;
  }

  /** 3 or 5 for a page of that older version, which can only be read */
  get legacyVersion(): 3 | 5 | undefined {
    return this.host().legacyVersion() as 3 | 5 | undefined;
  }

  /** the version 3 or 5 page as read, or `undefined` for a version 6 page */
  legacy(): LegacyPage | undefined {
    const read = this.host().legacy();
    return read === undefined ? undefined : LegacyPage.of(read);
  }

  /** the page as blocks, which are none for a version 3 or 5 page */
  toBlocks(): BlocksPage {
    return BlocksPage.of(this.host().toBlocks());
  }

  /** the page as a `.rm` file */
  toBytes(): Uint8Array {
    return this.host().toBytes();
  }
}

/** a stroke to draw; every field is the caller's, as the tablet would write it */
export interface NewStroke {
  /** the pen code, named by {@link Pen} */
  pen: number;
  /** the color code, named by {@link Color} */
  color: number;
  /** the color as `0xAARRGGBB` */
  colorRgba?: number;
  /** the width, scaled; 1 if omitted */
  thicknessScale?: number;
  /** the length at which the stroke starts; 0 if omitted */
  startingLength?: number;
  /**
   * how to store the points; `"packed"`, the tablet's own, if omitted, which
   * keeps speed and width as 16-bit integers and direction and pressure as bytes
   */
  encoding?: PointEncoding;
  /**
   * the points in order, {@link POINT_FIELDS} numbers each: x, y, speed,
   * width, direction, pressure
   */
  points: Float32Array;
}

/** a highlight to add */
export interface NewHighlight {
  /** the color code, named by {@link Color} */
  color: number;
  /** the color as `0xAARRGGBB` */
  colorRgba?: number;
  /** the highlighted text */
  text: string;
  /** the offset into the underlying text */
  start?: number;
  /** the length of the range */
  length?: number;
  /** the rectangles it covers */
  rectangles: Rectangle[];
}

const STROKES_HEADER = 16;
const STROKE_IN = 32;

/** strokes as the one buffer the core reads them from */
function encodeStrokes(strokes: readonly NewStroke[]): Uint8Array {
  let numbers = 0;
  for (const { points } of strokes) {
    if (points.length % POINT_FIELDS !== 0) {
      throw new TypeError(
        `${points.length} numbers are not a whole number of points of ${POINT_FIELDS}`,
      );
    }
    numbers += points.length;
  }
  const pointsAt = STROKES_HEADER + strokes.length * STROKE_IN;
  const buffer = new ArrayBuffer(pointsAt + numbers * 4);
  const view = new DataView(buffer);
  view.setUint8(0, 0x52);
  view.setUint8(1, 0x4d);
  view.setUint8(2, KIND.strokes);
  view.setUint8(3, FORMAT_VERSION);
  view.setUint32(4, buffer.byteLength, true);
  view.setUint32(8, strokes.length, true);
  let at = STROKES_HEADER;
  let written = pointsAt;
  for (const stroke of strokes) {
    view.setUint32(at, stroke.pen, true);
    view.setUint32(at + 4, stroke.color, true);
    view.setFloat64(at + 8, stroke.thicknessScale ?? 1, true);
    view.setFloat32(at + 16, stroke.startingLength ?? 0, true);
    view.setUint32(at + 20, stroke.colorRgba ?? 0, true);
    view.setUint8(at + 24, stroke.colorRgba === undefined ? 0 : 1);
    view.setUint8(at + 25, stroke.encoding === "float" ? 1 : 2);
    view.setUint32(at + 28, stroke.points.length / POINT_FIELDS, true);
    for (const value of stroke.points) {
      view.setFloat32(written, value, true);
      written += 4;
    }
    at += STROKE_IN;
  }
  return new Uint8Array(buffer);
}

function place(at: At): [string, bigint | undefined] {
  return typeof at === "string" ? [at, undefined] : ["after", at.after];
}

/** a layer of a page, to edit */
export class LayerEditor {
  readonly #host: () => EditHost;
  /** the layer's id */
  readonly id: LayerId;

  private constructor(host: () => EditHost, id: LayerId) {
    this.#host = host;
    this.id = id;
  }

  /** draw a stroke, returning its slot */
  addStroke(stroke: NewStroke, at: At = "end"): bigint {
    return this.addStrokes([stroke], at)[0] as bigint;
  }

  /**
   * draw strokes, the first at `at` and each after the one before, returning
   * their slots; on an error none is drawn
   */
  addStrokes(strokes: readonly NewStroke[], at: At = "end"): bigint[] {
    const [where, after] = place(at);
    return [
      ...this.#host().addStrokes(
        this.id.bytes,
        where,
        after,
        encodeStrokes(strokes),
      ),
    ];
  }

  /** add a highlight, returning its slot */
  addHighlight(highlight: NewHighlight, at: At = "end"): bigint {
    const [where, after] = place(at);
    return this.#host().addHighlight(this.id.bytes, where, after, highlight);
  }

  /** erase strokes and highlights of this layer, all or none */
  erase(slots: Iterable<bigint>): void {
    this.#host().erase(this.id.bytes, BigUint64Array.from(slots));
  }

  /** rename the layer */
  rename(name: string): void {
    this.#host().renameLayer(this.id.bytes, name);
  }

  /** show or hide the layer */
  setVisible(visible: boolean): void {
    this.#host().setLayerVisible(this.id.bytes, visible);
  }

  /** make the layer the page's selected layer */
  makeCurrent(): void {
    this.#host().makeLayerCurrent(this.id.bytes);
  }
}

const newLayerEditor = LayerEditor as unknown as new (
  host: () => EditHost,
  id: LayerId,
) => LayerEditor;

/** a page's typed text, to edit; offsets count UTF-16 code units */
export class TextEditor {
  readonly #host: () => EditHost;

  private constructor(host: () => EditHost) {
    this.#host = host;
  }

  /**
   * insert `text` at `at`, after an inline format there
   *
   * @throws RangeError if `at` is not an integer from 0 to 2^32 - 1
   */
  insert(at: number, text: string): void {
    const place = integer(at, "a text offset");
    this.#host().replaceText(place, place, text);
  }

  /**
   * erase the characters from `start` to `end`
   *
   * @throws RangeError if `start` or `end` is not an integer from 0 to
   * 2^32 - 1
   */
  erase(start: number, end: number): void {
    this.replace(start, end, "");
  }

  /**
   * replace the characters from `start` to `end` with `text`
   *
   * @throws RangeError if `start` or `end` is not an integer from 0 to
   * 2^32 - 1
   */
  replace(start: number, end: number, text: string): void {
    this.#host().replaceText(
      integer(start, "a text offset"),
      integer(end, "a text offset"),
      text,
    );
  }

  /**
   * insert `text` at `at` in `format`, as a tablet writes a word typed in it
   *
   * @throws RangeError if `at` is not an integer from 0 to 2^32 - 1
   */
  insertFormatted(at: number, text: string, format: TextFormat): void {
    this.#host().insertFormatted(integer(at, "a text offset"), text, format);
  }

  /**
   * insert one inline format code, named by {@link InlineFormat}, at `at`
   *
   * @throws RangeError if `at` or `code` is not an integer from 0 to 2^32 - 1
   */
  insertFormat(at: number, code: number): void {
    this.#host().insertFormat(
      integer(at, "a text offset"),
      integer(code, "a format code"),
    );
  }

  /**
   * set the width setting, named by {@link TextWidth}, and the box to the
   * width a tablet gives it
   *
   * @throws RangeError if `width` is not an integer from 0 to 255
   */
  setWidth(width: number): void {
    this.#host().setTextWidth(integer(width, "a width setting", [0, 0xff]));
  }

  /**
   * set the style, named by {@link ParagraphStyle}, of the paragraph holding
   * `at`
   *
   * @throws RangeError if `at` is not an integer from 0 to 2^32 - 1, or
   * `style` is not one from 0 to 255
   */
  setParagraphStyle(at: number, style: number): void {
    this.#host().setParagraphStyle(
      integer(at, "a text offset"),
      integer(style, "a paragraph style", [0, 0xff]),
    );
  }
}

const newTextEditor = TextEditor as unknown as new (
  host: () => EditHost,
) => TextEditor;

/**
 * a page being edited as one install; every edit shows on the page at once
 *
 * An edit the page refuses throws a `LayerError`, a `TextError` or an
 * `EditError` and changes nothing.
 */
export class PageEditor {
  readonly #host: () => EditHost;
  readonly #view: PageView;

  private constructor(host: () => EditHost, view: PageView) {
    this.#host = host;
    this.#view = view;
  }

  /** the layer with this id, to edit */
  layer(id: LayerId): LayerEditor | undefined {
    return this.#view.layer(id) === undefined
      ? undefined
      : new newLayerEditor(this.#host, id);
  }

  /** the layer to draw on: the current layer, else the first, else a new one */
  drawingLayer(): LayerEditor {
    return new newLayerEditor(
      this.#host,
      new newLayerId(this.#host().drawingLayer()),
    );
  }

  /** add a layer after the page's last one */
  addLayer(name: string): LayerEditor {
    return new newLayerEditor(
      this.#host,
      new newLayerId(this.#host().addLayer(name)),
    );
  }

  /** the typed text to edit, if the page has any */
  text(): TextEditor | undefined {
    return this.#view.host().hasText()
      ? new newTextEditor(this.#host)
      : undefined;
  }

  /**
   * the typed text to edit, made empty in the box the tablet `model` gives it
   * on a page without any
   */
  textOrCreate(model: DeviceModel): TextEditor {
    this.#host().createText(model);
    return new newTextEditor(this.#host);
  }
}

const newPageEditor = PageEditor as unknown as new (
  host: () => EditHost,
  view: PageView,
) => PageEditor;

function letGo(): never {
  throw new TypeError("the page was let go");
}

/**
 * a `.rm` page on its own, read from its bytes or made blank
 *
 * It reads as every page does, through {@link PageView}: its layers,
 * strokes, highlights and typed text, and what changed since a version.
 * {@link Page.editAs | `editAs`} edits it as any install, two copies of one
 * page {@link Page.merge | `merge`}, and {@link PageView.toBytes | `toBytes`}
 * writes it back byte for byte. The client hands pages out held, as
 * {@link ClientPage}, and the library opens them as {@link OpenPage}.
 *
 * @example
 * ```ts
 * const page = Page.parse(bytes);
 * const editor = page.editAs("0f3c8a52-6e1d-4b8e-9a4f-2d7c1b5e8f90");
 * editor
 *   .drawingLayer()
 *   .addStroke({ pen: Pen.Fineliner, color: Color.Black, points });
 * for (const layer of page.layers()) {
 *   console.log(layer.name, layer.strokes().length);
 * }
 * const written = page.toBytes();
 * ```
 */
export class Page extends PageView {
  #inner: wasm.Page | undefined;

  private constructor(inner: wasm.Page) {
    super();
    this.#inner = inner;
  }

  /** read a `.rm` file; a `ReadError` if it is not a page this version reads */
  static parse(bytes: Uint8Array): Page {
    return new Page(wasm.Page.parse(bytes));
  }

  /**
   * an editable copy of a page held as blocks; a `ReadError` if their
   * header is not a version 6 header
   */
  static fromBlocks(blocks: BlocksPage): Page {
    return Page.parse(blocks.toBytes());
  }

  /** a new page as the tablet `model` makes it */
  static blank(model: DeviceModel): Page {
    return new Page(wasm.Page.blank(model));
  }

  /** @internal */
  override host(): wasm.Page {
    return this.#inner ?? letGo();
  }

  /** @internal */
  take(): wasm.Page {
    const inner = this.host();
    this.#inner = undefined;
    return inner;
  }

  /** a copy of the page, which edits of this one leave alone */
  clone(): Page {
    return new Page(this.host().clone());
  }

  /**
   * merge `other`, another copy of the page, into this one; a `MergeError` if
   * that takes a guess, which leaves the page as it was
   */
  merge(other: Page): void {
    this.host().merge(other.host());
  }

  /** an editor of this page that edits as the install `install`, a uuid */
  editAs(install: string): PageEditor {
    const editor = this.host().editAs(install);
    return new newPageEditor(() => {
      this.host();
      return editor;
    }, this);
  }
}

/** @internal */
export const newPage = Page as unknown as new (inner: wasm.Page) => Page;

/**
 * a page of a document of the library, opened for writing: a copy the
 * library's syncs leave alone until it is closed
 *
 * A page is open once at a time, here or as a {@link ClientPage}. Close it
 * with `await using`, which merges its edits into the library's page for
 * the next sync to send.
 */
export class OpenPage extends PageView implements AsyncDisposable {
  #inner: wasm.OpenPage | undefined;
  /** the library's page this is open on, with its document */
  readonly page: DocumentPage;

  private constructor(inner: wasm.OpenPage, page: DocumentPage) {
    super();
    this.#inner = inner;
    this.page = page;
  }

  /** @internal */
  override host(): wasm.OpenPage {
    return this.#inner ?? closed();
  }

  /** the page to edit as the library's install */
  edit(): PageEditor {
    return new newPageEditor(() => this.host(), this);
  }

  /** merge the edits into the library's page, for the next sync to send */
  async [Symbol.asyncDispose](): Promise<void> {
    const inner = this.#inner;
    if (inner !== undefined) {
      this.#inner = undefined;
      try {
        await inner.close();
      } finally {
        inner.free();
      }
    }
  }
}

/** @internal */
export const newOpenPage = OpenPage as unknown as new (
  inner: wasm.OpenPage,
  page: DocumentPage,
) => OpenPage;

function closed(): never {
  throw new TypeError("the page was closed");
}

/**
 * a page of a document read through a {@link Client}, which it edits as its
 * own install, to {@link ClientPage.push | `push`} back
 *
 * The client holds one copy of a page at a time: asking for it again while
 * this one is held fails with an `AlreadyOpenError`. Dispose of it, with
 * `using` or {@link ClientPage.intoInner | `intoInner`}, to let the client
 * hand the page out again. It pushes and pulls as a `ClientMetadata` does.
 */
export class ClientPage extends PageView implements Disposable {
  #inner: wasm.ClientPage | undefined;
  /** the page's id */
  readonly id: string;

  private constructor(inner: wasm.ClientPage) {
    super();
    this.#inner = inner;
    this.id = inner.id();
  }

  /** @internal */
  override host(): wasm.ClientPage {
    return this.#inner ?? letGo();
  }

  /** the document's reference, as of the read or the last push or pull */
  get item(): DocumentRef {
    return this.host().item() as DocumentRef;
  }

  /** the page to edit as the client's install */
  edit(): PageEditor {
    return new newPageEditor(() => this.host(), this);
  }

  /**
   * write the page, and resolve to the document's new reference, as
   * `ClientMetadata.push` does; a page the document does not list fails with
   * a `PageNotFoundError`, unless a `.content` pushed with it in a batch
   * lists it
   */
  async push(onConflict: OnConflict = "fail"): Promise<DocumentRef> {
    return pushOne(this, onConflict);
  }

  /** merge the edits onto the account's copy, as `ClientMetadata.pull` does */
  async pull(): Promise<void> {
    await pullOne(this);
  }

  /** merge `newer`, a newer copy of the page, in, as {@link Page.merge} does */
  merge(newer: Page): void {
    this.host().merge(newer.host());
  }

  /**
   * the document's reference, the page's id and the page, no longer held, so
   * the client can hand it out again
   */
  intoInner(): [DocumentRef, string, Page] {
    const inner = this.host();
    const item = inner.release() as DocumentRef;
    this.#inner = undefined;
    return [item, this.id, new newPage(inner.intoPage())];
  }

  /** @internal */
  lendTo(files: wasm.HeldFiles): void {
    this.host().lend(files);
  }

  /** @internal */
  takeBack(files: wasm.HeldFiles, index: number): void {
    this.#inner?.takeBack(files, index);
  }

  /** @internal */
  addKey(keys: wasm.BatchKeys): void {
    this.host().addKey(keys);
  }

  /** let the page go, so the client can hand it out again */
  [Symbol.dispose](): void {
    const inner = this.#inner;
    if (inner !== undefined) {
      this.#inner = undefined;
      inner.free();
    }
  }
}

/** @internal */
export const newClientPage = ClientPage as unknown as new (
  inner: wasm.ClientPage,
) => ClientPage;
