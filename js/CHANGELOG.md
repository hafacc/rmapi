# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [15.0.0] - 2026-12-01

- **Breaking:** Every call now runs the Rust core of the rmapi monorepo,
  compiled to WebAssembly, and the pure TypeScript implementation is gone. The
  module loads on import with a top-level `await`; `rmapi-js/lazy` exports the
  same without loading it, for a service worker, and `init` loads it from
  `rmapi-js/wasm`. Node 22 or later
- **Breaking:** Signing in goes through token classes. `register(code, { deviceDesc, uuid
  })` is `DeviceToken.register(code, { description, deviceId })`, which resolves to a
  `DeviceToken`; keep `token.toString()` and read it back with `DeviceToken.parse(text)`,
  which needs the token's `device-id` and `auth0-userid` claims; `token.account` is the
  `AccountId` the second names. `auth(deviceToken)` is
  `SessionToken.fetch(DeviceToken.parse(deviceToken))`
- **Breaking:** The api is a `Client`. `await remarkable(deviceToken, options)`
  is `new Client(DeviceToken.parse(deviceToken), options)`, which makes no
  request: the first call that needs a session fetches one, and throws that
  fetch's error if it fails. `session(sessionToken, options)` is
  `Client.fromSession(SessionToken.parse(sessionToken), options)`. The
  `RemarkableApi` type is `Client`
- **Breaking:** Items are named by reference classes: `ItemRef`, and
  `DocumentRef`, `FolderRef` and `TemplateRef`, which a listing, a create and
  `checkKind` give and the calls for one kind take. `{ id, hash }` objects are
  `new ItemRef(id, hash)`
- **Breaking:** `listItems()` resolves to a `Listing`, whose `items` hold `{ item, metadata
  }` read from one buffer as each field is asked for, in place of `Entry[]`:
  `entry.visibleName` is `listed.metadata.name`, `entry.parent` is `listed.metadata.parent`,
  `entry.type` is `listed.item.kind`, `entry.pinned` is `listed.metadata.starred`, and an
  entry's tags are `listed.content.tags()` from `listItemsWithContent()`. Items the client
  could not read are in `listing.unreadable()` rather than failing the listing; a `Listing`
  is not iterated itself, so a loop names `items` and the unreadable items cannot be skipped
  unseen. `listItems(true)` is `await client.refresh()` first
- **Breaking:** `.metadata` and `.content` are classes with getters, setters that record
  each edit with its time, and `merge(newer)`, which puts the edits on a newer copy and
  holds that, returning the keys both changed, in place of plain objects; `toJSON()` gives
  the plain object. `getMetadata(ref)` is `metadata(ref)` and `getContent(ref)` is
  `content(ref)`, which resolve to a `ClientMetadata`, or a `ClientDocumentContent`,
  `ClientFolderContent` or `ClientTemplateContent` by the item's kind, each a `Metadata` or
  `.content` class that also holds the client and the item's reference in `item`;
  `template(ref)` resolves to a `ClientTemplate` the same way. `updateDocument(ref, edit)`,
  `updateCollection` and `updateTemplate` are `content(ref)`, its setters, then `push()`,
  which writes the edits, moves `item` on and resolves to the new reference. If the
  account's file changed since the read, `push()` throws a `HashChangedError` and leaves the
  file and `item` as they were, `push("merge")` merges the edits onto the newer file and
  writes that, a push of a file with no edits writes nothing and succeeds, whatever the
  account holds, leaving the file as it was, alone or in a batch, and `pull()` makes that
  merge without a write, throwing only a `NotFoundError`, a merge error or an account error,
  and `intoInner()` gives back the reference and the plain file, with the page's id between
  them for a `ClientPage`, `ClientPageMetadata` or `ClientHighlights`, which
  `putMetadata(ref, metadata)`, `putContent`, `putTemplate`, `putPageData`,
  `putPageMetadata` and `putHighlights` write to a reference given, each failing only when
  the account's copy of that file changed since the read; the file given then holds what was
  written, and one read through the client stays held. `client.batch()` gathers any mix of
  files read through the client, of any items, with `add(file)` and `extend(files)`, which
  throw `OtherClientError` for a file read through another client and `FileTwiceError`, with
  the `id` and `file`, for a second copy of one file or the same file again, as it is added.
  Its `push(onConflict)` writes their edits in one root write, all or none, a new page with
  the `.content` that adds it among them, and its `pull()` pulls them from one read of the
  root. A batch is pushed or pulled once; a later `add`, `extend`, `push` or `pull` of it
  throws a `TypeError`. `client.pushAll(files, onConflict)` and `client.pullAll(files)` do
  the same for a list. A `HashChangedError` names the changed item's reference with the kind
  of the files read, from any of them that knows it. `putManyPageMetadata` and
  `putManyHighlights` throw a `FileTwiceError` naming the page for one file object or one
  page listed twice, and write nothing. A failed push or pull leaves every file and its
  `item` as they were. A push of a `ClientPage` let go while it runs still resolves to the
  new reference. `onConflict` other than `"fail"` or `"merge"` throws a `TypeError` and
  leaves the file as it was. Times are `Date`s
