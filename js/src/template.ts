/**
 * a template laid out for a page, and the template a page names
 *
 * @module
 */
import { ViewError } from "./errors.js";
import { KIND, Reader } from "./views.js";
import { wasm } from "./wasm.js";

/**
 * one of the tablet's papers, which rmapi has its own version of
 *
 * The `landscape` ones, named `LS ` then the paper, are the tablet's papers
 * for a landscape notebook's pages.
 */
export type Paper =
  /** nothing drawn */
  | "blank"
  /** an isometric grid: lines at 30 degrees each way, and upright through their crossings */
  | "isometric"
  /** music staves of five lines, 107 pixels high */
  | "notes"
  /** two-point perspective: lines from a vanishing point at each side, over level rules */
  | "perspective1"
  /** one-point perspective: rectangles nested toward the middle, and lines out from it */
  | "perspective2"
  /** eight framed bass tab staves of four lines */
  | "bassTab"
  /**
   * calligraphy guides: bands of rules 48 pixels apart, all but one dashed,
   * crossed by slanted lines
   */
  | "calligraphyLarge"
  /**
   * calligraphy guides: bands of rules 40.2 pixels apart, all but one dashed,
   * crossed by slanted lines
   */
  | "calligraphyMedium"
  /** a box at the start of each rule, under a heading marked Deadline */
  | "checklist"
  /** Cornell notes: rules 76.4 pixels apart beside a cue column, over a space for a summary */
  | "cornell"
  /** a day planner: a Day heading, a date, and rules 116.5 pixels apart beside a time column */
  | "day"
  /** small square dots 78 pixels apart */
  | "dotsLarge"
  /** small square dots 42.5 pixels apart */
  | "dotsSmall"
  /** small square dots 42.5 pixels apart on the lower half of the page */
  | "dotsSmallBottom"
  /** small square dots 42.5 pixels apart on the upper half of the page */
  | "dotsSmallTop"
  /** storyboard frames two across, each over five rules */
  | "fourStoryboards"
  /** squares of 78.3 pixels on the lower half of the page */
  | "gridBottom"
  /** squares of 104 pixels */
  | "gridLarge"
  /** squares of 104 pixels, right of a blank margin */
  | "gridMarginLarge"
  /** squares of 78.3 pixels, right of a blank margin */
  | "gridMarginMedium"
  /** squares of 78.3 pixels */
  | "gridMedium"
  /** squares of 52 pixels */
  | "gridSmall"
  /** squares of 78.3 pixels on the upper half of the page */
  | "gridTop"
  /** guitar chord boxes, four across */
  | "guitarChords"
  /** six framed guitar tab staves of six lines */
  | "guitarTab"
  /** hexagons with sides of 64.8 pixels */
  | "hexagonLarge"
  /** hexagons with sides of 50.6 pixels */
  | "hexagonMedium"
  /** hexagons with sides of 25.3 pixels */
  | "hexagonSmall"
  /** rules 78.7 pixels apart on the lower half of the page */
  | "linedBottom"
  /** a rule for a heading, then rules 78.7 pixels apart */
  | "linedHeading"
  /** rules 78.7 pixels apart on the upper half of the page */
  | "linedTop"
  /** rules 97 pixels apart, with a space above */
  | "linesLarge"
  /** rules 78.7 pixels apart, with a space above */
  | "linesMedium"
  /** rules 52 pixels apart */
  | "linesSmall"
  /** rules 97 pixels apart, with a margin line */
  | "marginLarge"
  /** rules 78.7 pixels apart, with a margin line */
  | "marginMedium"
  /** rules 52 pixels apart, with a margin line */
  | "marginSmall"
  /** large storyboard frames one across, each over six rules */
  | "oneStoryboard"
  /** four piano grand staves, two staves of five lines joined by a brace */
  | "pianoSheetLarge"
  /** five piano grand staves, two staves of five lines joined by a brace */
  | "pianoSheetMedium"
  /** six piano grand staves, two staves of five lines joined by a brace */
  | "pianoSheetSmall"
  /** storyboard frames one across, each over five rules */
  | "twoStoryboards"
  /** US college ruled: rules 62 pixels apart, with a double margin line */
  | "usCollege"
  /** US legal ruled: rules 56.5 pixels apart, with a double margin line */
  | "usLegal"
  /** a week planner: a column for each day, Monday to Sunday, under a Week heading */
  | "week"
  /** a week planner: a box per day, Monday to Thursday two to a row, then Friday to Sunday */
  | "week2"
  /** a week planner: a column for each day, Sunday to Saturday, under a Week heading */
  | "weekUs"
  /**
   * calligraphy guides: bands of rules 48 pixels apart, all but one dashed,
   * crossed by slanted lines
   */
  | "landscapeCalligraphyLarge"
  /**
   * calligraphy guides: bands of rules 40.6 pixels apart, all but one dashed,
   * crossed by slanted lines
   */
  | "landscapeCalligraphyMedium"
  /** a box at the start of each rule, under a heading marked Deadline */
  | "landscapeChecklist"
  /** a box at the start of each rule, in two columns, under a heading marked Deadline */
  | "landscapeChecklistDouble"
  /** a day planner: a Day heading, a date, and rules 116.5 pixels apart beside a time column */
  | "landscapeDayPlanner"
  /** small square dots 42.5 pixels apart on the lower half of the page */
  | "landscapeDotsBottom"
  /** small square dots 42.5 pixels apart on the upper half of the page */
  | "landscapeDotsTop"
  /** storyboard frames two across, each over three rules */
  | "landscapeFourStoryboards"
  /** squares of 78.3 pixels on the lower half of the page */
  | "landscapeGridBottom"
  /** squares of 104 pixels, right of a blank margin */
  | "landscapeGridMarginLarge"
  /** squares of 78.3 pixels, right of a blank margin */
  | "landscapeGridMarginMedium"
  /** squares of 78.3 pixels on the upper half of the page */
  | "landscapeGridTop"
  /** rules 78.7 pixels apart on the lower half of the page */
  | "landscapeLinesBottom"
  /** rules 78.7 pixels apart, with a space above */
  | "landscapeLinesMedium"
  /** rules 52 pixels apart */
  | "landscapeLinesSmall"
  /** rules 78.7 pixels apart on the upper half of the page */
  | "landscapeLinesTop"
  /** rules 78.7 pixels apart, with a margin line */
  | "landscapeMarginMedium"
  /** rules 52 pixels apart, with a margin line */
  | "landscapeMarginSmall"
  /** a wide storyboard frame over rules */
  | "landscapeOneStoryboard"
  /** a tall storyboard frame beside rules */
  | "landscapeOneStoryboard2"
  /** three piano grand staves, two staves of five lines 27 pixels apart joined by a brace */
  | "landscapePianoSheetLarge"
  /** three piano grand staves, two staves of five lines 22 pixels apart joined by a brace */
  | "landscapePianoSheetMedium"
  /** four piano grand staves, two staves of five lines 18 pixels apart joined by a brace */
  | "landscapePianoSheetSmall"
  /** storyboard frames two across, each over eight rules */
  | "landscapeTwoStoryboards"
  /** a week planner: a column for each day, Monday to Sunday, under a Week heading */
  | "landscapeWeek"
  /** a week planner: a column for each day, Sunday to Saturday, under a Week heading */
  | "landscapeWeekUs";

