/** templates laid out through the core */
import { expect, test } from "bun:test";
import "./load.js";
import { LayoutError } from "./errors.js";
import { Template } from "./files.js";
import {
  papers as allPapers,
  builtInPageName,
  PageSize,
  type Paper,
  pageTemplate,
  pageTemplateName,
} from "./template.js";

test("a page's template name reads as a paper or an account template", () => {
  expect(pageTemplate("P Lines small")).toEqual({
    type: "builtIn",
    paper: "linesSmall",
  });
  expect(pageTemplate("P Dots S top")).toEqual({
    type: "builtIn",
    paper: "dotsSmallTop",
  });
  expect(pageTemplate("LS Lines small")).toEqual({
    type: "builtIn",
    paper: "landscapeLinesSmall",
  });
  expect(pageTemplate("ls dayplanner")).toEqual({
    type: "builtIn",
    paper: "landscapeDayPlanner",
  });
  expect(pageTemplate("LS Dots S")).toEqual({
    type: "onTablet",
    name: "LS Dots S",
  });
  expect(pageTemplate("3f2504e0-4f89-41d3-9a0c-0305e82c3301:l")).toEqual({
    type: "account",
    id: "3f2504e0-4f89-41d3-9a0c-0305e82c3301",
    landscape: true,
  });
  expect(pageTemplate(" P Grid ")).toEqual({
    type: "onTablet",
    name: "P Grid",
  });
  expect(pageTemplateName({ type: "onTablet", name: "P Grid" })).toBe("P Grid");
  expect(() =>
    pageTemplateName({ type: "onTablet", name: "P Lines small" }),
  ).toThrow(TypeError);
  expect(pageTemplate("")).toBeUndefined();
  expect(pageTemplate("x:p")).toBeUndefined();
  expect(builtInPageName("dotsSmall")).toBe("P Dots S");
  expect(pageTemplateName({ type: "builtIn", paper: "dotsSmall" })).toBe(
    "P Dots S",
  );
  const account = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";
  expect(
    pageTemplateName({ type: "account", id: account, landscape: true }),
  ).toBe(`${account}:l`);
  expect(() =>
    pageTemplateName({ type: "account", id: "not an id", landscape: false }),
  ).toThrow(TypeError);
  expect(builtInPageName("isometric")).toBe("Isometric");
  expect(builtInPageName("gridMarginMedium")).toBe("P Grid margin med");
  expect(builtInPageName("week2")).toBe("P Week 2");
  expect(builtInPageName("landscapeOneStoryboard2")).toBe(
    "LS One storyboard 2",
  );
});

test("every paper reads back by its name and lays out", () => {
  const every = {
    blank: true,
    isometric: true,
    notes: true,
    perspective1: true,
    perspective2: true,
    bassTab: true,
    calligraphyLarge: true,
    calligraphyMedium: true,
    checklist: true,
    cornell: true,
    day: true,
    dotsLarge: true,
    dotsSmall: true,
    dotsSmallBottom: true,
    dotsSmallTop: true,
    fourStoryboards: true,
    gridBottom: true,
    gridLarge: true,
    gridMarginLarge: true,
    gridMarginMedium: true,
    gridMedium: true,
    gridSmall: true,
    gridTop: true,
    guitarChords: true,
    guitarTab: true,
    hexagonLarge: true,
    hexagonMedium: true,
    hexagonSmall: true,
    linedBottom: true,
    linedHeading: true,
    linedTop: true,
    linesLarge: true,
    linesMedium: true,
    linesSmall: true,
    marginLarge: true,
    marginMedium: true,
    marginSmall: true,
    oneStoryboard: true,
    pianoSheetLarge: true,
    pianoSheetMedium: true,
    pianoSheetSmall: true,
    twoStoryboards: true,
    usCollege: true,
    usLegal: true,
    week: true,
    week2: true,
    weekUs: true,
    landscapeCalligraphyLarge: true,
    landscapeCalligraphyMedium: true,
    landscapeChecklist: true,
    landscapeChecklistDouble: true,
    landscapeDayPlanner: true,
    landscapeDotsBottom: true,
    landscapeDotsTop: true,
    landscapeFourStoryboards: true,
    landscapeGridBottom: true,
    landscapeGridMarginLarge: true,
    landscapeGridMarginMedium: true,
    landscapeGridTop: true,
    landscapeLinesBottom: true,
    landscapeLinesMedium: true,
    landscapeLinesSmall: true,
    landscapeLinesTop: true,
    landscapeMarginMedium: true,
    landscapeMarginSmall: true,
    landscapeOneStoryboard: true,
    landscapeOneStoryboard2: true,
    landscapePianoSheetLarge: true,
    landscapePianoSheetMedium: true,
    landscapePianoSheetSmall: true,
    landscapeTwoStoryboards: true,
    landscapeWeek: true,
    landscapeWeekUs: true,
  } satisfies Record<Paper, true>;
  const papers = Object.keys(every) as Paper[];
  expect(papers).toHaveLength(73);
  expect(new Set(allPapers())).toEqual(new Set(papers));
  for (const paper of papers) {
    expect(pageTemplate(builtInPageName(paper))).toEqual({
      type: "builtIn",
      paper,
    });
    const drawing = Template.builtIn(paper).layout(new PageSize(2160, 1620));
    expect(drawing.marks.length === 0).toBe(paper === "blank");
  }
});