- **Breaking:** Creating documents takes the body's kind: `putPdf(name, bytes, { parent,
  ...options })` is `createDocument(name, { kind: "pdf", body: bytes }, folder, options)`,
  and `putEpub` the same with `"epub"`. A body is a `Uint8Array`, a `Blob`, one with its
  hashes, or a `StoredBody` from `storeBody`. `createDocument` rejects with a
  `BodyReadError` for a body the platform cannot read, and with an `UnavailableError`
  naming its `hash`, which is no `StoreError` and has no `cause`, for a `StoredBody` the
  store no longer holds; `createFolder` and `createTemplate` reject with neither. A library
  sync gives up a document whose body the store lost as a `"noBody"` lost edit.
  A platform's `upload` and `hash` reject with an `UnavailableError` and its `hash` for a
  stored body the store lacks, as `fetchPlatform` does. In the options, `pinned` is `starred`,
  `coverPageNumber: -1` is `cover: "lastVisited"`, `viewBackgroundFilter` is
  `backgroundFilter`, and `zoomMode: "customFit"` with the `customZoom*` keys is `zoom: {
  scale, centerX, centerY, pageWidth, pageHeight, orientation }`. `putFolder(name)` is
  `createFolder(name, to)`, and `uploadPdf`, `uploadEpub` and `uploadFolder` are
  `raw().ingest(name, kind, body)` and `raw().ingestFolder(name)`. `PutOptions` is
  `DocumentOptions`
- **Breaking:** `getPdf(ref)` and `getEpub(ref)` are `body(ref, kind)`, which
  resolves to `{ kind, bytes }` and rejects with a `NoBodyError` for a
  document without that body
- **Breaking:** Moves and deletes are named as on the tablet:
  `move(ref, parent)` is `moveTo(ref, "root" | "trash" | folder)`,
  `delete(ref)` is `trash(ref)`, and `bulkMove`, `bulkDelete` and `bulkPurge`
  are `moveMany`, `trashMany` and `purgeMany`, which resolve to
  `{ done, changed, notFound }`. `restore` and `restoreInto(folder)` take an
  item out of the trash, and `purgeAll(folder)` deletes a folder with
  everything in it
- **Breaking:** Pages are the core's page model, not the parsed blocks of the
  file: `getRmPage(ref, page)` is `accountPage(ref, page)` to read, and
  `page(ref, page)` to edit as a `ClientPage` released with `using`, which
  pushes and pulls as a `.content` read through the client does;
  `getRmPages(ref)` is `allPages(ref)`; `putRmPage` and `putRmPages` are
  `putPage` and `putManyPages`. A page has `layers()` with their strokes and
  highlights, `text()`, `changesSince`, edits through `edit()` (`editAs(install)`
  on a `Page` of its own) and `toBytes()`, and `merge(other)` merges another
  copy of the page in, leaving the page as it was if that fails. The raw v6
  blocks (`RmScene`, `crdtKey`) are gone; `rmBrushes` and `rmColors` are
  `Pen` and `Color`. A page's `textWidth` and the text editor's `setWidth` take a code named
  by `TextWidth`, as `ParagraphStyle` names a paragraph's, and a page keeps a
  code it does not know, laying the text out as `TextWidth.Wide` does
- **Breaking:** `getHighlights`, `getHighlightPages`, `putHighlights` and
  `putHighlightPages` are `highlights`, `allHighlights`, `putHighlights` and
  `putManyHighlights`; the page metadata, page data, template and archive
  calls are renamed the same way (`pageMetadata`, `pageData`, `template`,
  `documentArchive`, `createDocumentFromArchive`). A page's highlights, its
  layer names and a document's `.pagedata` are the classes `PageHighlights`,
  `PageMetadata` and `PageData`, whose setters (`addHighlight`,
  `removeHighlight`, `setHighlights`, `setLayer`, `setLayers`, `setTemplate`,
  `setTemplates`) record each edit as `.metadata`'s do, and whose `merge`
  keeps both sides' edits, so highlights made on two devices both stay;
  `create`, `parse` and `toBytes` make, read and write them. `setTemplate`
  sets a page's name or adds the page after the last, and throws a
  `RangeError` for an index further on. `PageData.create`,
  `PageMetadata.create` and `PageHighlights.create` hold their contents as
  edits of a document or page without the file, so a put writes them onto
  one that lacks it, and throws a `HashChangedError` only when the account
  has it. `highlights`,
  `pageMetadata` and `pageData` resolve to a `ClientHighlights`,
  `ClientPageMetadata` or `ClientPageData`, one of those classes held with
  the client to push back, a file the item lacks reading as an empty one;
  `allHighlights` and `allPageMetadata` resolve to a map of them by page id,
  and `putHighlights`, `putPageMetadata` and `putPageData` take the classes
- **Breaking:** `listen()` is `notifications()`, read with `for await` and
  closed with `await using`. It yields `{ kind: "synced", event }`, a
  `SyncEvent` whose keys are camel case (`attributes.sourceDeviceId`,
  `messageId`) and whose `isFrom(deviceId)` says whether a device sent it, and
  `{ kind: "reconnected" }` when the socket the account hung up on opens again
  and announcements may have been missed
- **Breaking:** The cache is under `raw()`: `dumpCache()` is
  `raw().dumpCache()`, the `cache` option is `raw().loadCache(dump)`,
  `clearCache()` is `raw().clearCache()`, and `maxCacheSize` is
  `maxCacheChars`; `maxCachedBytes` is gone. The low-level `raw` api is a
  `RawClient` of the root, the indexes and the blobs: `getRootHash()` is
  `root()`, `putRootHash` is `putRoot`, `getEntries` is `rootIndex` or
  `itemIndex`, which resolve to a `RootIndex` or an `ItemIndex`, `putEntries`
  is `stageRootIndex` or `stageItemIndex` then `upload`, `putFile` is
  `stageFile` (or `stageText`, `stagePageMetadata`, `stagePageHighlights`)
  then `upload`, and `getHash` is
  `blob`. An index keeps the lines it cannot read as an item or a file, in
  `other()`, and writes them back, so an index read and staged again loses
  nothing. A file of an index is `{ id, name, hash, size }`, with `name` a
  `FileName`, and a root entry is `{ id, hash, subfiles, size }`
- **Breaking:** Failures are one class per way of failing under `RmapiError`,
  each with `transient`: `GenerationError` is `GenerationConflictError`,
  `HashNotFoundError` is `HashChangedError` (with the item's `current`
  reference), `RegisterError` and `AuthError` are `ResponseError` and
  `UnauthorizedError`, and a validation failure is a `ValidationError`
- An offline library, `Library.load(client)`, which shares the client, keeps a copy of the
  account that edits at once without a network — renames, moves, the trash, folders, tags,
  pages added, moved and deleted, and strokes, highlights, layers and typed text drawn on
  pages opened with `open(model)` — and merges with the account on `sync`. It saves to the
  platform's `StateStore` (`IndexedDbState` in a browser, `MemoryState` elsewhere), and
  loads a saved library offline. `IndexedDbStore.open(device.account)` and
  `IndexedDbState.open(device.account)` keep blobs and saved state in databases of the
  account's, so another account signed in on the same browser sees none of it, and
  `signOut()` deletes them. After `signOut()`, the client forgets its session and device
  token, so every call through it, a file read through it or a batch throws an
  `UnauthorizedError` and sends nothing, though a push of files with no edits still
  succeeds, and an open `notifications()` stream ends with that error. `signOut()` ends any
  `changes()` loop waiting on the library. A library loaded with a client of another device,
  as after signing in again, starts empty in place of the old sign-in's saved state, whose
  unsent edits cannot be sent from the new one, and keeps the blobs. A document's
  `lastOpenedIndex` is the place in the page order of the page the reader was last on, and
  an item's `accountContent()` is its `.content` as the account last listed it
- A document's and a folder's `tags`, and a `DocumentPage`'s `tags()`, are
  its tags with the edits not yet sent, at once after each edit, and
  `accountTags` are its tags as the account last listed them
- An edited or merged page is written as a tablet writes it: its blocks in
  the order their ids were made, whichever device made them, and its typed
  text in reading order, split as a tablet splits it, so text typed here as on
  a tablet gives the same file
- An item a sync cannot read, for a file that is missing, lost or does not
  parse, is still shown, with `unreadable` set: as it was last read, or, if
  it was never read, with the name, folder, star and files its `.metadata`
  and file list give. Its edits wait, and each sync reads it again until it
  reads
- `rmapi-js/testing`, in node and bun only, has `FakeCloud`, the Rust
  core's in-memory account, to test an app without an account: give a client
  its `fetch` and `connect` and the hosts from `testHosts()`. It refuses what
  the account refuses, seeds items with `seeding()`, fails on request through
  switches such as `setOffline`, `stealRaces` and `serverErrors`, and reads
  back what a client left with `items()`, `file()` and `isWhole()`. It is a
  WebAssembly module of its own, which only `rmapi-js/testing` loads, so the
  module `rmapi-js` loads holds none of it
- A page's `contentBounds` is the smallest rectangle holding its strokes,
  hidden layers' too, each grown by half its greatest width, its highlights and
  its typed text, whose height is counted at a wide character per letter
  rather than laid out, so it may be taller than the tablet draws it, never
  much shorter; its `maxY` is the height to give `PageSize.scrolled` for a
  page scrolled past its screen
- A library holds the account's templates as `LibraryTemplate` items, from
  `library.template(id)`, `entries()` and a place's `children()`, renamed,
  moved, starred, trashed, restored and purged like documents and folders.
  `definition()` reads its `.template` as a `Template` with the edits not
  yet sent, offline once a sync has stored it, and
  `putDefinition(definition)` queues the edits made with its setters, which
  a sync merges with the account's copy field by field, the later change of
  a field winning; an edit that loses to a later one the library already has
  is not queued, and the next sync's `overwritten` lists the fields both
  changed. A template's name and its definition's name are kept the same: a
  rename names the definition, a definition put with a new name renames the
  template, and the client's `rename` and `putTemplate` do the same.
  `definition()` of a template the account lists no `.template` for throws
  `NoDefinitionError`. `createTemplate(definition)` on the root, the trash
  or a folder makes one offline, named as the definition names itself. A
  template has no tags, so only a document and a folder have `tags`,
  `addTag` and `removeTag`. A conflict's `file` says which file it is:
  `"content"`, `"page"` or `"template"`
- `client.createTemplate(template, to)` makes a template from a definition,
  named as the definition names itself, and resolves to its `TemplateRef`
- A count, index or time a call hands the core is checked first: one that is
  not a number, or not a `Date`, throws a `TypeError`, and one out of range,
  not an integer, `NaN`, an invalid date or a date before 1970 throws a
  `RangeError`, rather than being wrapped or clamped. This covers the
  setters of the files and the page editor's text offsets, the counts in
  `ClientOptions`, `PlatformOptions` and `DocumentOptions`, `parse`'s read
  time, `blocks.authorId` and `syncUntilSent`'s timeout, which is
  `Infinity` for no limit, as `requestTimeoutMs` is
- `client.adopt(ref, page, content)` takes `content` without copying it, and
  one that throws leaves `content` as it was; an editor from
  `content.editAs` then throws a `TypeError`, as `content` does,
  and `page.clone()` copies a `Page`
- A library document's async `setLastOpenedIndex(index)` sets the page the
  reader was last on by its index, even past the pages it lists so far, such as
  a PDF the tablet has not opened yet; an epub without a pdf or `cPages` that
  lists too few page ids first gets ids up to that page, keeping those it
  lists, since the tablet ignores a last-opened page past an epub's ids
- `deviceScreens`, `DeviceModel` and `DeviceScreen` are unchanged
- `Template.layout(size)` works a template out for a page of a `PageSize`,
  `new PageSize(width, height)` for the screen as the page stands and
  `.scrolled(pageHeight)` for a page grown taller, each throwing a
  `RangeError` for a size no page could have, into the shapes and text it
  draws, in the page's pixels, with colors as
  `#rrggbbaa` and a shape's `dash` pattern; text widths are the tablet's own,
  and IBM Plex Sans is a free font near the tablet's to draw the text in. The
  template's sizes are the upright screen's and its repeats fill the whole
  page, so a template on a page scrolled taller than the screen lines up as on
  the tablet. For a page of a landscape notebook pass `Page.paperSize`
  swapped: the drawing is the upright one moved to the middle of the wider
  page, as the tablet draws it. A template that cannot be laid out, holds a
  value too large to draw, or takes far more work than any paper does throws
  a `LayoutError`
