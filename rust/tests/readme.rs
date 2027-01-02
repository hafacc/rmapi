//! the `rust` blocks of this crate's README and the repo's, each copied into a function here
//! and compiled

#![cfg(all(feature = "native", feature = "library"))]
#![expect(
    dead_code,
    reason = "the examples need a real account, so they are compiled and never run"
)]
#![expect(clippy::print_stdout, reason = "the README's examples print")]

use rmapi::ClientFiles as _;
use rmapi::files::page::{At, DeviceModel, EncodedStroke};
use rmapi::files::{FileName, PagePosition};
use rmapi::platform::native::{NativeOptions, NativePlatform};
use rmapi::{
    Client, ClientOptions, ConnectCode, DeviceToken, DocumentRef, OnConflict, PageId,
    RegisterOptions,
};
use std::error::Error;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

#[rustfmt::skip]
fn http_client() -> Outcome<NativeOptions> {
    let client = NativeOptions::client_builder()
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    let options = NativeOptions { client, ..NativeOptions::default() };
    Ok(options)
}

#[rustfmt::skip]
async fn signing_in() -> Outcome<Client<NativePlatform>> {
    // the name makes a later sign-in on this machine register as the same device
    let options = ClientOptions { name: "my-app".into(), ..ClientOptions::default() };
    let code = ConnectCode::parse("abcdefgh")?;
    let registration = RegisterOptions::default();
    let device = DeviceToken::register(&NativePlatform::default(), code, &options, &registration).await?;
    let platform = NativePlatform::in_directory("rmapi", device.account(), NativeOptions::default());
    let api = Client::new(platform, &device, &options);
    Ok(api)
}

#[rustfmt::skip]
async fn library(api: Client<NativePlatform>, stroke: EncodedStroke<'_>) -> Outcome {
    use rmapi::library::{Entry, Handles as _, Library, LibraryOptions, Place as _, SyncOptions};

    let library = Library::load(api, &LibraryOptions::default()).await?;
    library.sync(&SyncOptions::default()).await?;

    for entry in library.root().children() {
        match entry {
            Entry::Folder(folder) => println!("{}/", folder.name()),
            Entry::Document(document) => {
                let Some(first) = document.pages().await?.next() else {
                    continue;
                };
                let mut page = first.open(DeviceModel::Rm110).await?;
                page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
                page.close().await?;
            }
            _ => {}
        }
    }

    library.sync(&SyncOptions::default()).await?;
    Ok(())
}

#[rustfmt::skip]
async fn client(
    api: Client<NativePlatform>,
    item: DocumentRef,
    page_id: PageId,
    stroke: EncodedStroke<'_>,
) -> Outcome<DocumentRef> {
    let mut page = match api.page(item, page_id).await? {
        Some(read) => read,
        None => api.blank_page(item, page_id, DeviceModel::Rm110)?,
    };
    page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
    let item = page.push(OnConflict::Merge).await?;
    Ok(item)
}

#[rustfmt::skip]
async fn push_all(
    api: Client<NativePlatform>,
    item: DocumentRef,
    stroke: EncodedStroke<'_>,
) -> Outcome<PageId> {
    let mut content = api.content(item).await?;
    let page_id = content.add_page(PagePosition::End)?;
    content.add_tag("work");
    let mut page = api.blank_page(item, page_id, DeviceModel::Rm110)?;
    page.edit()?.drawing_layer()?.add_stroke(At::End, &stroke)?;
    api.push_all((&mut content, &mut page), OnConflict::Merge).await?;
    Ok(page_id)
}

#[rustfmt::skip]
async fn copy_pages(
    api: Client<NativePlatform>,
    from: DocumentRef,
    to: DocumentRef,
    page_id: PageId,
) -> Outcome {
    let source = api.content(from).await?;
    let mut target = api.content(to).await?;
    let mut copies = target.copy_pages(&source, [page_id], PagePosition::End).await?;
    api.push_all((&mut target, &mut copies), OnConflict::Merge).await?;
    Ok(())
}

#[rustfmt::skip]
async fn raw(api: Client<NativePlatform>, page_id: PageId) -> Outcome {
    let raw = api.raw();
    let root = raw.root().await?;
    let index = raw.root_index(root.hash).await?;
    for entry in index.items() {
        let files = raw.item_index(entry.item()).await?;
        if let Some(file) = files.get(&FileName::Page(page_id)) {
            let bytes = raw.blob(file).await?;
            println!("{} holds {} bytes of the page", file.id, bytes.len());
        }
    }
    Ok(())
}

/// every line of `text` with its indentation dropped
fn unindented(text: &str) -> String {
    text.lines()
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n")
}

/// assert every `rust` block of `readme` is copied into this file
fn check_blocks(readme: &str) {
    let here = unindented(include_str!("readme.rs"));
    let mut block: Option<String> = None;
    let mut checked = false;
    for line in readme.lines() {
        match (&mut block, line.trim_end()) {
            (None, "```rust") => block = Some(String::new()),
            (Some(lines), "```") => {
                let wanted = unindented(lines);
                assert!(
                    here.contains(&wanted),
                    "README block not copied into tests/readme.rs:\n{lines}"
                );
                checked = true;
                block = None;
            }
            (Some(lines), _) => {
                lines.push_str(line);
                lines.push('\n');
            }
            (None, _) => {}
        }
    }
    assert!(block.is_none(), "a README block is not closed");
    assert!(checked, "the README has no rust blocks");
}

#[test]
fn every_rust_block_of_the_readme_is_compiled_here() {
    check_blocks(include_str!("../README.md"));
}

#[test]
fn every_rust_block_of_the_repo_readme_is_compiled_here() {
    check_blocks(include_str!("../../README.md"));
}
