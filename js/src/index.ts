/**
 * The reMarkable cloud through the Rust core, compiled to WebAssembly: the
 * stateless client, the offline library, and the `.rm` page codec.
 *
 * Importing it loads the core with a top-level `await`: read from disk here,
 * which is what node, bun and deno resolve, and fetched by url in
 * `browser.ts`, which is what a browser resolves.
 *
 * @packageDocumentation
 */
import "./load.js";

export * from "./lazy.js";
