import { wasm } from "./wasm.js";

/** how much of one file a download has read */
export interface DownloadProgress {
  /** the bytes read so far */
  received: number;
  /** the file's size, as the account's index gives it */
  size: number;
}

/** what a download reports to, and what stops it */
export interface DownloadOptions {
  /**
   * called as the file arrives, and once at its whole size when it is stored
   * or already held
   */
  onProgress?: (progress: DownloadProgress) => void;
  /**
   * stops the download where it is, storing nothing, and rejects with its
   * reason
   */
  signal?: AbortSignal;
}

/**
 * run `call` with a flag the core watches, raised when `signal` aborts, and
 * reject with the signal's reason if the core stopped for it
 */
export async function cancellable<T>(
  signal: AbortSignal | undefined,
  call: (cancel: wasm.Cancel) => Promise<T | null>,
): Promise<T> {
  signal?.throwIfAborted();
  const cancel = new wasm.Cancel();
  const abort = () => {
    cancel.cancel();
  };
  signal?.addEventListener("abort", abort);
  try {
    const done = await call(cancel);
    if (done === null) {
      throw signal?.reason ?? new DOMException("aborted", "AbortError");
    } else {
      return done;
    }
  } finally {
    signal?.removeEventListener("abort", abort);
    cancel.free();
  }
}
