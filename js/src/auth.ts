/**
 * the tokens that sign a client in: a device token, kept for good, and the
 * session tokens fetched with it
 */

import { optionalInteger } from "./check.js";
import {
  fetchPlatform,
  type Platform,
  type PlatformOptions,
} from "./platform.js";
import { wasm } from "./wasm.js";

/** the host that issues tokens unless {@link ClientOptions.authHost} says */
export const AUTH_HOST = "https://webapp-prod.cloud.remarkable.engineering";

/** the host of blobs and the root unless {@link ClientOptions.rawHost} says */
export const RAW_HOST = "https://eu.tectonic.remarkable.com";

/** the host documents are uploaded through unless {@link ClientOptions.uploadHost} says */
export const UPLOAD_HOST = "https://internal.cloud.remarkable.com";

/** the number of characters in a connect code */
export const CONNECT_CODE_LENGTH = 8;

/** where the core reaches the account, and how it caches and retries */
export interface ClientOptions extends PlatformOptions {
  /**
   * everything the core needs from where it runs, in place of the
   * {@link fetchPlatform} the other platform options would build
   */
  platform?: Platform;
  /**
   * the host that issues tokens
   *
   * @defaultValue "https://webapp-prod.cloud.remarkable.engineering"
   */
  authHost?: string;
  /**
   * the host of blobs and the root
   *
   * @defaultValue "https://eu.tectonic.remarkable.com"
   */
  rawHost?: string;
  /**
   * the host documents are uploaded through
   *
   * @defaultValue "https://internal.cloud.remarkable.com"
   */
  uploadHost?: string;
  /**
   * how large the cache of indexes and small files may grow, in characters
   *
   * @defaultValue 8388608
   */
  maxCacheChars?: number;
  /**
   * how many times an edit re-reads the root and tries again after another
   * client wrote it first
   *
   * @defaultValue 10
   */
  maxGenerationRetries?: number;
  /**
   * how many times in a row a refused session is renewed before the refusal
   * is thrown
   *
   * @defaultValue 1
   */
  maxSessionRenewals?: number;
  /**
   * the client's name, part of the id it edits pages as; two programs sharing
   * one device token need different names
   *
   * @defaultValue ""
   */
  name?: string;
}

/** the kind of device a registration says it is */
export type DeviceDescription =
  | "desktop-windows"
  | "desktop-macos"
  | "desktop-linux"
  | "mobile-android"
  | "mobile-ios"
  | "browser-chrome"
  | "remarkable";

/** how to register a device */
export interface RegisterOptions extends ClientOptions {
  /**
   * the kind of device, which the account checks against a fixed set
   *
   * @defaultValue "browser-chrome"
   */
  description?: DeviceDescription;
  /** the device's lasting id; a fresh uuid if omitted */
  deviceId?: string;
}

/** @internal */
export function platformOf(options: ClientOptions): Platform {
  return options.platform ?? fetchPlatform(options);
}

/** @internal */
export function coreOptions({
  authHost,
  rawHost,
  uploadHost,
  maxCacheChars,
  maxGenerationRetries,
  maxSessionRenewals,
  name,
}: ClientOptions): object {
  return {
    authHost,
    rawHost,
    uploadHost,
    maxCacheChars: optionalInteger(maxCacheChars, "a cache size", [
      0,
      Number.MAX_SAFE_INTEGER,
    ]),
    maxGenerationRetries: optionalInteger(
      maxGenerationRetries,
      "a retry count",
    ),
    maxSessionRenewals: optionalInteger(maxSessionRenewals, "a renewal count"),
    name,
  };
}

/**
 * the account a device is registered to, as its device token's
 * `auth0-userid` claim names it
 */
export class AccountId {
  readonly #id: string;
  readonly #storageName: string;

  /** the account `id` names */
  constructor(id: string) {
    this.#id = id;
    this.#storageName = wasm.accountStorageName(id);
  }

  /** the id as a database or file name: the hex SHA-256 of the id */
  get storageName(): string {
    return this.#storageName;
  }

  /** the id as text */
  toString(): string {
    return this.#id;
  }

  /** the id as text */
  toJSON(): string {
    return this.#id;
  }
}

/**
 * a device's token, which never expires: keep it with
 * {@link DeviceToken.toString | `toString`} and read it back with
 * {@link DeviceToken.parse | `parse`}
 */
export class DeviceToken {
  readonly #text: string;
  readonly #account: AccountId;
  readonly #deviceId: string;

  private constructor(text: string, account: AccountId, deviceId: string) {
    this.#text = text;
    this.#account = account;
    this.#deviceId = deviceId;
  }

  /**
   * a token kept before; throws a `TokenError` if it is not a JWT that names a
   * device and an account
   */
  static parse(text: string): DeviceToken {
    return new DeviceToken(
      wasm.parseDeviceToken(text),
      new AccountId(wasm.deviceAccount(text)),
      wasm.deviceTokenDevice(text),
    );
  }

  /**
   * register a new device with the eight-character code from
   * `https://my.remarkable.com/device/browser/connect`
   */
  static async register(
    code: string,
    options: RegisterOptions = {},
  ): Promise<DeviceToken> {
    return DeviceToken.parse(
      await wasm.register(
        platformOf(options),
        code,
        coreOptions(options),
        options.description,
        options.deviceId,
      ),
    );
  }

  /** the account the token's device is registered to */
  get account(): AccountId {
    return this.#account;
  }

  /** the device it was issued to */
  get deviceId(): string {
    return this.#deviceId;
  }

  /** the token as text */
  toString(): string {
    return this.#text;
  }

  /** the token as text */
  toJSON(): string {
    return this.#text;
  }
}

/** a short-lived token a client sends with every request */
export class SessionToken {
  readonly #text: string;
  readonly #deviceId: string;

  private constructor(text: string, deviceId: string) {
    this.#text = text;
    this.#deviceId = deviceId;
  }

  /**
   * a session token as text; throws a `TokenError` if it is not a JWT that
   * names a device
   */
  static parse(text: string): SessionToken {
    return new SessionToken(text, wasm.sessionDevice(text));
  }

  /** fetch a session for `device` */
  static async fetch(
    device: DeviceToken,
    options: ClientOptions = {},
  ): Promise<SessionToken> {
    const text = await wasm.fetchSession(
      platformOf(options),
      device.toString(),
      coreOptions(options),
    );
    return SessionToken.parse(text);
  }

  /** the device it was issued to */
  get deviceId(): string {
    return this.#deviceId;
  }

  /** the token as text */
  toString(): string {
    return this.#text;
  }

  /** the token as text */
  toJSON(): string {
    return this.#text;
  }
}
