/**
 * reading the buffers the core hands results over in; the layouts are
 * documented in `rmapi::views` of the Rust core
 */
import { ViewError } from "./errors.js";
import { HEX, toHex } from "./hex.js";

/** the offset that says there is no text, or an empty list */
export const ABSENT = 0xffff_ffff;

/** the format version this reads and writes */
export const FORMAT_VERSION = 3;

/** the bytes an id takes in a buffer */
export const ID = 32;

/** the bytes of a page's lasting id */
export const RAW_ID = 25;

/** the size of the bytes every buffer starts with */
export const PREAMBLE = 8;

/** which buffer one is */
export const KIND = {
  page: 1,
  strokes: 2,
  library: 3,
  items: 4,
  template: 5,
} as const;

const decoder = new TextDecoder();

/** a buffer of one kind, read by offset */
export class Reader {
  readonly bytes: Uint8Array;
  readonly view: DataView;

  constructor(bytes: Uint8Array, kind: number) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (
      bytes.length < PREAMBLE ||
      bytes[0] !== 0x52 ||
      bytes[1] !== 0x4d ||
      bytes[2] !== kind
    ) {
      throw new ViewError("the core answered with another kind of buffer");
    } else if (bytes[3] !== FORMAT_VERSION) {
      throw new ViewError(`the core answered in format version ${bytes[3]}`);
    }
    const declared = this.view.getUint32(4, true);
    if (declared !== bytes.length) {
      throw new ViewError(
        `the core answered with ${bytes.length} bytes that say they are ${declared}`,
      );
    }
  }

  /** throws unless the `size` bytes at `at` are inside the buffer */
  need(at: number, size: number): void {
    if (at < 0 || at + size > this.bytes.length) {
      throw new ViewError(`${size} bytes at ${at} are outside the buffer`);
    }
  }

  u8(at: number): number {
    this.need(at, 1);
    return this.view.getUint8(at);
  }

  u32(at: number): number {
    this.need(at, 4);
    return this.view.getUint32(at, true);
  }

  /** a `u64` that stays below 2^53, as a version, a size or a time does */
  u64(at: number): number {
    this.need(at, 8);
    return (
      this.view.getUint32(at, true) +
      this.view.getUint32(at + 4, true) * 0x1_0000_0000
    );
  }

  /** a `u64` whole, as a slot or a page version is */
  bigU64(at: number): bigint {
    this.need(at, 8);
    return this.view.getBigUint64(at, true);
  }

  /** the twenty-five bytes of the id at `at`, or `undefined` for no id */
  rawId(at: number): Uint8Array | undefined {
    this.need(at, ID);
    return this.view.getUint8(at + RAW_ID) === 0
      ? undefined
      : this.bytes.slice(at, at + RAW_ID);
  }

  f32(at: number): number {
    this.need(at, 4);
    return this.view.getFloat32(at, true);
  }

  f64(at: number): number {
    this.need(at, 8);
    return this.view.getFloat64(at, true);
  }

  /** an optional bool: 0, 1, or 2 for none */
  flag(at: number): boolean | undefined {
    return optionalBool(this.u8(at));
  }

  /** the text whose offset and length are at `at` */
  text(at: number): string | undefined {
    const offset = this.u32(at);
    if (offset === ABSENT) {
      return undefined;
    } else {
      const length = this.u32(at + 4);
      this.need(offset, length);
      const { bytes } = this;
      // short ASCII, as names and page ids mostly are, is quicker by hand
      if (length <= 64) {
        let text = "";
        for (let index = offset; index < offset + length; index += 1) {
          const byte = bytes[index] as number;
          if (byte >= 0x80) {
            return decoder.decode(bytes.subarray(offset, offset + length));
          }
          text += String.fromCharCode(byte);
        }
        return text;
      } else {
        return decoder.decode(bytes.subarray(offset, offset + length));
      }
    }
  }

  /** how many entries the list whose offset is at `at` has, and where the first is */
  list(at: number): [count: number, first: number] {
    const offset = this.u32(at);
    return offset === ABSENT ? [0, 0] : [this.u32(offset), offset + 4];
  }

  /** `length` bytes as lower-case hex */
  hex(at: number, length: number): string {
    this.need(at, length);
    return toHex(this.bytes, at, length);
  }

  /** an item id's sixteen bytes as the uuid text the cloud uses */
  itemId(at: number): string {
    this.need(at, 16);
    const { bytes } = this;
    let text = "";
    for (let index = 0; index < 16; index += 1) {
      if (index === 4 || index === 6 || index === 8 || index === 10) {
        text += "-";
      }
      text += HEX[bytes[at + index] as number];
    }
    return text;
  }
}

/** an optional bool from its byte, or from two bits of a flags byte */
export function optionalBool(value: number): boolean | undefined {
  return value === 2 ? undefined : value === 1;
}

/** an indexable, iterable run of views, each made when it is asked for */
export abstract class ViewList<T> implements Iterable<T> {
  /** how many there are */
  readonly length: number;

  protected constructor(length: number) {
    this.length = length;
  }

  /** @internal */
  protected abstract make(index: number): T;

  /** the one at `index`, or `undefined` outside the list */
  at(index: number): T | undefined {
    return Number.isInteger(index) && index >= 0 && index < this.length
      ? this.make(index)
      : undefined;
  }

  /** every one, in order */
  *[Symbol.iterator](): Iterator<T> {
    for (let index = 0; index < this.length; index += 1) {
      yield this.make(index);
    }
  }

  /** every one, in order, as an array */
  toArray(): T[] {
    return [...this];
  }

  /** what `convert` makes of each, in order */
  map<U>(convert: (value: T, index: number) => U): U[] {
    const converted: U[] = [];
    for (let index = 0; index < this.length; index += 1) {
      converted.push(convert(this.make(index), index));
    }
    return converted;
  }

  /** the first one `matches` accepts */
  find(matches: (value: T, index: number) => boolean): T | undefined {
    for (let index = 0; index < this.length; index += 1) {
      const value = this.make(index);
      if (matches(value, index)) {
        return value;
      }
    }
    return undefined;
  }
}
