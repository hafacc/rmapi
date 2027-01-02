# How rmapi merges

The library layer is implemented in `rust/src/library/` (§8). The page and `.content` merges
(§5.1, §5.2) are implemented in `rust/src/files/page/merge.rs` and
`rust/src/files/merge.rs`, with editing in `rust/src/files/page/editable.rs` (over
`rust/src/files/page/model/`) and `rust/src/files/edit.rs`, and sync carries both. A
client's own edits of `.metadata` and `.content` (§5.5) are recorded in
`rust/src/files/recorded.rs`. Each rule the tablet hasn't been seen to follow is isolated in
one function that says so.

## 1. The problem

A reMarkable account is a pile of immutable files named by their SHA-256, plus one mutable
pointer: the root, updated with compare-and-swap. Every writer (the tablet, the desktop and
mobile apps, and us) edits by reading files, writing new ones, and swinging the root. The
server never merges anything. If two devices edit while apart, the second to swing the root
loses the race, and has to merge the two histories itself before it tries again.

So merging is the client's job. rmapi does it under three rules.

- It converges. Any two replicas that have seen the same edits show the same thing, in
  whatever order they saw them.
- It stays readable by the tablet. Every file we write is one reMarkable's own software
  accepts and would have written itself.
- It loses nothing silently. When an edit can't win, it's reported, and when a whole file
  can't be merged, the loser is kept.

## 2. What reMarkable already provides

reMarkable solved part of this already. Its files carry CRDTs at two of the four levels of
an account, and none at the other two:

```mermaid
flowchart TB
    subgraph account["account (root → index → files)"]
        library["<b>library</b> · <code>.metadata</code><br/>name, parent, starred, trash<br/><i>no CRDT: plain values + one lastModified per item</i>"]
        structure["<b>document structure</b> · <code>.content</code> cPages<br/>page order, page deleted, template<br/><i>reMarkable CRDT: LWW registers, author:counter stamps</i>"]
        ink["<b>page ink</b> · <code>&lt;page&gt;.rm</code> v6<br/>layers, strokes, highlights, text<br/><i>reMarkable CRDT: sequences, tombstones, LWW values</i>"]
        bodies["<b>bodies</b> · <code>.pdf</code> <code>.epub</code><br/><i>opaque, can't be merged</i>"]
    end
    library --> structure --> ink
    structure --> bodies
```

### 2.1 Page ink: the `.rm` v6 CRDT

A v6 page is a header followed by tagged binary blocks. Every piece of ink has an id,
`CrdtId(author, counter)`: an 8-bit author slot and a counter. An `AuthorIds` block (0x09)
maps each slot to a device uuid. Three kinds of state hang off those ids:

- **Sequences.** Each layer is an ordered list of items: strokes (0x05), highlights (0x03),
  child layers (0x04). An item doesn't store its position; it stores its two neighbors at
  the moment it was inserted, `left_id` and `right_id`, with `0:0` meaning the end. Order
  is recovered by sorting those constraints. Concurrent inserts between the same two
  neighbors are both kept and need a tiebreak.
- **Tombstones.** Erasing doesn't remove an item. It drops the item's value and sets
  `deleted_length`, and the item stays in the file forever, because later items may name it
  as a neighbor.
- **Last-writer-wins values.** Layer names and visibility (0x02), the current layer
  (0x0d), and text paragraph styles each carry a `CrdtId` timestamp; the higher one wins.

A real page shows all three (`b049c8d9…`; `p` is the parent
layer, `L`/`R` the neighbors):

```text
item   block      left   right   value
1:14   stroke     0:0    0:0     erased
1:15   tombstone  1:14   0:0     erased
1:16   stroke     1:15   0:0     erased
1:17   tombstone  1:16   0:0     erased
1:18   stroke     1:15   1:16    erased
1:19   stroke     1:16   1:17    erased
1:20   stroke     1:14   1:15    present
1:21   stroke     1:18   1:16    present
```

(Across the 105 real pages, 11 also *compact* erased strokes: a run of consecutive erased
ids is stored as one tombstone whose `deleted_length` covers the run, so `1:19` with length
4 stands for 1:19–1:22, and later items can name any id inside it. The sort expands such
runs first, as it does for runs of typed text. Of the 28 erased-stroke blocks in the 105
pages, 26 are stroke blocks without a value, 12 of them compacted runs, and 2 are 0x08
blocks, both on the page above.)

Every real page writes its blocks in one order: the author table, migration info, page info
and scene info, then the scene tree, the tree nodes by node id, and last every item by its
id, which is not the sequence order, with erased items among the rest. Ids go in the order
they were made: counter first, then author slot. A page two installs took turns on shows it,
its two authors' ids interleaved rather than grouped by author. What rmapi writes keeps that
order. None of those pages has more than one layer or any typed text, so where those blocks
go (items grouped by node; the text between the scene tree and the tree nodes, as rmscene
writes it) is a choice.

Items 14–17 were drawn in order, each after the last. Then 18 went between 15 and 16, 19
between 16 and 17, 20 between 14 and 15, and 21 between 18 and 16. Sorting gives
`14 20 15 18 21 16 19 17`. Only 20 and 21 still have ink, so the page shows those two,
in that order. Item 21's left neighbor is 18, which was erased: this is why tombstones
can never be dropped. Without 18, nothing says where 21 goes.

### 2.2 Document structure: `.content` cPages

The `.content` file of a document carries `cPages`, which is the same idea in JSON. Every
page entry is keyed by its uuid and every field is a register with a string timestamp in
`"author:counter"` form:

```json
{"id": "p1",
 "idx":      {"timestamp": "1:1", "value": "ba"},
 "template": {"timestamp": "1:1", "value": "Blank"},
 "deleted":  {"timestamp": "1:3", "value": 1}}
```

Page order is `idx`, a **fractional index**: a string that sorts between its neighbors, so
inserting a page never renumbers the others. The strings are lower-case letters. A new
document's pages are `ba`, `bb`, … `bz`, `ca`; a page inserted between two takes the left
one with `b` appended (`ba`, `bab`, `bb`), with as few `a`s before the `b` as it needs
(`aac`, `aacab`, `aacb`); one inserted before the first is `ab` or `aab`. Two pages can
share an `idx` when two devices inserted into the same gap apart; in all 103 such pairs in
355 real documents, the tablet lists first the page whose `idx` was written by the author
whose uuid sorts lower. The `pages` array lists the pages not deleted in that order, then
the deleted ones. Deleting sets the `deleted` register, which is a tombstone. `cPages.uuids`
is the author table, like the `.rm` one. Document and page tags carry millisecond
timestamps.

### 2.3 The library: `.metadata`

Here there is nothing to build on. `.metadata` holds the item's name, parent (a folder,
root, or `trash`), starred flag and last-opened page as plain values, with a single
`lastModified` time for the whole item. No per-field stamps, no author. When the tablet
renames a document, all we can see afterward is a new name and a new time.

### 2.4 Bodies

The pdf or epub inside a document is opaque. Two different pdfs can't be merged.

## 3. What we add: one model over all of it

rmapi presents one model for every change a user can make, such as renaming a folder,
reordering pages or drawing a stroke. It is built from three shapes:

| Shape | Merge rule | Example |
|---|---|---|
| **Register** | one value; the higher stamp wins | a document's name, a layer's visibility, a page's template |
| **Sequence** | ordered items, each placed by its neighbors at insert time | strokes on a layer, pages in a document, characters of text |
| **Tombstone** | a removal that is remembered, and beats the thing it removes | an erased stroke, a deleted page, a document in the trash |

Where reMarkable already has a CRDT we **use its encoding unchanged**. A stroke we add is a
0x05 block with a `CrdtId` under our author slot; a page we delete is a `deleted` register
in `cPages`. The tablet sees ordinary files. Our layer only adds what is missing: stamps
where reMarkable has none (the library), a consistent identity across files, and a merge for
each file type that the tablet would agree with.

Every piece of state, by shape:

| State | Shape | Stored in | Identity | Stamp |
|---|---|---|---|---|
| item name, parent, starred, last page | register | `.metadata` | item uuid + field | ours, three-way (§5.3) |
| item deleted | tombstone | absent from root | item uuid | none |
| document and folder tags | set of registers | `.content` `tags` | tag name | millis |
| page tags | set of registers | `.content` `pageTags` | page uuid + tag name | millis |
| page order | sequence (fractional) | `.content` cPages `idx` | page uuid | `author:counter` |
| page template, redirect | register | `.content` cPages | page uuid + field | `author:counter` |
| page deleted | tombstone | `.content` cPages `deleted` | page uuid | `author:counter` |
| layers in a page | sequence | `.rm` 0x01, 0x04 | `CrdtId` | position |
| layer name, visibility | register | `.rm` 0x02 | `CrdtId` + field | `CrdtId` |
| strokes, highlights | sequence | `.rm` 0x05, 0x03 | `CrdtId` | position |
| erased stroke | tombstone | `.rm` item with no value | `CrdtId` | none |
| typed text | sequence of characters | `.rm` 0x07 | `CrdtId` per character | position |
| paragraph style | register | `.rm` 0x07 | character `CrdtId` | `CrdtId` |
| current layer, background | register | `.rm` 0x0d | field | `CrdtId` |
| pdf / epub | register (whole file) | the body file | item uuid | ours; loser kept (§5.4) |