/** the template a page names in its `.content` */
export type PageTemplate =
  | {
      /** one of the tablet's own papers */
      type: "builtIn";
      /** the paper, which `Template.builtIn` gives rmapi's version of */
      paper: Paper;
    }
  | {
      /** a template item of the account, which `Client.template` reads */
      type: "account";
      /** the template item's id */
      id: string;
      /** whether the page names it with `:l`, for landscape, rather than `:p` */
      landscape: boolean;
    }
  | {
      /**
       * a template the tablet holds that rmapi has no version of, such as a
       * paper of other firmware or one put on the tablet by hand, which draws
       * nothing here
       */
      type: "onTablet";
      /** the name the page gives it by, as written */
      name: string;
    };

/**
 * the template a page's `template` names, or `undefined` for an empty name or
 * a `:p` or `:l` name whose id does not read
 *
 * `<id>:p` and `<id>:l` name a template item of the account. One of the
 * tablet's papers is named as `builtInPageName` writes it, such as
 * `P Lines small`, `P Dots S`, `Isometric` or `LS Week`; case and spacing are
 * forgiven. Any other name is a template `"onTablet"`.
 */
export function pageTemplate(name: string): PageTemplate | undefined {
  return wasm.pageTemplate(name) as PageTemplate | undefined;
}