- `pageTemplate(name)` reads the template name a page holds as one of the
  tablet's papers, an account template, or `{ type: "onTablet", name }` for any
  other name, a template only the tablet has, such as `P Grid`, and `Template.builtIn(paper)` is
  rmapi's own version of every one of the tablet's papers, upright and
  landscape (`LS ...`), drawn as the tablet draws them
- A document's `.content` reads its page list with `pageList()`, which gives
  each page's template name, ordering key and scroll position, and the older
  keys `pages()`, `redirectionPageMap()`, `dummyDocument`, `transform()` and
  `keyboardMetadata()`
- `tagList()` on a document's or folder's `.content` gives each tag with when
  it was added, and `Metadata.create(name, parent, kind)` makes the
  `.metadata` of a new item
- `parseFileName(item, name)` reads which of an item's files a name in its
  index is, and `fileNameText(item, file)` writes it back. `itemFileName(item,
  type)`, `pageFileName(item, page)`, `pageMetadataFileName(item, page)` and
  `highlightsFileName(item, page)` build each name from ids, such as
  `<item>/<page>.rm`, without the WebAssembly module loaded, and throw a
  `TypeError` for an id that is not a lower-case uuid
- `fromJSON(value)` on `Metadata`, `DocumentContent`, `FolderContent`,
  `TemplateContent`, `Template`, `PageMetadata` and `PageHighlights` reads a
  file from what its `toJSON()` gave, as `parse` reads its bytes; it takes any
  value and throws a `TypeError` for one that is not an object