## 4. Identity and clocks

**One uuid per install.** It is our author everywhere. An install is one registration
under one client name: the client hashes a fixed namespace, the device id the session
token carries and the name in `ClientOptions::name` into a version 8 uuid
(`InstallId::derive`). A library hashes the same device id and name in a namespace of its
own (`InstallId::derive_library`), so a library and direct calls of its client edit as
two installs, and their pages combine as two devices' do. Neither is saved; once either
edits a page, `Page::authors` lists it.
The library's open pages still take the client's hold on a page, so the two never hold
one page at once.

Two cases follow from the id being the same wherever the registration and the name are.

- One device token can be used by two programs at once: two browser profiles, a phone
  restored from a backup beside the phone it was backed up from. Under one name both write
  under one author, and each mints ids by counting up from what it has seen, so apart they
  would give the same id to different items. Such programs give different names.
- A saved state that is wiped starts again under the same id. It mints ids by counting up
  from what the pages it reads hold, so it reuses an id only for an edit the wiped state
  made and never sent. That holds while the account answers with its newest root; a wiped
  state cannot tell an older answer. A kept state can: it holds the root's generation, so
  it refuses an older root, and the highest counter of each page it edited, so it reuses no
  id even if the account itself goes back.

A page edited without a client (`Page::edit_as`) takes a uuid the caller keeps.

**Per-file author slots.** `.rm` and `cPages` name authors by small slot numbers, each file
with its own table. The first time we edit a file, we add our uuid to its table under the
slot our uuid prefers: 2 plus the first eight bytes of the SHA-256 of its lower-case text,
big-endian, modulo 254, so from 2 to 255, the same on every page and every `cPages`. If
the table lists that slot or any id in the file uses it, we take the next one up that
neither does, wrapping from the file's highest slot back to 2. Slot 0 is reserved, and slot
1 is the tablet's (a page's migration id, `1:1` on every real page, holds it even where no
table names it), so we take 1 only when every other slot is gone. A slot, once used in a
file, never changes: renumbering would change the identity of every item written under it,
and a replica that merged the old numbering would diverge.

Taking the lowest free slot instead would make any two of our installs that first edit one
file apart claim the same slot every time. Starting from the uuid's own slot, they claim
the same one only when their preferred slots are equal, about one pair in 254, or close
enough that probing past slots already taken brings them together.

The one exception: two of our installs can edit the same file for the first time while
apart and both claim the same free slot. The rule that settles it is that **the account's
copy never moves**. A slot the account's copy gives an install is that install's for good,
because the tablet and every other replica may have read the items under it.

So before a copy is merged into the account's, it *yields* to the account's author table
(`ReadSide::yield_to`, called from `merge_into_blocks` in `rust/src/files/page/merge.rs`,
and `yielded_content` and `yielded_page_list` in `rust/src/files/merge.rs` for `cPages`, all
over `plan_yield` in `rust/src/crdt/authors.rs`):

1. An install both tables name takes the slot the account's gives it.
2. An install whose slot the account's table gives to another uuid takes a new one: the
   slot it would take on joining the two files together, its preferred slot or the next
   up that no row and no id of either copy uses.
3. Every id and stamp under a slot that moves is rewritten, and so is the table row.
   Nothing in the account's copy is touched.

Which install keeps the slot is decided by which reached the account first, and the root's
compare-and-swap puts those in one order for everyone. The items that move exist only on
the copy that moves: had they been in the account, the account's table would name their
install at that slot and rule 1 would apply. The same holds one level down, where a
writer's copy yields to the page the library holds (§8.3). An install's older copies still
name the old slot; rule 1 moves them when they are next merged. A copy that would have to
move onto a slot it still uses for something else is left alone, and the merge refuses one
uuid under two slots. A page that keeps ids as bytes (a block this code cannot read, or
the value of a text item or of a 0x08 block) is not renumbered either, since those ids
would go on naming the old slot: the move is refused, and the copy is kept and reported.

A move can change a page's order, when the moved items tie with another author's (§8.1).

`Page::merge` itself takes two copies with no account between them and cannot know which
one others have read. Where both gave one slot to different uuids it moves the side whose
uuid sorts higher to the lowest free slot, so that the result is the same whichever side
is passed first. That is right only while neither copy has been sent anywhere, and neither
the library nor `ClientPage::merge`, which takes its argument as the account's copy, relies
on it: both yield first, so the tables they hand to the merge agree.

**Two clocks, both totally ordered by (time, author):**

- *Inside a file*, the counter of a `CrdtId` is a Lamport clock: a new id or timestamp
  takes one more than the highest counter anywhere in the file. So anything we write
  compares after everything we read. Ties between authors break by slot. This write order,
  counter first and then author slot, is the `Ord` of a page's `CrdtId` and of a
  `cPages` stamp (`files::CrdtStamp`), so the greater of two is the later write. A page's
  blocks list ids in this order too (§2.1); the runs of its typed text do not.
- *In the library*, which has only millisecond times, we use a hybrid clock: a stamp is
  `max(now, last + 1, newest time seen from the account + 1)`, with `last` persisted and
  `now` read from `rmapi::now_millis`. A device with a slow
  clock still stamps its edits after anything it has seen. Ties break by install uuid, and
  a stamp read from the account loses a tie to one of ours.

A client's own file edits (§5.5) are timed by `now_millis` as it reads, with nothing
persisted between calls.

## 5. Merge rules

### 5.1 A page (`.rm` v6)

Both sides are parsed to blocks. The merge:

1. **Authors.** Union the author tables. A copy merged into the account's has yielded
   first (§4), so a slot clash is left only between two copies neither of which is the
   account's, and the side whose uuid sorts higher moves.
2. **Items.** Union every sequence item by `(parent, CrdtId)`. The same id on both sides is
   the same item. If either side has it as a tombstone, the result is a tombstone: an item's
   value never changes after insertion, so the only possible difference is that one side
   erased it. Two different live values under one id is corruption; the page is not merged
   and the conflict is reported.
3. **Registers.** Every last-writer-wins value takes the side with the higher timestamp.
4. **Layers.** Scene-tree and tree-node blocks union by node id; their fields are registers.
5. **Text.** Characters union by id (runs are split into characters, merged, and re-joined
   into runs); styles are registers keyed by character. A compacted run of erased items is
   split and re-joined the same way. A run longer than 65,536 ids, or a page whose runs hold
   more than 262,144 ids between them, is not merged and is reported: a file of a few
   hundred bytes can claim millions. Where one side holds an id inside a run and the other
   holds it on its own, the run's reading of its neighbors wins, since the tablet has
   already dropped the item's own. Two stated neighbors that differ are refused like two
   live values, with one exception. An item that ends a part of a run, one that other text
   was typed into or that was partly erased, states the run's right neighbor, as the tablet
   writes it: that is what the item was inserted before, since the ids after it were minted
   later. Its own next id, stated or read inside a run, says the same where the item at that
   id goes on from it to the end of a run that states that neighbor, and the two are one
   reading. The merge then keeps the part's end, so a run that one copy holds in parts stays
   in those parts whatever it is merged with. A next id, stated or read inside a run, that
   does not say the same is refused, so three copies merge, or are refused, in any order.
   Items that go on from each other as one run, the first stating the second as its right
   neighbor, as some writers list a run, are read as the one run they make. Where the sides
   erased an item in different forms, the 0x08 form is kept over a stroke block without a
   value (the greater block type), since which the tablet means by each is unknown (§9).
6. **The page size and the text box.** Two values of a page were first written plainly
   and later a second time with a stamp, shaped like the other registers: the page size
   (scene info field 5 as two whole numbers, field 7 as two fractions, field 8 as two
   fractions with a stamp) and the width of the typed text (the text block's plain width
   and its stamped width). Two more only ever had a stamp: the typed text's width setting
   (scene info field 9: 0 narrow, 1 medium, 2 wide) and a rectangle whose meaning is not
   identified (field 6). In every real page read the plain and the
   stamped copies are equal, and a value the tablet added to an older page is stamped
   `0:0`.

   The stamped copy is the value. A page that has only the plain copy reads as that
   value stamped `0:0`. Each of the four is merged as any other register: the higher
   stamp wins, counter first and then author slot, and with equal stamps the greater
   value, compared by its bits, so the result does not depend on which side is first.
   The merged page writes each copy that either side writes, and every copy holds the
   winner: a side that lacks a field gets it from the other, and a plain copy is
   rewritten to the winning value (the whole numbers rounded). The text box's place
   goes with its width: the merged text takes the left and top edge of the side whose
   width wins, which on a tablet page is minus half the width, and 234. None of these can
   stop a merge.

   A tablet lays typed text out 234 from the top and centered. On a Paper Pro, 1620 wide,
   the three settings are 740, 936 and 1152 wide; the widest leaves 234 on each side, which
   is also the 936 that every page 1404 wide was given before the setting existed. Setting
   the width writes the setting with a new stamp and the width with the stamp after it,
   as the tablet does.

   **Everything else** must be identical on both sides, or the page is not merged and
   the conflict is reported: unknown blocks, unknown trailing bytes inside a block, the
   header versions of blocks that hold registers, the scene tree entries and the
   migration info. Page info counts take the larger of each side's, so merging a page
   with itself changes nothing. Whether the tablet counts a merge in `mergesCount` is
   unknown (§9).