/**
 * the name a page gives `template` by, as the tablet writes it, which
 * {@link pageTemplate} reads back
 */
export function pageTemplateName(template: PageTemplate): string {
  return wasm.pageTemplateName(template);
}

/** every paper rmapi has a version of */
export function papers(): Paper[] {
  return wasm.papers() as Paper[];
}

/** the name a page gives the tablet's paper `paper` by, as the tablet writes it */
export function builtInPageName(paper: Paper): string {
  return wasm.builtInPageName(paper);
}

/** a step of a shape's path, in the drawing's pixels */
export type PathStep =
  | {
      /** move to `x`, `y` */
      type: "M";
      /** across */
      x: number;
      /** down */
      y: number;
    }
  | {
      /** a line to `x`, `y` */
      type: "L";
      /** across */
      x: number;
      /** down */
      y: number;
    }
  | {
      /** a cubic curve to `x`, `y` */
      type: "C";
      /** the first control point, across */
      x1: number;
      /** the first control point, down */
      y1: number;
      /** the second control point, across */
      x2: number;
      /** the second control point, down */
      y2: number;
      /** where it ends, across */
      x: number;
      /** where it ends, down */
      y: number;
    }
  | {
      /** a line back to where the path last moved to */
      type: "Z";
    };

/**
 * a path a template draws
 *
 * The tablet strokes it with square (projecting) caps and bevel joins.
 */
export interface TemplateShape {
  /** what it is */
  type: "shape";
  /** its path */
  steps: PathStep[];
  /**
   * the lengths of its stroke's dashes and of the gaps between them, in turn,
   * from the start of each piece, repeated along it; empty for a solid stroke
   *
   * A list of odd length repeats with dashes and gaps swapped, as in a PDF or
   * SVG, so it suits `setLineDash` as it is. When not empty, its lengths add
   * up to at least half a pixel.
   */
  dash: number[];
  /** how wide it is stroked, 0 for the thinnest line the screen can draw */
  strokeWidth: number;
  /** the color it is stroked in, as `#rrggbbaa`, or `undefined` for none */
  stroke: string | undefined;
  /** the color it is filled with, as `#rrggbbaa`, or `undefined` for none */
  fill: string | undefined;
}

/**
 * a text a template draws
 *
 * The tablet sets it in reMarkable Sans; draw it in IBM Plex Sans, which is
 * near it, bold where `bold` is set.
 */
export interface TemplateText {
  /** what it is */
  type: "text";
  /** what it says */
  text: string;
  /** where its baseline starts, across */
  x: number;
  /** where its baseline is, down */
  y: number;
  /** its size, in pixels to the em */
  fontSize: number;
  /** whether it is bold */
  bold: boolean;
  /** its color, as `#rrggbbaa` */
  color: string;
}

/** a mark a template draws */
export type TemplateMark = TemplateShape | TemplateText;

/** a size as the core holds it, in single precision, or `undefined` for none */
function single(size: number): number | undefined {
  const narrowed = Math.fround(size);
  return Number.isFinite(narrowed) ? narrowed : undefined;
}

/**
 * the size of a page to lay a template out on, in pixels: its screen as the
 * page stands, and how tall it has grown by being scrolled down
 *
 * `new PageSize(width, height)` is a page the screen's size, and
 * {@link PageSize.scrolled} one grown taller. Both refuse a size no page could
 * have, so `Template.layout` is only ever given a real one.
 *
 * @example
 * ```ts
 * const page = new PageSize(1404, 1872).scrolled(2400);
 * const drawing = Template.builtIn("linesSmall").layout(page);
 * ```
 */
export class PageSize {
  /** the screen's width, the page's */
  readonly width: number;
  /** the screen's height */
  readonly height: number;
  #pageHeight: number;

