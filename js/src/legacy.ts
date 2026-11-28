/**
 * version 3 and 5 pages, a list of layers of strokes
 *
 * @module
 */
import type { FloatPoint } from "./blocks.js";
import type { Color, PageView, Pen } from "./page.js";
import { wasm } from "./wasm.js";

/** the format of a version 3 or 5 page */
export type LegacyVersion = 3 | 5;

/** a stroke of a version 3 or 5 page */
export interface LegacyStroke {
  /** the pen code, named by {@link Pen} */
  pen: number;
  /** the color code, named by {@link Color} */
  color: number;
  /** an unexplained word, normally zero */
  reserved: number;
  /** the base width */
  width: number;
  /** the unexplained word version 5 added */
  reservedV5: number;
  /** the points, from the page's top left, in the units of {@link FloatPoint} */
  points: FloatPoint[];
}

/** a layer of a version 3 or 5 page */
export interface LegacyLayer {
  /** the strokes, in drawing order */
  strokes: LegacyStroke[];
}

/** a version 3 or 5 page, which {@link PageView.legacy} reads */
export class LegacyPage {
  /** the header as read */
  header: Uint8Array;
  /** the format */
  version: LegacyVersion;
  /** the layers, back to front */
  layers: LegacyLayer[];
  /** bytes after the last layer */
  trailing: Uint8Array;

  /**
   * a page of `version` with `layers`, its header as the tablet writes it
   * and nothing after
   */
  constructor(version: LegacyVersion, layers: LegacyLayer[]) {
    this.header = wasm.legacyHeader(version);
    this.version = version;
    this.layers = layers;
    this.trailing = new Uint8Array();
  }

  /** @internal */
  static of(read: unknown): LegacyPage {
    const { header, version, layers, trailing } = read as LegacyPage;
    const page = new LegacyPage(version, layers);
    page.header = header;
    page.trailing = trailing;
    return page;
  }

  /** the page as bytes */
  toBytes(): Uint8Array {
    return wasm.legacyWrite(this);
  }
}