7. **Order** is not stored, so there is nothing to merge: it is recomputed from the union by
   the same sort every reader uses (§5.1.1).

The merged page is written in the block order the tablet uses (§2.1). Before any merge, each
side's unmerged parse must re-serialize to exactly its input bytes, and taking it apart into
what merges and writing that back must give the same blocks (the rows of the author table,
and the runs and styles of the typed text, in any order). A tablet lists none of these three
by id: one real page lists the author of slot 2 before that of slot 1, lists a run typed
later by a second author where it reads rather than after the first author's, and lists its
styles lowest character first where another page lists them highest first. So a merge keeps
the order of a side that holds every row, run or style of the merged page (a run with its
first id and its length both), and when the two sides hold them all in different orders, or
neither holds them all, it writes rows by slot, runs as the text reads, and styles by the id
of their character, highest first; a style set on an open page goes in at that place. Runs
as the text reads is how a tablet lists them (§9, item 11). The runs are first joined by id,
then listed as the text reads them, and a run that other text was typed inside is written in
parts: each after the first names the id it follows as its left neighbor, and each states
the run's right neighbor, as a tablet writes them. A part an erasure ends states it too. A
merge reads the end of such a part as it reads the end of any item, so a page written this
way merges with itself to its own bytes. An erased run that keeps its value is not cut but
written whole where the text first reads it, and only text whose runs give no order is
written by id. A page edited here is written the same way, from the order it keeps, without
sorting the text again. A codec that can't reproduce a file doesn't understand it well
enough to rewrite it, so that page is reported, not merged. Every real page, merged with
itself, comes back byte for byte.

#### 5.1.1 Ordering a sequence

A topological sort of the constraints `left → item → right`, over **all** items including
tombstones, with `0:0` as the two ends. When several items are ready at once they were
inserted concurrently into the same gap, and a fixed tiebreak picks between them.

