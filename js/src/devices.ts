/** a reMarkable device display */
export interface DeviceScreen {
  /** the marketing name */
  name: string;
  /** native portrait width in pixels */
  width: number;
  /** native portrait height in pixels */
  height: number;
  /** display density in dots per inch */
  dpi: number;
}

/** the model number of a known reMarkable device */
export type DeviceModel = "RM100" | "RM110" | "RM02A" | "RM03A" | "RM102";

/**
 * display specs for known reMarkable devices, keyed by model number
 *
 * These feed the custom zoom math: a zoom's `pageWidth` and `pageHeight`
 * are the source page in device pixels (`pagePt * dpi / 72`), and `width`/`height`
 * give the screen aspect. Every model is 3:4 (0.75) except the Paper Pro Move,
 * which is 9:16. The core fills it when it loads.
 */
export const deviceScreens = {} as Record<DeviceModel, DeviceScreen>;

/**
 * fill {@link deviceScreens} from the core's rows
 *
 * @internal
 */
export function fillScreens(rows: unknown[]): void {
  for (const row of rows) {
    const [model, name, width, height, dpi] = row as [
      DeviceModel,
      string,
      number,
      number,
      number,
    ];
    deviceScreens[model] = { name, width, height, dpi };
  }
}