- `penTool(pen)` names the tool a pen code draws as, `pointSize(encoding)` the
  bytes in a point, `stroke.points()` gives a stroke's points as
  `StrokePoint`s in the same units whichever way the page stores them,
  `storedPoints()` and `pointBytes()` give them as the page stores them,
  `FIRST_LAYER_NAME` is the tablet's name for a first layer, and
  `papers()` lists every paper `Template.builtIn` takes
- `DeviceToken.deviceId`, `"desktop-linux"` as a device description,
  `isId`, `isFileHash` and `mintId` for ids, `bodyMime(kind)`, and the
  defaults `AUTH_HOST`, `RAW_HOST`, `UPLOAD_HOST`, `CONNECT_CODE_LENGTH` and
  `DEFAULT_ARCHIVE_MAX_BYTES`
- Failures say more: `ContentEditError`, `ArchiveError`, `TokenError`,
  `LoadError`, `ReadError`, `EditError`, `LayerError`, `TextError` and
  `MergeError` have a `reason`, `ValidationError` a `kind`,
  `GenerationConflictError` the generation `sent`, `UnansweredError` the
  counts `asked` and `answered`, and `ConnectCodeError` the length `found`.
  A library throws `WrongContentError`, `OtherDocumentError` and `CopyError`
  for a document or a copy that does not fit the call, an archive whose
  destination is not a folder throws `ParentNotAFolderError`, and a
  `FileConflict` of a local copy that cannot be read says how in `copy`. A
  `FileConflict` of a page that could not be merged or does not resolve
  holds the `MergeError` or `ResolveError` in `error`, and one of a
  `.content` says why in `content` (`"authors"`, `"kinds"` or
  `"unreadable"`), with the `AuthorError` in `error` for `"authors"`.
  `moveAfter` with a page of another document throws `OtherDocumentError`
