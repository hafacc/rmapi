import { readFile } from "node:fs/promises";
import { init } from "./wasm.js";

// node, bun and deno load modules from file: urls and cannot fetch one
const url = new URL("../wasm/rmapi_wasm_bg.wasm", import.meta.url);
await init(url.protocol === "file:" ? await readFile(url) : url);
