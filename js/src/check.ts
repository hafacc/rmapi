/**
 * checks of the numbers and dates a call hands the core, so a value the core
 * cannot hold throws rather than wraps or clamps
 */

/** the largest 32-bit unsigned integer */
export const U32_MAX = 0xffff_ffff;

/** the bounds of an integer a `.content` field holds */
export const ANY_INTEGER: [number, number] = [
  Number.MIN_SAFE_INTEGER,
  Number.MAX_SAFE_INTEGER,
];

function bound(value: number): string {
  if (value === U32_MAX) {
    return "2^32 - 1";
  } else if (value === Number.MAX_SAFE_INTEGER) {
    return "2^53 - 1";
  } else if (value === Number.MIN_SAFE_INTEGER) {
    return "-(2^53 - 1)";
  } else {
    return `${value}`;
  }
}

/**
 * `value`, checked to be an integer from `min` to `max`
 *
 * @throws TypeError if `value` is not a number, and RangeError if it is not
 * an integer from `min` to `max`
 * @internal
 */
export function integer(
  value: unknown,
  what: string,
  [min, max]: readonly [number, number] = [0, U32_MAX],
): number {
  if (typeof value !== "number") {
    throw new TypeError(`${what} is a number, not ${typeof value}`);
  } else if (!Number.isInteger(value) || value < min || value > max) {
    throw new RangeError(
      `${what} is an integer from ${bound(min)} to ${bound(max)}, not ${value}`,
    );
  } else {
    return value;
  }
}

/**
 * `value`, `undefined`, or checked as {@link integer} checks it
 *
 * @internal
 */
export function optionalInteger(
  value: unknown,
  what: string,
  bounds?: readonly [number, number],
): number | undefined {
  return value === undefined ? undefined : integer(value, what, bounds);
}

/**
 * `time` in milliseconds since the epoch
 *
 * @throws TypeError if `time` is not a `Date`, and RangeError if it is an
 * invalid date or one before 1970
 * @internal
 */
export function millis(time: unknown, what: string): number {
  if (!(time instanceof Date)) {
    throw new TypeError(`${what} is a Date`);
  }
  const value = time.getTime();
  if (Number.isNaN(value)) {
    throw new RangeError(`${what} is an invalid date`);
  } else if (value < 0) {
    throw new RangeError(`${what} is before 1970, which a file cannot hold`);
  } else {
    return value;
  }
}

/**
 * `value`, checked to be a number of at least 0, `Infinity` included
 *
 * @throws TypeError if `value` is not a number, and RangeError if it is `NaN`
 * or below 0
 * @internal
 */
export function duration(value: unknown, what: string): number {
  if (typeof value !== "number") {
    throw new TypeError(`${what} is a number, not ${typeof value}`);
  } else if (!(value >= 0)) {
    throw new RangeError(`${what} is a number from 0, not ${value}`);
  } else {
    return value;
  }
}