- Page failures carry what they name: a `ReadError` its `header`, `version`,
  `count` and `remaining`, a `LayerError` its `slot`, a `TextError` its
  `start`, `end`, `endOfText` and `offset`, and a `MergeError` its `side`,
  `sequence`, `item` and `part`. The `AuthorError`, `ReadError` or
  `ResolveError` inside an `EditError`, `LayerError`, `TextError` or
  `MergeError` is its `error` and its `cause`. A damaged page's `damage` is
  the `ResolveError` that says which sequence, item, neighbor or node it
  stopped at, and every `reason` is typed as the strings it can be
- `blocks.BlocksPage` reads every block of a version 6 page as plain objects,
  with ids' counters as `bigint`s and bytes as `Uint8Array`s, and `toBytes()`
  writes them back byte for byte. `resolve()` gives the `blocks.Scene` they
  show, and `sequence(node)` a node's items in order; both throw a
  `ResolveError` for blocks that give no order. A page's `toBlocks()` gives
  its blocks and `Page.fromBlocks` makes an editable page of them.
  `blocks.authorId` and `blocks.authorInstall` make and read an author table
  row
- A version 3 or 5 page's `legacy()` gives its layers of strokes as the file
  has them, as a `LegacyPage` whose `toBytes()` writes it back; `new
  LegacyPage(version, layers)` makes one
- `MAX_NESTING`, `MAX_BLOCKS` and `MAX_TEXT_CHARS` are how deep a page may
  nest, how many blocks it may hold, and how many characters of typed text it
  may show
- `RawClient` also hashes and sends bodies (`hashBody`, `sendBody`), finds the
  files the account lacks (`missing`), uploads many staged blobs at once
  (`uploadMany`), and is made on its own with `new RawClient(device)` or
  `RawClient.fromSession(session)`, with `setSession` and `deviceId` as on a
  client. `client.rootIndex()` gives the account's root index
- `Content.parse(bytes, kind)` reads a `.content` as the class the item's
  kind picks. A document's `.content` and a `.template` read a field left out
  or null as a new one has it, so `removeExtra` sets such a key back to that,
  and read a whole number written with a fraction, such as `1.0`. A
  `.content` without `fileType` reads as a notebook on its own, and, read
  through a client or a library, as the kind of the body the item lists
- `Orientation`, `Zoom`, and the new `TextAlignment` and `BackgroundFilter`
  types take values the core has no name for, as the file spells them, which
  a file read with one keeps and writes back
