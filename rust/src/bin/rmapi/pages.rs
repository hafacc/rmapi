//! listing items and pages, and reading and writing a page's bytes

use crate::Outcome;
use crate::account::{Api, find, items, page_ids, resolve_page};
use rmapi::ClientFiles as _;
use rmapi::PageId;
use std::path::Path;

#[expect(
    clippy::use_debug,
    reason = "the debug name is the word a reader of the command line wants"
)]
pub(crate) async fn list(api: &Api) -> Outcome {
    for (item, metadata) in items(api).await? {
        println!("{}\t{:?}\t{}", item.id(), metadata.kind(), metadata.name());
    }
    Ok(())
}

pub(crate) async fn pages(api: &Api, name_or_id: &str) -> Outcome {
    let item = find(api, name_or_id).await?;
    let inked: Vec<PageId> = api
        .all_pages(item)
        .await?
        .into_iter()
        .map(|page| page.id())
        .collect();
    for (position, page) in page_ids(api, &item).await?.iter().enumerate() {
        let mark = if inked.contains(page) { "ink" } else { "" };
        println!("{}\t{page}\t{mark}", position.saturating_add(1));
    }
    Ok(())
}

pub(crate) async fn get_page(api: &Api, name_or_id: &str, page: &str, file: &Path) -> Outcome {
    let item = find(api, name_or_id).await?;
    let page = resolve_page(&page_ids(api, &item).await?, page)?;
    let read = api
        .page(item, page)
        .await?
        .ok_or_else(|| format!("page {page} has no ink"))?;
    std::fs::write(file, read.to_bytes())?;
    Ok(())
}

pub(crate) async fn put_page(api: &Api, name_or_id: &str, page: &str, file: &Path) -> Outcome {
    let item = find(api, name_or_id).await?;
    let page = resolve_page(&page_ids(api, &item).await?, page)?;
    let bytes = std::fs::read(file)?;
    api.put_page(item, page, &rmapi::files::page::Page::read(&bytes)?)
        .await?;
    println!("wrote {} to page {page}", file.display());
    Ok(())
}