test("a paper lays out as shapes in the page's pixels", () => {
  // a reMarkable 2 page scrolled below its screen
  const drawing = Template.builtIn("dotsSmall").layout(
    new PageSize(1404, 1872).scrolled(2169),
  );
  expect(drawing.width).toBe(1404);
  expect(drawing.height).toBe(2169);
  expect(drawing.marks).toHaveLength(1768);
  const [first] = drawing.marks;
  expect(first).toEqual({
    type: "shape",
    steps: [
      { type: "M", x: 0, y: 0 },
      { type: "L", x: 1, y: 0 },
      { type: "L", x: 1, y: 1 },
      { type: "L", x: 0, y: 1 },
      { type: "L", x: 0, y: 0 },
      { type: "Z" },
    ],
    dash: [],
    strokeWidth: 1,
    stroke: "#000000ff",
    fill: "#000000ff",
  });
});

test("a landscape page has the same drawing moved to its middle", () => {
  const upright = Template.builtIn("calligraphyMedium").layout(
    new PageSize(1404, 1872),
  );
  const landscape = Template.builtIn("calligraphyMedium").layout(
    new PageSize(1872, 1404),
  );
  expect([landscape.width, landscape.height]).toEqual([1872, 1404]);
  const [dashed] = upright.marks;
  expect(dashed).toEqual({
    type: "shape",
    steps: [
      { type: "M", x: -234, y: 99 },
      { type: "L", x: 1638, y: 99 },
    ],
    dash: [6.5, 8.5],
    strokeWidth: 0.5,
    stroke: "#c0c0c0ff",
    fill: undefined,
  });
  const [moved] = landscape.marks;
  expect(moved?.type === "shape" && moved.steps).toEqual([
    { type: "M", x: 0, y: 99 },
    { type: "L", x: 1872, y: 99 },
  ]);
});

test("text comes back at its baseline with the tablet's widths", () => {
  const template = Template.create("Text", "portrait").setItems([
    {
      type: "text",
      text: "Notes",
      fontSize: 30,
      bold: true,
      position: { x: "templateWidth - textWidth", y: 40 },
    },
  ]);
  const [mark] = template.layout(new PageSize(1404, 1872)).marks;
  expect(mark?.type).toBe("text");
  if (mark?.type === "text") {
    expect(mark.text).toBe("Notes");
    expect(mark.bold).toBe(true);
    expect(mark.color).toBe("#000000ff");
    expect(mark.x).toBeGreaterThan(1300);
    expect(mark.x).toBeLessThan(1404);
    expect(mark.y).toBe(40);
  }
});

test("a template that cannot be laid out throws why", () => {
  const template = Template.create("Bad", "portrait").setItems([
    {
      type: "path",
      data: ["M", "nothing", 0],
    },
  ]);
  try {
    template.layout(new PageSize(1404, 1872));
    throw new Error("laid out");
  } catch (error) {
    expect(error).toBeInstanceOf(LayoutError);
    expect((error as LayoutError).reason).toBe("undefined");
  }
});

test("a page size no page could have is refused", () => {
  for (const [width, height] of [
    [0, 10],
    [10, -1],
    [Number.NaN, 10],
    [10, Number.POSITIVE_INFINITY],
    [1e39, 10],
  ] as const) {
    expect(() => new PageSize(width, height)).toThrow(RangeError);
  }
  const screen = new PageSize(300, 400);
  expect(screen.pageHeight).toBe(400);
  for (const pageHeight of [399, Number.NaN, 1e39]) {
    expect(() => screen.scrolled(pageHeight)).toThrow(RangeError);
  }
  const scrolled = screen.scrolled(650);
  expect([scrolled.width, scrolled.height, scrolled.pageHeight]).toEqual([
    300, 400, 650,
  ]);
  expect(screen.pageHeight).toBe(400);
});
