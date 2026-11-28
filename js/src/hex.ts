/** each byte's two lower-case hex digits */
export const HEX: readonly string[] = Array.from({ length: 256 }, (_, byte) =>
  byte.toString(16).padStart(2, "0"),
);

/**
 * `length` bytes of `bytes` from `at` as lower-case hex
 *
 * @internal
 */
export function toHex(
  bytes: Uint8Array,
  at: number = 0,
  length: number = bytes.length - at,
): string {
  let text = "";
  for (let index = at; index < at + length; index += 1) {
    text += HEX[bytes[index] as number];
  }
  return text;
}