  /**
   * a page `width` by `height`, the screen as the page stands, not scrolled
   *
   * @throws RangeError if `width` or `height` is not a finite number above 0
   */
  constructor(width: number, height: number) {
    for (const size of [width, height]) {
      const narrowed = single(size);
      if (narrowed === undefined || narrowed <= 0) {
        throw new RangeError(
          `a page's width and height must be finite numbers above 0, not ${width} by ${height}`,
        );
      }
    }
    this.width = width;
    this.height = height;
    this.#pageHeight = height;
  }

  /** the page's height, the screen's or more once it is scrolled down */
  get pageHeight(): number {
    return this.#pageHeight;
  }

  /**
   * this page grown `pageHeight` tall by being scrolled down, its screen the
   * same
   *
   * @throws RangeError if `pageHeight` is not finite or is less than the
   *   screen's `height`, since a page is never shorter than its screen
   */
  scrolled(pageHeight: number): PageSize {
    const narrowed = single(pageHeight);
    const screen = Math.fround(this.height);
    if (narrowed === undefined || narrowed < screen) {
      throw new RangeError(
        `a scrolled page must be at least its screen's ${this.height} tall, not ${pageHeight}`,
      );
    }
    const page = new PageSize(this.width, this.height);
    page.#pageHeight = pageHeight;
    return page;
  }
}

/**
 * what a template draws on one page, in the page's pixels
 *
 * It is `width` by `height` pixels, the page as it stands.
 */
export interface TemplateDrawing {
  /** how wide it is */
  width: number;
  /** how tall it is */
  height: number;
  /** what to draw, in order */
  marks: TemplateMark[];
}

const HEADER = 32;
const MARK = 32;
const SHAPE = 1;
const TEXT = 2;

function color(argb: number): string {
  const rgba = ((argb << 8) | (argb >>> 24)) >>> 0;
  return `#${rgba.toString(16).padStart(8, "0")}`;
}

/**
 * read a template buffer
 *
 * @internal
 */
export function readDrawing(bytes: Uint8Array): TemplateDrawing {
  const reader = new Reader(bytes, KIND.template);
  const count = reader.u32(20);
  const stepCount = reader.u32(24);
  const coordinatesAt = reader.u32(28);
  const stepsAt = HEADER + MARK * count;
  const marks: TemplateMark[] = [];
  for (let index = 0; index < count; index += 1) {
    const at = HEADER + MARK * index;
    const type = reader.u8(at);
    const flags = reader.u8(at + 1);
    if (type === SHAPE) {
      const first = reader.u32(at + 16);
      const length = reader.u32(at + 20);
      if (first + length > stepCount) {
        throw new ViewError("a shape's steps are outside the buffer");
      }
      let coordinate = coordinatesAt + 4 * reader.u32(at + 24);
      const value = (): number => {
        const read = reader.f32(coordinate);
        coordinate += 4;
        return read;
      };
      const steps: PathStep[] = [];
      for (let step = first; step < first + length; step += 1) {
        const letter = String.fromCharCode(reader.u8(stepsAt + step));
        if (letter === "M" || letter === "L") {
          steps.push({ type: letter, x: value(), y: value() });
        } else if (letter === "C") {
          steps.push({
            type: "C",
            x1: value(),
            y1: value(),
            x2: value(),
            y2: value(),
            x: value(),
            y: value(),
          });
        } else if (letter === "Z") {
          steps.push({ type: "Z" });
        } else {
          throw new ViewError(`a step is ${letter}`);
        }
      }
      const dash: number[] = [];
      for (let length = reader.u32(at + 28); length > 0; length -= 1) {
        dash.push(value());
      }
      marks.push({
        type: "shape",
        steps,
        dash,
        strokeWidth: reader.f32(at + 12),
        stroke: flags & 1 ? color(reader.u32(at + 4)) : undefined,
        fill: flags & 2 ? color(reader.u32(at + 8)) : undefined,
      });
    } else if (type === TEXT) {
      marks.push({
        type: "text",
        text: reader.text(at + 16) ?? "",
        x: reader.f32(at + 24),
        y: reader.f32(at + 28),
        fontSize: reader.f32(at + 12),
        bold: (flags & 1) === 1,
        color: color(reader.u32(at + 4)),
      });
    } else {
      throw new ViewError(`a mark is of type ${type}`);
    }
  }
  return {
    width: reader.f32(8),
    height: reader.f32(12),
    marks,
  };
}
