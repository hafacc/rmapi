/** the library buffer decoder against the goldens the views crate writes */
import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import "./load.js";
import { readTree, type TreeView } from "./items.js";

const views = join(import.meta.dir, "../../testdata/views");
const KINDS = ["pdf", "epub", "notebook"];
const PARENTS = ["root", "trash", "folder", "missing"];
const TOPS = ["root", "trash", "stray"];

function shown(tree: TreeView): string {
  const lines = [
    `library ${tree.stamp} ${tree.number} ${tree.whole ? "whole" : "changes"}`,
  ];
  for (const item of tree.items) {
    const kind = item.isFolder ? "folder" : KINDS[item.documentKind];
    const parentKind = PARENTS[item.parentKind];
    const parent =
      item.parentKind >= 2 ? `${parentKind} ${item.parentId}` : parentKind;
    const tags = item.tags.map((tag) => JSON.stringify(tag)).join(" ");
    lines.push(
      `item ${item.id} ${kind} parent ${parent} top ${TOPS[item.top]} ` +
        `hash ${item.hash ?? "-"} size ${item.accountSizeBytes} ` +
        `modified ${item.modifiedAt} starred ${item.starred} ` +
        `pdf ${item.hasPdf} epub ${item.hasEpub} ` +
        `opened ${item.lastOpenedIndex ?? "-"} ` +
        `name ${JSON.stringify(item.name)} tags [${tags}]`,
    );
    for (const { name, hash, size } of item.files) {
      lines.push(`file ${name} ${hash} ${size}`);
    }
  }
  for (const id of tree.removed) {
    lines.push(`removed ${id}`);
  }
  return `${lines.join("\n")}\n`;
}

for (const name of ["library-whole", "library-changes"]) {
  test(`${name} reads as its golden says`, () => {
    const hex = readFileSync(join(views, `${name}.hex`), "utf8").replace(
      /\s/g,
      "",
    );
    const bytes = Uint8Array.from(hex.match(/../g) ?? [], (pair) =>
      Number.parseInt(pair, 16),
    );
    expect(shown(readTree(bytes))).toBe(
      readFileSync(join(views, `${name}.txt`), "utf8"),
    );
  });
}
