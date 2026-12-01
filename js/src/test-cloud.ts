/**
 * an in-memory reMarkable cloud for an app's tests, the Rust core's own,
 * exported as `rmapi-js/testing` in node and bun only
 *
 * Give a client a {@link FakeCloud}'s `fetch` and `connect`, the hosts from
 * {@link testHosts}, and a session from {@link sessionToken}.
 *
 * @module
 */

import "./load.js";
import { readFile } from "node:fs/promises";
import { cloudWasm, initCloud } from "./cloud-wasm.js";
import { cloudDefaults, testHosts } from "./fake-cloud.js";

export * from "./fake-cloud.js";

// node, bun and deno load modules from file: urls and cannot fetch one
const url = new URL("../wasm-testing/rmapi_testing_bg.wasm", import.meta.url);
await initCloud(url.protocol === "file:" ? await readFile(url) : url);

const hosts = testHosts();
const defaults = cloudDefaults();

/** the auth host the cloud answers at, a client's `authHost` */
export const AUTH_HOST: string = hosts.authHost;
/** the storage host the cloud answers at, a client's `rawHost` */
export const RAW_HOST: string = hosts.rawHost;
/** the ingestion host the cloud answers at, a client's `uploadHost` */
export const UPLOAD_HOST: string = hosts.uploadHost;
/** the device a cloud's tokens name unless told otherwise */
export const DEVICE_ID: string = defaults.deviceId;
/** the account a cloud's tokens name unless told otherwise */
export const ACCOUNT_ID: string = defaults.accountId;
/** when every seeded item was made and last changed */
export const SEEDED_AT: Date = new Date(Number(cloudWasm.testingSeededAt()));