The tiebreak has to be the tablet's, or the same page shows its strokes in a different order
on the tablet than here. It is the higher author slot first, then the lower counter:
rmscene's `toposort_items` places concurrent items this way because "the reMarkable places
higher author IDs first"
([`crdt_sequence.py`](https://github.com/ricklupton/rmscene/blob/main/src/rmscene/crdt_sequence.py)),
and the pure TypeScript codec of rmapi-js 14.x did the same. So two of our installs order
one gap by slot too, which is why §4 keeps them from sharing one.

That codec also dropped tombstones before sorting and treated a neighbor it couldn't find as
the end of the list, which misplaces items anchored to an erased stroke, such as item 21
above. The Rust version keeps tombstones in the sort. A neighbor that is truly missing (a
damaged file) makes the page unmergeable rather than guessed at. So does a node that
contains itself, one that two shown items place, and one nested more than 64 deep under the
root: no real page nests past a group in a layer, and a file of a few kilobytes built that
way would otherwise take a reader exponential time or all of its stack.

#### 5.1.2 Which neighbors a new item states

The sort only works while the constraints don't contradict each other, and the items of
one page are written on several devices that can't see each other's. So what an item may
state is restricted:

> A new item states a right neighbor only if its left neighbor is already placed
> before it by a constraint. It states none when the two are in that order only by the
> tiebreak.

"By a constraint" means one of three things, on the copy that makes the item: the right
neighbor is the next id of the left one's run; it is the right neighbor the left one
(or its run) states; or it states the left one as its own left neighbor. An item put
after `L` takes as its right neighbor the first element after `L` in the order for
which one of those holds, and `0:0` when there is none. An item at the start states no
left neighbor and the first element as its right; one at the end states the last
element and no right. A character typed at a cursor goes after the element before the
cursor in the same way.

Why this is enough: a constraint is never taken back (an erased item keeps its
neighbors, and a run split or joined keeps the same chain), so every copy's constraints
are part of the union's. Suppose the union had a cycle, and take the item on it that
was made last. Nothing on the cycle names it, since whatever names it was made later, so
the cycle passes through it as `L → item → R`. On the copy that made it, `L` already
reached `R` through older items, so the cycle can go that way instead, and is then a
cycle among older items. Repeating this ends with a cycle among no items at all. An
item with only one neighbor can't be on a cycle when it is the last made. So no merge of
copies that follow the rule contradicts itself, in whatever order they are merged, and a
renumbered author slot (§4) changes only the tiebreak, which the argument never uses.

Without the rule it does happen. Say `a b c` were typed after `P` on one device and `n`
after `P` on another, so the order is `P a b c n` with `c` before `n` only by the
tiebreak. One copy types `x` between `c` and `n` and states both: `c → x → n`. Another
types `e` between `b` and `c`, which holds `c` back until `e` is placed and lets `n` go
first (`P a b n e c`), then types `y` between `n` and `e`: `n → y → e`. Together:
`n → y → e → c → x → n`.

What the rule costs is exactness in such a gap. An item with no right neighbor is
ready as soon as its left one is placed and takes its turn by the tiebreak, so it can
land after other items that were ready beside it rather than directly after its left
neighbor: `x` above states only `c`, and shows before or after `n` by author slot.
Everywhere the order is fixed by constraints, as on a page drawn on one device or text
typed on one, the right neighbor is the next element.

All 14 items on the 105 real pages that state both neighbors keep the rule, which says
little: nothing shows any of those pages was edited on two devices apart. The tablet's
items are read and merged whatever they state. If it ever writes one between two
elements only the tiebreak orders, and a copy elsewhere orders those the other way,
their merge contradicts itself, is not sent, and is kept and reported (§8.1).

### 5.2 Document structure (`.content`)

- Pages union by uuid. Every cPages field is a register; `deleted` is a tombstone.
- Order sorts by `idx`, then by the uuid of the `idx` register's author when two `idx`
  values are equal (both sides inserted into the same gap), as the tablet does (§2.2), then
  by page uuid. Pages not deleted come first. A page we insert gets a fresh `idx` strictly
  between its neighbors, in the tablet's shapes.
- Author tables merge as in §4: ours yields to the account's, and a side that moves slot has
  its `author:counter` stamps rewritten. The table is written by slot, highest first, as the
  tablet writes it in 350 of 355 real documents.
- Tags are a set with an add stamp per entry; with no removal record in the file, a removal
  is found by comparing against the last synced copy (as in §5.3). An add and a concurrent
  removal of the same tag keep the tag. Where both sides changed them, they are written
  by stamp; otherwise they stay as the side that changed them has them, so a merge of a
  file with itself is that file.
- A tag is known by its name, a page tag by its page and name. A tag we add is stamped with
  the time of the edit, which comes after every time the library has seen, so a tag removed
  and added again beats the copy it was removed from. Adding to a list of bare names writes
  stamped tags, the bare ones stamped zero, as a merge writes them. Adding a tag already
  there, or removing one that is not, changes nothing and is not sent. A deleted page keeps
  its tags, as it keeps the rest of its entry; a page tag is added and removed only on a
  page not deleted.
- Everything else in `.content` (zoom, margins, font) is a register per field, compared
  three-way as in §5.3, since those fields have no stamps; objects such as
  `extraMetadata` merge key by key. When both changed one field, the side changed
  later wins, as in §5.3: the account's side is timed by the item's `lastModified`, ours by
  the edit's stamp. The field is reported. Only an exact tie falls back to comparing the
  values' text, so the choice never depends on which side is which. A page's bare `modifed`
  time keeps the later of the two.
- `pageCount` is recounted from the merged pages when both sides kept it equal to their
  number of pages not deleted, as the tablet does on 351 of 355 real documents; otherwise
  it merges three-way like any other field.
- A document without `cPages` keeps its pages in the older `pages` list of ids, with
  `redirectionPageMap` (the page of the PDF or EPUB each id shows, -1 for a page added),
  `pageCount` and `originalPageCount` beside it, as the reMarkable Mac app writes them for
  a document the tablet never opened. These have no stamps, so when both sides changed
  `pages` the merge takes all four from the side changed later, as one field, and reports
  `pages`; a list and a count from different sides would not agree. Where the later side
  is ours and its edits of the list are known (the library's ops, a client file's recorded
  edits), they are made again on the account's list instead, so the ids another device
  wrote stay: a page added after a page, a page moved or deleted, a count set (§8.1).

### 5.3 The library (`.metadata`)

The account keeps one time per item and nothing per field, so a pure CRDT is impossible:
we can't tell which field a tablet edit touched from the stamps alone. Instead, each field
is merged **three-way** against the *base*, the last copy of the account we synced with.

For each item and field:

| base → account | our queued edit | result |
|---|---|---|
| unchanged | none | base |
| unchanged | edit | ours |
| changed | none | account's |
| changed | edit | higher stamp; the account's side is stamped with the item's `lastModified` |

"Edit" and "changed" compare values. A field set and set back here before a sync could
have sent it is not an edit, so what another device set in between holds, however late ours
was set back.

After every fetch the base becomes the account, exactly, and queued edits either survive
this table or are dropped and reported as lost. What we show is the base, with any item
being restored (below), and the surviving edits applied.

- **Delete** is an item missing from the account, or one the account still lists with
  `deleted: true` in its `.metadata`: the tablet's "empty trash" may write that first and
  drop the line later. **An edit restores it.** Any edit queued for it (a rename, move,
  pin or reading position, a `.content` or page edit, a writer's copy (§8.3)) keeps the
  item and puts it back in the same write as the edits: its `.metadata` read from the
  account's last copy and written again not deleted, the files the edits change uploaded,
  a new item index naming the account's last copies of the rest, and a line for it in the
  root index. It goes back where it was last: its folder, or the trash. Only the edited item
  comes back; if its folder is gone too, it is stray, as below. The sync report
  lists every restored item in `recovered`; if the answer to the write was lost, the first
  sync to find the item back reports it. Trashing is a move and is not a delete: edits
  to a trashed item apply and it stays in the trash.
  - *Why*: deleting is the one thing a person cannot see happen to what they are working on.
    An edit made here is newer news that the item is wanted, as with a restore beating a
    queued delete. Two installs restoring the same item write one copy, since it keeps its
    id.
  - *The files must still be there.* The account keeps the blobs of a deleted item fetchable
    by hash for at least weeks, and no call deletes a blob, but nothing guarantees it. So
    before the write, every old file the new index would name is asked of the account
    itself, in one batch, rather than of the cache that remembers it once held them; one it
    lost that the store holds is sent again. If any is lost from both, the item stays
    deleted: its queued edits are lost with `LostReason::Unrecoverable`, and its document
    files' edits kept with `ConflictReason::Unrecoverable`. A store that gives a different
    number of answers than it was asked whether it holds them fails the sync instead, so
    nothing is given up and the next sync asks again; the same holds for the body of a
    document made here.
  - *The item put back is as the install that puts it back last knew it.* A write another
    device made to it after that, and before the delete, is not in what is put back.
  - *Which install put an item back can be unclear.* A write that lands but is answered as
    refused is not reported in `recovered`. Another install's restore of an item that was
    being put back here is reported as this one's while a write that put it back is
    unanswered and may have landed, and after a restart.
  - A delete queued here too leaves it deleted, and an edit to an item this device never saw
    in the account is lost as `LostReason::Purged`.
- **A parent is a register only a move changes.** Nothing is written to fix one. An item
  whose parent is missing (purged, gone from the account, or not a folder), and every item
  of a parent cycle (A into B here, B into A on the tablet), is *stray* until someone moves
  it: under neither the root nor the trash, with `Top::Stray` as its `top`, and listed by
  `Handles::stray`. What is inside it stays inside it. A guess
  written back would look like a real move. A move or a create into a folder that is gone
  is sent as asked, and the item shows the same way. Every walk up an item's parents, to
  check a move or a restore or to see whether an item is still inside a purged folder,
  stops at a parent that is not a folder, so an item stored under a document is not inside
  it.
- **Hard delete**: a queued purge removes that one item from the account; what is inside a
  purged folder then shows as above. A document purged here takes its unsent file edits
  with it: they are not merged, sent or kept as a conflict. A purge of an item the account
  has since taken out of the trash is abandoned. `purge_all` and a purge of the trash note
  every item below the folder or in the trash when called, walking down through folders
  only (an item stored under a document shows as stray, not inside), and a sync purges
  only those still there in the fetched account with the local edits: an item another
  device moved out, or under a document, or that sits in a folder another device moved
  out, is kept, its purge lost as `LostReason::MovedOut`, and one it moved in is not
  purged. An item whose walk up reaches a folder another device purged, between it and the
  purged folder (or the trash), is no longer inside: it is kept and stray, its purge lost
  as `LostReason::FolderPurged`.
- **Also carried from the account**, not merged: file type, size, and the item's own
  hash from the account, which is what tells a sync to skip an unchanged document. Layout
  settings (font, scale, spacing, margins, alignment) and tags are read from `.content`, not
  copied, and tags are edited there (§5.2).

### 5.4 Bodies

A document made here (`create_document`) is a queued create plus what its files hold: the
body in the platform's store by hash, and its `.content`. A sync sends the body first,
the platform sending it from its store (`Platform::upload`), then writes the document's
files in the same root write as every other edit; a lost race recomputes, and a write whose
answer was lost is found in the account on the next fetch and settled.

Replacing a body is not implemented. The rule for it is that a body is one register
holding the whole file. If both sides replaced it, the higher stamp wins and the loser is
kept: it stays in the local store, pinned, and is reported with both hashes until the
caller resolves it.

### 5.5 Files edited through the client

A `Client` keeps no queue and no base between calls, so a `.metadata` or `.content` it reads
(through `ClientFiles`, each held with the client and the item's reference) carries its own:
the file as read, when that version was made (the item's `lastModified`), and the edits made
since, one per field, each timed by `now_millis` (§4) when it was made. A setter records an
edit, and a later edit of a field replaces the earlier one; a getter reads the file with the
edits made. `push` (or `put_metadata` and `put_content` on the plain file) writes the file
with its edits, and fails with `HashChanged` if the account lists another version of that
file than the one read, unless `OnConflict::Merge` merges the edits onto that version as
below and pushes again. A write that goes through leaves the file holding what it wrote as
read, with no edits, and a `.metadata`'s version counts up from the account's. The page
edits of a `.content` are made under no author until the put signs them as the client's
install, at its row of the author table or the slot it would join at (§4).

`merge(&newer)` then puts the edits on the newer version, by §5.3's table with the file as
read as the base:

- An edit of a field the newer version left as read is kept.
- Of a field both changed, the edit is kept, and wins, when it was made after the newer
  version's `lastModified`, and is dropped otherwise, leaving the newer value. Either way
  the field is listed in `overwritten`. An edit made in the same millisecond as the newer
  version is dropped.
- A `.content`'s tags and pages carry stamps of their own (§5.2), so their edits are always
  kept and the three-way merge of §5.2 orders them by stamp, the newer version's author
  table holding still (§4). Its other fields follow the two rules above, one edit per key,
  so an edit of one key never drops an edit of another; the `pages` list and the keys
  beside it are one field (§5.2). A page edit of a document without `cPages` records the
  edits made since the read with the list they left, and when it is kept over a newer
  version that changed the list, the edits are made again on that version's list.
- Every key of a `.content` can be set: a field this crate reads through its setter, and any
  key through `set_extra`, which sets the field a key names after checking the value reads
  as one. A setter that can leave the file at odds with itself (counts that do not match the
  ids, a map that points past them, a raw `cPages`) says so, and names the edit that keeps
  it whole.

The result is the newer version as read with the edits kept, which is put again the same
way. Unlike the library's stamps, a client's edit times are not hybrid: a client whose
clock runs slow loses a field to a newer version it should have beaten (§7).

A page records no edits and merges as the library's do (§5.1). A `.pagedata`, a page's
metadata and its highlights record timed edits as a `.content` does, merged by the same
two rules at a finer key: a `.pagedata`'s template name per page, a layer of a page's
metadata per layer, and a highlight by its value, where an added or removed highlight is
always kept. A file the account does not hold reads as an empty one.

A `Batch` (`Client::batch`, or `push_all` over a tuple) writes the files of many items in
one root write. Each file is checked on its own: it conflicts only when its item changed
since the read and its own file did too. With `OnConflict::Fail` any conflict fails the
whole write; with `OnConflict::Merge` each conflicting file is merged onto a copy and the
whole write is tried again. The merged copies replace the files only once the write goes
through, so a push that fails, on any try, leaves every file and its reference as they were.
A batch that lists one file twice, or a file read through another client, is refused before
anything is read. A page goes up with the document's `.content` when that `.content` lists
it, even if the account's does not yet.

## 6. The interface

`library::Library` is one replica of the account, usable offline, over all four levels.

- `Handles::root` and `Handles::trash`, on a `&Library` or an `&Arc<Library>`, hand out
  the folders and documents as they stood when asked for, with a document's pages in
  order, and `Handles::stray` the stray items (§5.3). A page's content loads when it is
  asked for.
- An edit is a method of the object it changes: rename, move, star, trash, restore, tag,
  purge and purge with contents on an item; add, delete, move and tag on a page; a
  `.content` field on a document. It shows at once and is queued, and an edit that keeps
  the object returns it as it is now.
- `DocumentPage::open` gives a writer its own copy of one page, edited like any other
  replica's and logged as it goes. Nothing of it is sent, and nothing merges into it,
  until it is closed. Then it merges into the page by §5.1 and its edits join the queue.
  One writer holds a page at a time, through the library or as a `ClientPage`. A second is
  refused at once, and reading is never held up.
- `Handles::changes_since` gives the items changed and the ids removed since a version.
  It is a pull, so it works through uniffi and wasm alike. An edit that was overruled is
  in the sync report, with what overruled it.
- `Library::sync` fetches the root, finds changed files by hash, merges each file by its
  rule, writes, and swaps the root with compare-and-swap. If the swap loses, it starts
  over from the fetch.
- `Library::sync_until_sent` runs passes of `sync` until every edit made before the call
  is in the account (§6.2), and none if they all are already.

Each edit is written in the encoding of its level: a stroke as a 0x05 block, a page delete
as a `deleted` register, a rename as a queued `.metadata` edit.

### 6.1 Saving locally

The replica does no local I/O of its own. Committing an edit locally is separate from
syncing it, and the library writes its state through the platform's `StateStore`, which
the host implements over a file, SQLite, IndexedDB or Room. This is how the established
engines split it:

- **Automerge** hands back only what changed since the last call (`saveIncremental`), and a
  whole compacted document on request (`save`); its repo writes the pieces to a pluggable
  storage adapter and compacts them now and then.
- **Loro** streams local updates to a subscriber (`subscribe_local_update`) and exports
  updates since a version or a full snapshot.
- **CKSyncEngine** gives the app a serialized state after every change (`stateUpdate`),
  which the app persists and hands back at launch; a crash before the save simply replays
  from the last saved state.

rmapi follows Automerge's repo:

- An edit applies at once, synchronously, and adds a **record** to an unsaved log. Every
  record has a number, one more than the record before it.
- **`Library::save`** writes the records made since the last save with
  `StateStore::append`, and counts them stored once it returns. A save that fails keeps
  them, and the next save writes them first. A sync saves before it sends and again after
  it lands, so a host calls `save` itself only for an edit that should outlast a crash
  before the next sync.
- **Compaction.** After a sync's save, once the records stored since the last snapshot
  outgrow it and a mebibyte, the library writes a snapshot of the whole replica (base,
  queue, clock) with `StateStore::replace`, which drops the records it covers.
- **`Library::load(client, &options)`** rebuilds the replica at launch from
  `StateStore::load`: the last snapshot plus the records after it, which must follow on
  without a gap. With nothing saved the replica is new. State saved under another device, as
  by an earlier sign-in, is cleared and the replica starts new, since its queued edits
  cannot be sent from this one; the blobs in the store stay. A load that fails gives the
  client back with the error.
- Sync also changes state (a new base, edits leaving the queue); those changes are records
  like any edit, one a pass. A pass that found nothing new and sent nothing writes none, so
  the time of the last sync is saved with the next record a sync writes, or the next
  snapshot.
- **A sync sends a document file's edits only once they are stored.** Page items and
  `cPages` stamps take one more than the file's highest counter, so an edit a sync sent and
  a crash then lost from the log would be minted again for a new edit: over an erased item
  the new one merges away, over a live one the page no longer merges. Rebasing the new edit
  onto the account's copy cannot tell the two apart, since an erased item keeps no value to
  compare; holding back what is not stored means everything the account has from this
  install comes back on a restart. A sync saves first, and a save that fails stops it with
  `SyncError::Save`. The hold is per record: a file's edits are released up to the last
  record stored and no further, so an edit made while a pass runs waits for the next, and
  a file whose local copy was started over waits for the record that started it. Library
  edits carry no minted ids and go whether stored or not.

**What goes in the log is small.** Library records are field edits and stamps. Page edits
are logged as the edit itself (one stroke's points), never the whole page: the op the page
made, ids included, in binary, in an entry a few dozen bytes larger than the points or
characters it carries. Every other entry, and the snapshot, is JSON; a page edit's entry
starts with a zero byte, or a one for an edit to a writer's open copy (§8.3), which no JSON
does, and a snapshot holds the same op as base64. File contents (a pdf, an epub, whole `.rm`
pages as fetched) live in the platform's store, named by hash, and the log and snapshot only
name them. A snapshot of a few thousand items is well under a megabyte.

A `StateStore` takes and gives plain bytes, so it crosses uniffi and wasm as they are.
`NativePlatform` keeps the state in memory, or with `in_directory` in a `StateDir` in a
directory of the account's: a
snapshot file and a log of checksummed records, which a load cuts at the first damaged or
unfinished one. Bodies stay with the platform's `Store`.

### 6.2 Syncing until sent

A person who asks for a sync expects what they had done by then to reach the account, not a
pass that may have lost its race. `sync_until_sent` is that promise, and `sync` stays the
single pass it is built from. It promises nothing about what other devices changed: with every
edit already in the account it returns without contacting it, so reading the account takes a
`sync`.

- **A position.** Every local edit (a queued library edit, a document made here, a document
  file edit) takes the next number of a counter the replica keeps while it runs. A call
  records the counter as it starts, and waits until everything at or before that number is
  settled.
- **What a pass settles.** A pass stages under the same lock as the fetch it follows, so it
  covers every edit made before the stage; when it lands, or finds the account already holds
  its projection, everything up to the stage is settled. A document file edit held back for
  not being stored when the pass began (§6.1) is not, and neither is anything after it. An
  edit that could not be sent as made (overruled, kept as a copy) is settled too: it is
  reported, and another pass would not change it.
- **Passes until then.** A lost race, or several (a pass gives up as contended after five),
  is fetched again and recomputed, so edits made meanwhile go in with it; there is a
  jittered wait before the next pass, within the call's time budget. A pass that lands
  having staged before an edit the call is waiting for, one made after another caller's pass
  had staged, is followed by another.
- **Callers share passes.** Syncs run one at a time, so a call made while a pass runs waits
  for it, and runs one of its own only if that pass left something it is waiting for. Each
  returns once its own position is settled, so a second click returns after the first, or
  with it.
- **When it stops.** No connection at all (the transport failed, rather than the server
  answering) stops it with an offline error, and a 401 or 403 that the client's own
  session renewal did not cure with an unauthorized one; both leave everything queued, for
  the host to call again once the network is back or with a new session token. A 5xx, 429
  or 408, or a body cut short, is waited out with the same jittered backoff, one second
  doubling to a minute. Anything else, a save that fails among it, stops it with the
  error, since another pass would fail the same way. An edit of an item the account holds
  in a form the library cannot read stops it with the items withheld, since no pass can
  send it.
- **A time budget.** The caller says how long it will wait through a server in trouble and
  lost races: about a minute for a person at a button, about an hour for a sync in the
  background. There is no default in Rust, since neither is right for every caller; the
  bindings default to an hour. The budget is timed by the platform's `sleep`, a timer that
  races the passes from the call, so a change of the wall clock neither shortens nor
  stretches it; a wait is cut short where it ends, and a pass under way is never cut off, so
  the first pass of a call with edits to send always runs and one that lands just past the end
  still counts. A pass that fails or loses its race once the budget is spent stops the call
  with a timed-out error carrying that failure, everything still queued.

## 7. What can go wrong

- **The tablet states neighbors we wouldn't.** §5.1.2's rule is ours. An item the
  tablet writes between two elements only the tiebreak orders can leave a merge that
  contradicts itself; that page is kept and reported, not sent.
- **The tablet orders differently than we do.** The sequence tiebreak follows rmscene's
  reading of the tablet (§5.1.1); if a firmware differs, strokes drawn into the same gap on
  two devices while apart stack in a different order on each. Cosmetic.
- **A page put back to an older copy can bring erased strokes back.** An erasure is known only
  by its tombstone in the file (§5.1). When a tablet replaces a page with a copy from before
  the erasure, no side of a later merge need hold the tombstone, since a library drops its
  own once sent, and the strokes show again. No ink is lost.
- **Page files only grow.** Tombstones are forever. A page erased and redrawn many times is
  bigger than it looks. Accepted.
- **255 authors per file.** The slot is 8 bits in a `CrdtId`. Far beyond any real use.
- **262,144 blocks and 262,144 shown characters of typed text per page.** A block of no
  bytes and a typed character each take many times their size in memory once read, so a
  page past either is refused: it does not read or does not resolve, an edit that would
  take a page past one fails, and a merge that would is kept and reported.
- **Library clock skew between the tablet and us.** The tablet's `lastModified` is its own
  clock. A tablet running minutes slow loses a same-field race it should have won. The
  hybrid clock only protects our own ordering. Accepted; reported as a lost edit, so it is
  visible. A client's own file edits (§5.5) have no hybrid clock, so its own clock running
  slow loses it fields too; `merge` lists them in `overwritten`.
- **New firmware adds a block or field.** A page's blocks are kept byte-for-byte and passed
  through unchanged. A `.content` keeps every key it does not name, in every object of the
  file, and a text value it has no name for, and writes both back as they were read. If both
  sides differ in something we don't understand, the page is reported, not merged.

## 8. How the library implements it

`rust/src/library/` implements the library layer of this design: §4's hybrid clock, §5.3's
three-way merge, and §6.1's saving. It also edits and syncs pages and `.content` (§5.1,
§5.2), described in §8.1 to §8.3. Bodies (§5.4) are not merged.

What a fetch and the queue do:

- After a fetch the base is the account. A queued edit that loses the three-way table is
  dropped and reported in `SyncReport::lost_edits`, with the account's write that won.
- What a report lists that no later sync would find again, the lost edits, the conflicts,
  the overwritten fields and the items put back, is held by the ledger (`Unreported`),
  recorded with the change that caused it and saved with it. It is handed over by the sync
  that returns it, whichever pass or edit found it, and stays for the next one when a sync
  fails, is dropped or never returns for a crash. The fields a merge overwrites are saved
  before the merge is sent, since once the account holds it no merge finds them again. That a
  report was returned is recorded by the next save, so a crash between the two reports the
  same things a second time, and never not at all.
- The clock is saved with the library, and takes in the times read from the account.
- An edit goes to the unsaved log as it is made.
- The items of a parent cycle, and the items whose folder is missing or is not a folder,
  are stray: their `top` is `Top::Stray`, and `Handles::stray` lists them.
- A queued purge removes the item from the account, whatever it holds.
- A fetch skips an item whose hash in the root index is the one the base has, unless the
  base holds it flagged unreadable, which each fetch reads again.
- `sign_out` takes the library by value, and clears what it saved and the blob store. The
  client forgets its session and device token, so every later request through it fails
  unsent as unauthorized.
- `Library::status` gives the progress of a sync, with a count of the items discovered,
  the last failure, and how far a write has sent its files.
- The typesetting fields are read from the item's `.content`, which the item keeps.
- An item's size is the root index's size for it, beside the size of the files the store
  holds.

Choices the design left open:

- A delete is abandoned as restored only when the last base had the item in the trash and
  the account now has it in the library. The account still showing it because our own
  trashing has not been sent is not a restore.
- A library signed in with nothing saved has no generation to refuse an old first answer
  with, so it takes a stale one for the account. An edit that sets what that answer showed
  changes nothing and is not sent, and a name or a definition given on top of it can lose to
  one the account already had, which the library had not seen, if that one's time is later.
- An edit the account already agrees with is settled, once the root it was read from is sure
  (§8.1). The account never having reported
  a reading position does not overrule one of ours.
- The root a delete replaced is kept in the library state and the sync report
  (`RootBackup`), not written anywhere of its own.
- Nothing saves on a timer: records are stored by `Library::save` and by the saves a sync
  makes (§6.1). A record counts as stored once `StateStore::append` returns; taking it to
  write does not count.
- The blob cache is saved only in snapshots, so a restart from one starts warm.

The change signal of §6 is a library version. Every local edit and every change a sync
makes to what is shown moves it. `changes_since` hands over the items of the recent
versions as they now stand, with their files and where each sits, and the ids removed, or
says the caller is too far behind. `wait_for_change` sits on top. Which
field changed, and lost edits, are in the sync report.

The library is held in persistent maps (`imbl`), so a version a reader holds costs nothing
and an edit copies only the path to the item it changes. Each folder's items, what each
root reaches and the parent cycles are kept with the tree as it is edited. What changed
between two versions comes from the maps' difference, which skips what they share. An
edit, a change set and a sync each cost what they change.

`prune_store` does nothing before the first sync, and keeps every file each item the base
holds lists, a stray one included. One item a sync cannot read is listed
in `SyncReport::skipped` and does not fail the sync: the base keeps its last good copy, or,
for one never read, what its `.metadata` and index say at the latest read, flagged
unreadable, its edits wait, and each sync reads it again until it reads. An item's tags as
shown come from its `.content` with the edits not yet sent, worked out again on each edit,
after each sync pass and on load, and held beside the shown tree so a handle reads them at
once. A sync call that waited behind another sends the edits queued in the meantime.

### 8.1 Pages and `.content`

The library edits a document's pages (add or erase a stroke, add a highlight, add, rename
or hide a layer, type or erase text), through a page opened for writing (§8.3), and its
`.content` (add, delete and move pages; tag pages and the document; write a top-level
field), shows the result at once with any account changes merged in, and sends it on the
next sync, merged with the account's copy, in the same root write as the library edits.
How:

- **An edit is logged as the operation**, as §6.1 asks: a page delete, or for a page the op
  its edit made (§8.2), with the ids it minted. A document without `cPages` takes its page
  edits on its `pages` list (§5.2), and two ops set that list: the ids given, and an EPUB's
  ids set to a count, which carries as many minted ids as the count and, made on a list,
  keeps its ids in order, adds minted ones after and drops those past the count. An EPUB
  with a PDF refuses a count, since the PDF fixes it. A page's ops go first to its writer's
  copy (§8.3), and into the page when that copy is closed. A file's ops apply to a local
  *anchor* copy of the file, held in the blob store by hash, and the log and snapshot name
  the anchor. Replaying a file's operations on its anchor rebuilds it exactly, ids included:
  a page's ops carry theirs, and a `.content` operation minted from the same file mints the
  same ids. The install takes its author slot on a page before the first op, as it did when
  the op was made, and from the same page it takes the same slot.
- **The anchor moves only at these moments.** When the account's copy has changed, the
  two are merged and that is the anchor, so the next edit sees what is shown (erasing a
  stroke the tablet drew needs the anchor to hold it): for a `.content` at the next edit.
  When a writer's copy of a page is closed, the page as the library shows it merged with
  the copy is the anchor (§8.3). A sync that sent everything a
  file's operations made drops them; a page's operations made while the write was in flight
  stay on the old anchor and merge again next time, by their ids. A `.content`'s or
  `.template`'s three-way base is the account's copy its anchor last took in, so the fields
  that merge found both sides changed go to the next report with the new anchor, or, for
  operations made during a write that landed, the local copy that write sent, which becomes
  their anchor.
- **Whether a write landed is not always known**: its answer can be lost, or a crash come
  before the answer is saved. So a `.content`'s or `.template`'s operations keep each point
  a sync may have sent them at, a load taking all it finds saved as one, and a merge takes
  the stretches between the points in turn, each against the local copy it started from. A
  stretch the account already holds changes nothing, and one that undoes an earlier stretch
  is the only side that changed, so it stands. Merged against the one base, an operation
  undone during a write would leave ours equal to the base and be taken for another device's
  edit. The last eight points are kept.
- **An edit the account seems to hold already is dropped only once the root is sure.** An
  answer from before a write that landed unheard shows the account without that write, so an
  edit since then that sets the value back looks already done, though the account holds the
  other value. The account refuses a write once its root is past the generation the write
  replaces, so only a root no later than that one is in doubt, or any root for a library
  just loaded, which does not know what it last wrote. Such a root is written back unchanged
  (`Client::confirm`) before a queued edit, of an item or of a file, is dropped as done, and
  a refusal has the sync read the root again. What to drop and what to put back are judged
  together, once, and the root is confirmed before either is applied. The doubt ends when the
  root is confirmed or found past those generations, or when a later root write is answered,
  not with a sync that wrote none.
- **A sync** rebuilds each edited file, merges it with the account's copy from the fetch,
  and sends only what differs from it. Ours is timed by our last edit, the account's by the
  document's `lastModified`, and the document's `.metadata` is rewritten with our time. A
  lost race recomputes from the fetch.
- **A page's ink is sent only to a document that lists it** (`Settled::left_out`,
  `rust/src/library/files.rs`). No device shows a page the list leaves out, so ink sent to
  one would be lost without a word. A page with ink that the account's list lacks, even
  if the account holds a file for it, and the `.content` that lists it go in one write or
  not at all (`Unit`, `rust/src/library/units.rs`). And where the list the account is to
  hold leaves out a page with unsent ink, copied, added or long there, as when another
  device deleted it or a plain `pages` list was replaced, the ink is kept as a conflict,
  `PageDeleted`. Ink on a page deleted here goes with the page once a sync sends the list
  without it. If that `.content` was edited again while the sync ran, the page may be listed
  again, so its ink stays queued for the next sync, which sends it, or keeps it as a conflict
  if the page is still out.
- **A file that doesn't merge is kept, not sent** (§5.4's rule for bodies): its operations
  and anchor move to a conflict copy, held in the blob store and saved with the library, and
  the account's copy shows from then on. It's reported in the sync report's `conflicts` with
  the reason, and stays until the caller lets it go. Each conflict stands for one set of
  edits, named by a hash of them (`FileEdits::name`), so a page's own and a writer's copy's,
  which can start from one anchor, are read and let go one at a time, and letting one go
  cannot take ink its bytes did not show. One let go before a sync reports it is left out
  of the report. The reason says which side could not be
  read: `Unreadable` for the local copy, `AccountUnreadable` for the account's, whether a
  sync or the close of a writer's copy (§8.3) finds it. An edit to a document the account
  deleted restores it instead (§5.3), and is kept only when it cannot be restored.

Choices made here:

- **Pages are fetched with their document.** A fetch that reads a changed document also
  downloads its `.rm` pages the blob store lacks, so a page can be drawn on offline. It
  costs a first sync every page of the account.
- **The install uuid is derived from the registration and the client's name** (§4), so
  opening a library writes nothing.
- **A page with no `.rm` yet** (never drawn on, or added here) starts as the new page a
  tablet writes today: its author table, page and scene info with the paper size in each of
  its forms and the wide text setting, and the first layer. The caller names the tablet
  (`files::page::DeviceModel`) when it opens the page. The blocks were read from a Paper
  Pro's new page, and other models are taken to differ only in the paper size. Two copies
  opened for different models record different paper sizes, stamped alike, and merge to the
  larger (§5.1 step 6).
- **The first layer of a page has the tablet's ids.** A new page from the tablet has one
  layer, node `0:11`, named "Layer 1" with the label stamped `0:12`, listed in the root by
  item `0:13` with no neighbors. `drawing_layer` on a page whose root holds nothing makes
  exactly that, under no author slot, whichever install runs it. Two installs that each
  draw on the same blank page apart, or one of them and the tablet, then hold the same
  layer block for block, and the merge joins it by §5.1 with their strokes in it, placed
  by the tiebreak (§5.1.1). Their next ids start at 14, as the tablet's do. A page whose
  root already holds an item, or that uses one of the three ids, gets a layer under the
  install's own slot instead, as `add_layer` makes it.
- **A page added here** gets the `Blank` template, stamped with its `idx`. A document
  without `cPages` (as uploaded, before the tablet has opened it) can't have its pages
  edited.
- **Ours yields to the account's author table.** Before every merge with the account's
  copy, and of a writer's copy into the library's page, the copy being merged in moves its
  authors by §4's rule (`ReadSide::yield_to`, and `yielded_content` for `cPages` stamps).
  An install that took a slot the account has since given to another moves off it, and
  one a merge already moved follows to its new slot when an older copy of its own is
  merged.
- **§4's exception can reorder a page, but not break it.** Renumbering an author
  changes how its items break ties with another author's items inserted into the same
  gap, so those can change places. It can't make the page contradict itself: what a new
  item states never rests on a tiebreak (§5.1.2). A merged page that doesn't resolve,
  from items some other program wrote, is never sent: it's kept and reported like one
  that doesn't merge.

### 8.2 The page

`files::page::Page` (`rust/src/files/page/editable.rs`, over `rust/src/files/page/model/`)
holds one page open for reading, editing and writing, so an edit costs the same on a page of
a hundred strokes as on one of five thousand. It is the one way a page is edited: on its
own, or as the copy a writer holds (§8.3). It hands out its layers (`Layer`, `LayerMut`) and
its one typed text (`Text`, `TextMut`) as objects, and an edit is a call on one of them. A
layer is named across copies by its `LayerId` (from `Layer::id`) and a stroke or highlight
by its `DrawnId` (from `StrokeRef::id` and `HighlightRef::id`), each made from the install
that made the item and that install's counter, so a merge that moves the install's author
slot (§4) leaves them alone. While the page is held, a stroke or highlight is also named by
a handle (`Slot`). A handle carries a number its page
took when it was read or made, so a handle kept from another page finds nothing instead of
whatever sits at the same place. A clone keeps that number for the items it starts with and
takes a new one for the items it adds, so the handles of what two copies add after the clone
differ.

- **One model.** Items sit in an arena under a slot that is theirs for the page's
  lifetime, with stroke points kept as the file encodes them. The tablet's block order,
  the highest counter and the author slots in use are kept as blocks come and go. A page
  writes back byte for byte; one the model cannot hold exactly reads as read-only.
- **The order is kept, not recomputed.** Each sequence's order (§5.1.1) is a counted tree
  that also records, after each element, how many elements the sort had ready to place.
  Where that is one, an insert between two adjacent elements is a splice, which covers
  appends, inserts between two items and typing. Otherwise the sort is re-run from the
  last point where it is one until what it has placed is again a prefix of the old order.
  The order always equals the sort of §5.1.1, which the tests and a fuzz target check
  after every edit.
- **Typed text** is edited by UTF-16 offsets, which the same tree maps to characters and
  back. Characters typed one after another join one run, as the tablet writes them, and
  erasing splits a run in three. Once edited, the runs are written as the text reads, a
  run with text typed inside it in parts (§5.1).
- **An edit is kept as what it did** in the CRDT's terms (`EditOp`, private to the crate),
  ids included, which another copy applies to make the same change; this is the op §6.1's
  log takes, written down by `EditOp::to_bytes`. A page keeps the ops of its edits only
  for the library, which writes them to the log when the `PageEdit` they were made through
  is flushed or dropped. What a reader shows differently is pulled with
  `changes_since`, as steps to apply in order, or as everything from nothing when the
  reader is too far behind.
- **An insert lands where the sort puts it.** A new item states its neighbors by
  §5.1.2, so where only the tiebreak orders what follows its left neighbor, it takes
  its turn among those and can show after some of them. And an element waits for
  whatever names it as its right neighbor, so an item inserted before one, where
  another author's items were inserted apart and sort after its left neighbor, lets
  those go first, and the one it was inserted before moves with it. An edit that the
  kept order places with a splice reports the one item; any other reports the node's
  items, or the text, whole.
- **Erasures that meet are written as one run.** Erasing splits a run where the erasure
  starts and ends, so two erasures side by side leave two erased runs, each naming the
  other as its neighbor. A merge writes those as one and refuses a page it would not
  write back as read (§5.1), so once the text is edited every run that follows on from the
  one before it is written as part of it.
- **A merge is §5.1's**, `Page::merge` over the two pages' bytes, read back as a new
  page; nothing merges into a page in place.

### 8.3 Pages opened for writing

`DocumentPage::open` gives a writer its own copy of a page, as a `Page` the handle owns:
the page as the library holds it then, with the unsent edits of writers before it. Sync
never looks at a writer's copy and never merges into it; it works on the library as if
nothing were open.

- **An edit through the handle** changes the copy in place and logs the op, under one lock
  and without a store or network call. The copy's first edit logs the copy in the store it
  starts from, and every edit after it its op, so the log holds the copy as it stands.
  Every op a `PageEdit` kept is logged under one lock and one reading of the clock when it
  is flushed or dropped. A layer's `add_strokes` checks the room for the whole run first,
  so a run the page refuses draws and logs nothing.
- **One writer holds a page.** Opening a page while a writer holds it, or while the
  library's client holds it as a `ClientPage`, fails at once
  (`library::OpenPageError::AlreadyOpen`, and `OpenPageError::AlreadyOpen` for a
  `ClientPage` asked for while a writer holds it),
  with no waiting. Each writer takes the client's hold on its page. The handle is an owned
  guard, released when it is closed or dropped, and its edits take it by `&mut`. Reading a
  page (`DocumentPage::read`) is never held up by a writer: it shows the library's page,
  without the open copy's edits.
- **Closing merges the copy into the page** as the library then holds it, by §5.1's rule
  with the writer's side following wherever the library's has our author, and the result
  is the page's new anchor (§8.1). From then on its edits are the page's unsent edits like
  any other, and a later writer starts from the merged page. The anchor waits to be saved
  (§6.1) like any other, though a crash before it is saved only brings the copy back, to be
  closed again.
- **A copy left unclosed**, its handle dropped or found in the log or a snapshot at
  launch, is treated as closed: before the page is next read, a page is next opened, or a
  sync runs, it is merged as `close` would have merged it. Dropping cannot merge, since a
  merge reads the store, so a dropped handle only lets the document go.
- **A copy whose document was deleted** restores the document (§5.3), as any other edit
  does: one drawn on before a sync saw the delete, by that sync, and one first drawn on
  after it, when it is closed. The second needs what the account last held of the
  document, so a sync keeps that for every document a writer holds while the account lacks
  it, until the writer lets go. A document purged here is not put back: once the purge is
  in the account, or the account is found to lack the document already, its writers'
  copies and its unsent file edits are dropped.
- **A copy that cannot be merged** keeps §8.1's rule: its document gone and not restorable,
  its page gone, or the merge refused, its edits go into a conflict copy, reported by the
  next sync. Signing out of the library drops every copy; a handle's edits fail from then
  on. `sign_out` clears what the library saved, through `StateStore::clear`.
- **The writer is told what changed** by its handle's `changes_since`: its own edits since a
  version of the copy, as a change list, or the whole copy as a reset when the version is
  not one the copy kept, such as one of another page (a binding passes version 0). A
  language binding hands the list over as one buffer with every stroke's points in it
  (`rmapi::views`, which documents the layout), copied across once and read on the other
  side as it is asked for.

## 9. Open questions about the tablet

Adding, erasing and reading ink needs none of these. A new stroke goes at the end of its
layer or between two known neighbors, which is unambiguous. The questions matter when two
devices edit the same page while apart, and then for details, such as which of two
renames of one layer wins. None of them can stop a page from syncing or rendering. Every
replica running this code settles the same page the same way, whatever the rule. What is
open is whether the tablet settles it the same way.

Each item says what is not confirmed on a tablet and what the code does meanwhile.

1. **Whether the tablet merges pages itself.** `PageInfo` has a `mergesCount`. If the
   tablet merges, when it does and whether our merge gives the same bytes on the same
   inputs are not known. Our merge takes the larger of each count and does not count
   itself.
2. **Whether the tablet reads what we write.** No page with a stroke under our own
   author slot has been opened on a tablet or in the desktop app, and no merged page has
   been. Whether the tablet accepts, keeps and later writes around an author slot it did
   not assign is not known. This is the first thing to check before relying on page
   edits.
3. **How a stamp is compared.** We compare a `CrdtId` stamp counter first, then author
   slot (`register_rank` in `rust/src/crdt.rs`). The tablet's rule for a tie is not
   known.
4. **The order of items in one gap.** The tiebreak of §5.1.1 follows rmscene's reading of
   the tablet. It has not been checked on a page two devices drew on apart.
5. **The two tombstone forms.** 0x08 blocks and 0x05 blocks without a value both appear
   (in the page of §2.1, items 15 and 17 against the rest). Whether they differ in
   meaning is not known. We erase in the 0x05 form, which nearly every real erasure uses,
   and never compact. A merge keeps the 0x08 form where the sides differ.
6. **Highlights json.** Whether `.highlights/<page>.json` carries ids, and how the tablet
   merges it, is not known. We do not merge it.
7. **The rectangle in scene info.** The 0x0d block grew with the firmware, and an older
   page has a prefix of this list: fields 1 to 3 (current layer, background visible, root
   document visible, each stamped), 5 (page size, two whole numbers), 6 (a stamped
   rectangle of four fractions), 7 (page size, two fractions), 8 (page size, two
   fractions, stamped) and 9 (a stamped byte, the typed text's width setting). A newer
   page may leave out 5 while having 7 and 8. All are read, written back as they were and
   merged by stamp (§5.1 step 6). What the rectangle of field 6 means is not known. It is
   zero in most pages and close to -1717, -468, 3434, 3433 in others. Another reader
   guesses the part of the page last looked at.
8. **Unknown keys.** Whether the tablet keeps keys it does not know in `.metadata` and
   `.content` is not known. If it does, per-field stamps could be stored there, and §5.3
   could become a CRDT between our own installs.
9. **What the tablet writes when two devices type at one spot.** When text is typed where
   two copies typed at once, so that only the tiebreak orders what is there, which left
   and right neighbors the tablet states for the new characters is not known. §5.1.2's
   rule is ours and states no right neighbor there. To find out, build that page in the
   CRDT, with two authors' runs after one character in the order only the tiebreak gives.
   Put it on the tablet, see how it renders the text, type into the gap there, and read
   back the neighbors of what it wrote.

   Two tablet pages have been read. In the first (2026-10-12) every text item states the
   end marker `0:0` as its right neighbor. Its first item is an erased, empty item,
   `1:17`, and each later item states the character before it as its left neighbor. In
   the second (2026-10-13, item 12) four items state a right neighbor. Each was put
   between two elements one author typed, and the right neighbor it states is one that
   states the same left neighbor it does. Both keep §5.1.2's rule, and neither was typed
   in by two devices.
10. **The widths of typed text off the Paper Pro.** A page typed on today's firmware
    writes the box's width twice: plainly, and again in a tag-5 subblock holding a tag-1
    subblock with an id and the width. New text has the id `0:2`. Changing the width
    setting writes the setting (item 7) with a new id and the width with the id after it,
    for example `1:27` and `1:28`. On a Paper Pro, 1620 wide, narrow is 740 with its left
    edge at -370, medium 936 at -468 and wide 1152 at -576, always 234 from the top.

    The narrow and medium widths on any other model are not known. Pages 1404 wide have
    only been seen 936 wide, from before the setting existed. No page of a Paper Pro Move,
    954 wide, has been read, and none typed on a Paper Pure. We use 740 and 936 on every
    model, never wider than the page less 234 on each side, which makes all three
    settings 486 on a Move.
11. **The order of author rows, runs and styles on a page edited on two tablets.** One
    such page lists its author table, its text runs and its paragraph styles in an order
    that is not by id (§5.1, last paragraph). What order the tablet means for the author
    rows and the styles is not known. Its runs are listed as they read: the page of item
    12, typed on one tablet, lists a code before the letter it was made after, and three
    pages read 2026-11-19, one of them typed on two tablets, list their runs as they read,
    not by id; one lists a word typed backward from its start with
    its last-made letter first. We keep a file's order until its text is edited, and then
    write the runs as they read (§5.1), a run read in parts as parts that each state the
    run's right neighbor, as the tablet's do (item 12). Every real page with typed text
    keeps its runs' order when typed on at its start, middle or end.
12. **How the rest of a formatted word is attached.** An inline format code is a text
    item with no characters and a number: 1 starts bold, 2 ends it, 3 starts italic and 4
    ends it. These were read on a page typed on a tablet (2026-10-13). For " bold" the
    file lists, in this order:

    ```
    item    left    right   value
    1:102   2:101   0:0     " "
    1:104   1:102   1:103   code 1
    1:103   1:102   0:0     "b"
    1:106   1:103   1:105   "old"
    1:105   1:103   0:0     code 2
    1:109   1:105   0:0     " "
    ```

    The tablet makes the first letter, then the code that starts the format between that
    letter and the one before it, then the code that ends it after the letter. The other
    letters go between the first letter and the end code, and what is typed once the
    format is off goes after the end code. "italic" is written the same way.
    `testdata/rm/tablet-formats.rm` has these runs, and the reader shows them in the
    file's order, which the constraints alone fix.

    `TextMut::insert_formatted` writes a word this way: the first letter, the start
    code, the end code and the other letters, with those ids in that order and those
    neighbors. A page typed here as that tablet page was lists the same items in the
    same order with the same neighbors (`rust/src/files/page/tests/formats.rs`): a run
    an erasure splits, and two runs a code was put inside, are each written in parts
    that all state the run's right neighbor, as the tablet's do. No real page states an
    item's own next id as its right neighbor.
    Text put in at the offset of a code goes after the code, as on the tablet after an
    end code.

    `TextMut::insert_format` writes one code at an offset, and a code takes no offset. A
    start code made that way before its first letter is that letter's left neighbor,
    where the tablet gives both the same one, and reads the same. Whether the tablet
    minds that difference is not known.

    Not known either: what the tablet writes when text already typed is made bold, when
    a word is both bold and italic, and when a format is on across a paragraph break. The
    one page read has each format inside one paragraph. We write text with a newline as
    one run between one start code and one end code.
13. **Where the blocks of a page with several layers or typed text go.** The real pages
    read for the block order of §2.1 have one layer and no typed text. For the rest we
    follow rmscene: items grouped by node, and the text between the scene tree and the
    tree nodes. Of the pages read 2026-11-19, one with two layers and one with typed
    text among its strokes are written in that order.
14. **A new page on a model other than the Paper Pro.** The blocks of a blank page were
    read from a Paper Pro's new page. Other models are taken to differ only in the paper
    size.
15. **What the account answers to a bad request.** The tests run against an account in
    memory (`rust/src/fake.rs`). Its 412 for a stale generation, 404 for a blob it lacks
    and 416 for a byte range follow the real account. Its 400 answers are assumed: to a
    malformed root write, to a root write that names a blob it does not hold, and to a
    registration or an ingestion with a field missing.

The private test pages came with the tablet's `.pdf` for each book. That is the book as
the tablet typeset it, without ink, so it cannot settle any of these.

## 10. Tests

- Convergence, as property tests over generated edit histories on two or three replicas.
  Merge is commutative, associative and idempotent at every level
  (`rust/src/files/page/tests/convergence.rs`, `rust/src/files/merge/convergence.rs`,
  `rust/src/library/convergence.rs`).
- Sessions. Three and four installs insert, erase and type on one page over several
  rounds of syncs. Every order of merging their copies resolves, to the same bytes
  (§5.1.2, `rust/src/files/page/tests/sessions.rs`).
- Author slots. Three and four installs, up to three of which prefer one slot, edit stale
  copies of a page and sync through one account over several rounds. Every item the
  account ever held stays the same install's with the same value, every order of the last
  syncs ends with each install holding the account's bytes, and the orders that leave the
  same author table leave the same bytes (§4, `rust/src/library/files/tests/`).
- First layer. Three installs draw and erase on copies of one page that started with no
  layer, merging each other's copies between rounds. Every order of merging the three
  gives the same bytes, with one layer holding every stroke not erased (§8.1,
  `rust/src/library/files/tests/open.rs`).
- One test for each merge rule of §5.1 and §5.2 that had none named for it
  (`rust/src/files/page/tests/rules.rs`, `rust/src/files/merge/tests/rules.rs`).
- The page size, the text width and its setting, read, written and merged by stamp (§5.1
  step 6, `rust/src/files/page/tests/stamped.rs`).
- Round trip. Every page in `testdata/rm/`, and every private page when present, reads
  and writes back byte for byte.
- Stroke order. The resolved order of every private page is compared with that codec's
  (`rust/src/files/page/tests/rmapi_js.rs`, `testdata/README.md`).
