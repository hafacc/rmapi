import type { PageView } from "./index.js";

/** the ids of a page's strokes in drawing order, layer by layer */
export function strokeIds(page: PageView): string[] {
  return page
    .layers()
    .flatMap((layer) =>
      layer.strokes().map((stroke) => stroke.id?.toString() ?? "erased"),
    );
}

/** the error `run` throws or rejects with; fails the test if it does neither */
export async function failure(run: () => unknown): Promise<Error> {
  try {
    await run();
  } catch (error) {
    return error as Error;
  }
  throw new Error("did not fail");
}