- A library's `changesSince` gives the `version` it reaches, `changes(signal,
  since)` follows on from a version read earlier, `status()` says whether a
  sync is `running` and whether its last failure is `transient`, an
  `OpenPage` names its `page`, and `purgeAll()` deletes any item, a folder
  with everything in it. `purgeAll` and `purgeTrash` resolve to the ids they
  deleted. `client.purgeTrashItems(ids)` deletes exactly those items, each in
  the trash, in one root write, and `library.trash().purgeItems(ids)` queues
  them together; both throw, deleting nothing, a `NotInTrashError`, or a
  `NotFoundError` or `NotHeldError`, for an id not in the trash
- Until a put of a file settles (`putMetadata`, `putContent`, `putTemplate`, `putPageData`,
  `putPageMetadata`, `putHighlights`, `putDefinition`, a file's `push`, `pull` and
  `setPageCount`, and a batch, `pushAll` or `pullAll` with it), a setter of that file or
  another put of it throws a `PutRunningError`
- A library file conflict whose local copy cannot be read carries the
  `CopyError` in `error`, with the copy's `hash`; a page or definition copy
  the store lost is a `CopyError` with `reason: "unavailable"` and its `hash`
- `BlocksPage.header` and `trailing` give a new array each read, so changing
  one does not change what `toBytes` writes
- A document's `.content` gives a document without `cPages` page ids with
  `setPages(ids)`, as the reMarkable Mac app does: the `pages` list,
  `redirectionPageMap` as `0..n`, and `pageCount` and `originalPageCount` as
  `n`. A document's `.content` read through the client has
  `setPageCount(count)`, which sets an epub's ids to a count, keeping the ids
  it lists, for a reader that laid the book out itself, and throws a
  `ContentEditError` with `reason: "hasPdf"` for a document with a pdf, then
  `push()` writes it; a library document has
  `setPages(ids)` and `setPageCount(count)`, and a sync keeps the ids another
  device gave the account's copy
- Page edits (`addPage`, `movePage`, `deletePage` and a library page's
  `addPageAfter`, `moveTo`, `moveAfter` and `delete`) work on a document
  that has only the older `pages` list: a page added maps to no page
  (`undefined`) in `redirectionPageMap`, a page moved or deleted takes its
  entry with it, and
  `pageCount` keeps counting the pages. A document with neither list
  throws `ContentEditError` with `reason: "noPageList"` until it is given ids
- A document's `.content` sets every key it reads: `setFileType`,
  `setBookInfo`, `setExtraMetadata`, `setTags`, `setPageTags`,
  `setFormatVersion`, `setLastOpenedPage`, `setRawPageCount`,
  `setOriginalPageCount`, `setRawPages`, `setRedirectionPageMap`,
  `setSizeInBytes`, `setDummyDocument`, `setTransform`,
  `setKeyboardMetadata` and `setPageList`, each taking what its getter gives.
  A folder's `.content` has `setTags`, and a `Template` `setFormatVersion`.
  The docs of each that can leave the file at odds with itself say what can
  break and which call to use instead
- `setExtra(key, value)` and `removeExtra(key)` on every file set or clear
  the field of a key the core reads, and any other key in `extra`; they throw
  a `ValidationError`, leaving the file as it was, for a value of the wrong
  type or a key the file must have
- A library page shows what a reader draws: `page.highlights()` gives its
  highlights with the color, place and rectangles of each and whether it came
  from the page or the document's `.highlights` file, `page.template()` the
  template it is drawn over, which `library.templateDrawing(template, size)`
  lays out, an account template as its definition, throwing a `NotHeldError`
  for one the library does not hold and an `OnTabletError` for a template only
  the tablet has, and `page.inkFile` the file of its strokes. A page's `frame(orientation, over)` is a
  `PageTransform` that carries its points onto a notebook page or a PDF page
  as a reader shows it, `size(orientation)` the `PageSize` to lay its
  template out on, and `screen` and `formatVersion` the screen it was drawn
  for and its file's version. `transform.highlightRect(rectangle)` takes the
  same `Rectangle` a `PageHighlight`'s `rectangles` are. `page.geometry()` gives
  these as a `PageGeometry`, and `PageGeometry.blank(model)` gives them for a
  page with no `.rm` file. `displayRgb(color)` is the color a screen shows
  for a color code, and `isEraser(tool)` and `isHighlighter(tool)` say what a
  tool draws
- A PDF or EPUB whose `.content` lists no page ids shows one page per page of
  its file, each with no `id`, its `index` and its `sourcePage`; a page
  without an id has no strokes to read and throws `NoPageIdsError` when
  opened. A
  library document's `pageCount` counts its pages, `needsPageIds` says
  whether it is an EPUB the tablet never laid out, as
  `DocumentContent.needsPageIds(bodies)` does for a `.content`, and
  `givePageIds(count)` gives one ids by count. `bodies` lists a document's
  kinds of body, `"epub"` first and then `"pdf"`. `archive()` packs a library
  document as the tablet's archive file, as a `Uint8Array`, and
  `archiveStream()` as a `ReadableStream` that fetches and zips a file at a
  time
- A library item's `file(name)` finds one of its files, `storeFiles()` keeps
  every one of them in the store, and `descendants()` lists everything under
  a folder; a file's `isStored()` and `store()` say whether it is kept and
  keep it, and its `bodyKind` names the body it is. `library.trash().all()`
  lists everything in the trash, nested items too
- `Library.erase(platform)` deletes a library's saved state and blobs without
  loading it, for one that will not load, and a `LoadError` for saved state
  that cannot be read has `startFresh()`, which clears the saved state,
  dropping its unsent edits, and loads an empty library that keeps the blobs
- A sync's `fetching` progress names the item just read in `last`
- A sync's `sending` progress counts bytes as well as files, in `sentBytes`
  and `totalBytes`
- `storeBody` on a `Client` and a `Document`, `store` on an `EntryFile`, and
  `raw().download` take `{ onProgress, signal }`: `onProgress` hears
  `{ received, size }` as a pdf or epub arrives, and once at its whole size for
  any other file or one the store holds, and `signal` stops the download where
  it is, storing nothing, rejecting with its reason. A platform's `download`
  takes a callback for the bytes that have arrived and an `AbortSignal`, which
  `fetchPlatform` streams the body to and passes to `fetch`
- `pageTemplateName(template)` writes a page template back as the name a
  page holds
- A document's `.content` reads `cover`, `zoom`, `backgroundFilter`,
  `lineHeight` and `textScale` as typed values, `undefined` where the file
  leaves them unset
- Library calls throw the errors of their own call, named by the types
  `ContentError`, `PageError`, `OpenPageError`, `DefinitionError`,
  `DrawingError` and `ExportError`. A push that names one item two ways, in
  its `.metadata` and its `.template`, throws `TwoNamesError` with the `id`
- `ContentEditError` has the reasons `"hasPageList"`, `"duplicatePage"`, with
  the id in `page`, `"notEpub"` and `"hasPdf"`

## [14.4.3] - 2026-11-27

### Changed

- Generate document archives using DEFLATE compression, omit unnecessary
  directory entries and set Unix file permissions to 0644.

## [14.4.2] - 2026-11-15

### Fixed

- Read pen codes as number, so strokes from newer pens can be read.
  `RmBrushCode` is now `number` and `rmBrushes` may return undefined for an
  unknown pen.

## [14.4.1] - 2026-11-15

### Fixed

- Read color codes as number, so newer colors can be read. `RmColorCode` is now
  `number` and `rmColors` may return undefined for an unmapped or unknown
  color.

## [14.4.0] - 2026-09-27

### Fixed

- `getContent` no longer throws on documents with `null` `tags`, `pageTags` or
  `redirectionPageMap`

## [14.3.0] - 2026-09-16

### Added

- `register` and `auth` throw `RegisterError` and `AuthError`, which carry the
  server's reply in `body`

## [14.2.0] - 2026-08-23

### Added

- `purge`, `bulkPurge`, and `purgeTrash` to permanantly remove things

## [14.1.0] - 2026-08-22

### Added

- `deviceId` is now stored with the api
- `listen` yields sync notifications as they arrive

### Changed

- `session` now throws when the token isn't a reMarkable jwt
- deprecated the `uploadHost` option as rawHost is now the same

## [14.0.0] - 2026-08-17

### Changed

- `rmColors` now names the full palette
- `decodeBrush` is now the `rmBrushes` map
- a stroke's pen and color are now `RmBrushCode` and `RmColorCode`

## [13.0.0] - 2026-08-12

### Added

- page text highlights
- document template sidecar
- page data templates
- page metadata
- rm pages for v3/5/6
- binary cache support

### Changed

- `ItemType` is now `EntryType`, and `DocumentType` and `TemplateType` are now
  `DocumentEntry` and `TemplateEntry` to be more consistent
- raw `put` methods now return a `PendingEntry` instead of a tuple, scope it with `await
  using` rather than awaiting the second element
- `listIds` is now `listRefs`
- `getEntries` takes the bare id, like `putEntries`
- `putDocumentArchive` always mints a fresh id
- the cache now holds bytes instead of text
- `getPagedata` returns `undefined` when a document has no `.pagedata`
- edits now match an entry on both id and hash, and throw when the hash is stale.
- version 6 pages now round-trip byte for byte
- an `.rm` block whose length runs past the end of the file no longer throws
- an `.rm` block with bytes the reader skips inside a subblock is kept verbatim

### Removed

- `raw.putText`, encode the text and call `putFile`
- `parseRmScene`, `ROOT_ID`, and `END_MARKER`
- a `TreeNodeBlock`'s four anchor fields are now one optional `anchor`

## [12.0.3] - 2026-08-12

### Changed

- `crc-32` is now imported with a file extension
- the `Uint8Array` base64 and hex methods are now polyfilled

## [12.0.2] - 2026-08-10

### Changed

- legacy boolean metadata fields now accept `null`, which previously made `getMetadata`
  throw.

## [12.0.1] - 2026-08-09

### Changed

- `lastModified` is now optional in metadata
- `labels` and `supportedScreens` are now optional in template content

## [12.0.0] - 2026-08-02

## [11.2.0] - 2026-08-02

## [11.1.2] - 2026-07-18

## [11.1.1] - 2026-07-18

## [11.1.0] - 2026-07-18

### Added

- document and expose custom zoom options for `putPdf`

## [11.0.0] - 2026-07-05

### Changed

- the package is now published as unbundled ESM behind an `exports` map. the legacy `types`,
  `main`, and `module` fields are gone.
- minimum node version is now 22.

## [10.2.0] - 2026-07-05

### Added

- entries returned by `listItems` now include `createdTime`.

### Changed

- `putEntries` now takes `readonly RawEntry[]`.
- `pruneCache` now clears properly.
- `constants` is now optional in template content.
- a subtle race condition with rootHash and schemaVersion.

### Removed

- the `syncHost` option, which was unused.

## [10.1.1] - 2026-06-16

### Changed

- `sizeInBytes` is now optional in document content, since the reMarkable cloud omits it for
  some documents, which previously made `getContent` (and therefore `listItems`) throw.

## [10.1.0] - 2026-06-12

### Changed

- the high-level api now always writes the root index as schema 4, since reMarkable rejects
  newly written schema 3 root indexes with a 400 "Software must be updated" error.

## [10.0.0] - 2026-05-18

### Changed

- methods now take an id or filename that's necessary for rm header validation, this is a
  breaking change, but also one that is broken already.

## [9.0.0] - 2025-12-07

### Added

- support for schema 4!!

## [8.5.0] - 2025-11-01

### Added

- new `auth` helper to exchange device tokens for session tokens
- `session` synchronous factory for constructing clients from cached session tokens

## [8.4.0] - 2025-08-17

### Changed

- add `raw.uploadFile` that uses the rm extension api to upload epubs and pdfs
- made `listItems` tolerant of missing `contents`
- due to switching back to the simple api, there's a small breaking change,
  here parent is no longer accepted with the upload api. I chose to break the
  api rather than silently ignore. If this does break, switch to the `put` api
  as its just more powerful, and you were still on version 3.

## [8.3.0] - 2025-06-01

### Changed

- `formatVersion` is now optional on documents and templates

## [8.2.0] - 2025-05-04

### Added

- Convenience high level apis for `pinned`, `updateDocument`, `updateCollection`, and
  `updateTemplate`.

## [8.1.1] - 2025-05-01

### Changed

- Updated margin fields to be optional

## [8.1.0] - 2025-02-11

### Added

- Support for template files. Thanks @developit!

### Changed

- Errors related to invalid content files will have more detail for the union
  type.

## [8.0.1] - 2025-02-02

### Added

- `main` entry in `package.json` which may help with resolution in node

## [8.0.0] - 2025-01-17

### Modified

- all of the high level api methods are now backed by the low level api methods,
  this now means that they can throw GenerationErrors

## [7.0.0] - 2025-01-09

### Added

- `.raw` namespaced apis for low level access to the remarkable file structure
- new high level apis that wrap these and expose them

### Removed

- the `verify` option as it violated typescript purity, instead users who want
  to bypass verification should either use a lower level api that doesn't verify,
  or use an `Unchecked` method if such a method exists.

### Modified

- changed `UploadEntry` to `SimpleEntry` and changed `docID` in it to just `id`
  to be more consistent with the rest of the api.
- changed `listFiles` to `listItems` to be semantically consistent.

## [6.0.0] - 2024-09-22

### Added

- new high level apis for renaming and moving entries

### Removed

- old broken apis that allowed more fine grained access

## [4.0.0] - 2024-04-03

### Added

- `verify` option to some calls to disable verifying that requests follow the
  expected format. Note that disabling verification will break typescripts
  guarantees, and so it's only recommend if you know what you're doing.

### Modified

- `lastModified` is now optional. This might break some code that replied on it
  to be present.

## [3.1.0] - 2023-12-05

### Added

- `createdTime` to `DocumentType` metadata, and permissive parsing of metadata
  going forward.

## [3.0.0] - 2023-01-03

### Added

- The ability to call `getEntries` without a hash to implicitely fetch the root
  hash.
- `getJson` and `putJson` methods that use stable hashing.

### Changed

- Caching behavior: You can no longer customize the caching behavior with a
  custom `CacheLike` object, but instead specify the maximum size of objects to
  cache. This both cleans up the caching code, and makes it easier to remove
  most redundant calls from higher level interfaces.
- Changed `FetchLike` interfaces to be promises instead of awaitable.

### Removed

- Removed deprecated versions of `create` and `move`.

## [2.3.0] - 2022-12-31

### Added

- the root hash is now cached, with the default option of using the cached
  value instead of making a request for it.

## [2.2.0] - 2022-12-30

### Added

- `create` and `move` apis added for a simple high level interface for adding
  and moving documents.

## [2.1.0] - 2022-12-30

### Added

- `putMetadata` created for adding metadata and to parallel `getMetadata`. It's
  just a thin wrapper around `putText`.
- `putCollection` add to simplify folder creation.

## [2.0.0] - 2022-12-26

### Added

- New default URLs to work with the new api.
- `syncComplete` was readded and working.
- `putPdf` added for uploading pdfs.
- `uploadPdf` and `uploadEpub` added to expose a different upload api.

## [1.1.0] - 2022-10-07

### Removed

- `syncComplete` api was removed as it seems to be no longer supported by
  reMarkable, in favor of auto syncing.

## [1.0.0] - 2022-08-07

### Added

- Initial release

[unreleased]: https://github.com/hafacc/rmapi/compare/rmapi-js-v15.0.0...HEAD
[15.0.0]: https://github.com/hafacc/rmapi/compare/rmapi-js-v14.4.0...rmapi-js-v15.0.0
[14.4.0]: https://github.com/erikbrinkman/rmapi-js/compare/v14.3.0...v14.4.0
[14.3.0]: https://github.com/erikbrinkman/rmapi-js/compare/v14.2.0...v14.3.0
[14.2.0]: https://github.com/erikbrinkman/rmapi-js/compare/v14.1.0...v14.2.0
[14.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v14.0.0...v14.1.0
[14.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v13.0.0...v14.0.0
[13.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v12.0.3...v13.0.0
[12.0.3]: https://github.com/erikbrinkman/rmapi-js/compare/v12.0.2...v12.0.3
[12.0.2]: https://github.com/erikbrinkman/rmapi-js/compare/v12.0.1...v12.0.2
[12.0.1]: https://github.com/erikbrinkman/rmapi-js/compare/v12.0.0...v12.0.1
[12.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v11.2.0...v12.0.0
[11.2.0]: https://github.com/erikbrinkman/rmapi-js/compare/v11.1.2...v11.2.0
[11.1.2]: https://github.com/erikbrinkman/rmapi-js/compare/v11.1.1...v11.1.2
[11.1.1]: https://github.com/erikbrinkman/rmapi-js/compare/v11.1.0...v11.1.1
[11.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v11.0.0...v11.1.0
[11.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v10.2.0...v11.0.0
[10.2.0]: https://github.com/erikbrinkman/rmapi-js/compare/v10.1.1...v10.2.0
[10.1.1]: https://github.com/erikbrinkman/rmapi-js/compare/v10.1.0...v10.1.1
[10.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v10.0.0...v10.1.0
[10.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v9.0.0...v10.0.0
[9.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v8.5.0...v9.0.0
[8.5.0]: https://github.com/erikbrinkman/rmapi-js/compare/v8.4.0...v8.5.0
[8.4.0]: https://github.com/erikbrinkman/rmapi-js/compare/v8.3.0...v8.4.0
[8.3.0]: https://github.com/erikbrinkman/rmapi-js/compare/v8.2.0...v8.3.0
[8.2.0]: https://github.com/erikbrinkman/rmapi-js/compare/v8.1.1...v8.2.0
[8.1.1]: https://github.com/erikbrinkman/rmapi-js/compare/v8.1.0...v8.1.1
[8.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v8.0.1...v8.1.0
[8.0.1]: https://github.com/erikbrinkman/rmapi-js/compare/v8.0.0...v8.0.1
[8.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v7.0.0...v8.0.0
[7.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v6.0.0...v7.0.0
[6.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v4.0.0...v6.0.0
[4.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v3.1.0...v4.0.0
[3.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v3.0.0...v3.1.0
[3.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v2.3.0...v3.0.0
[2.3.0]: https://github.com/erikbrinkman/rmapi-js/compare/v2.2.0...v2.3.0
[2.2.0]: https://github.com/erikbrinkman/rmapi-js/compare/v2.1.0...v2.2.0
[2.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v2.0.0...v2.1.0
[2.0.0]: https://github.com/erikbrinkman/rmapi-js/compare/v1.1.0...v2.0.0
[1.1.0]: https://github.com/erikbrinkman/rmapi-js/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/erikbrinkman/rmapi-js/releases/tag/v1.0.0
