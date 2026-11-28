import { init } from "./wasm.js";

await init(new URL("../wasm/rmapi_wasm_bg.wasm", import.meta.url));
