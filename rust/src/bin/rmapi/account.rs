//! the session, and finding items in the account

use rmapi::ClientFiles as _;
use rmapi::files::Metadata;
use rmapi::platform::Request;
use rmapi::platform::native::{NativeOptions, NativePlatform};
use rmapi::platform::native::{NativeState, NativeStore, OnAnswer};
use rmapi::{Client, DeviceToken, ItemRef, PageId, TypedRef, kind};
use std::error::Error;
use std::path::PathBuf;

pub(crate) type Api = Client<NativePlatform<Trace>>;

/// a trace of each answer to stderr, when on
#[derive(Debug)]
pub(crate) struct Trace(bool);

impl OnAnswer for Trace {
    #[expect(
        clippy::use_debug,
        reason = "the debug name is the word a reader of the command line wants"
    )]
    fn answered(&self, request: &Request, status: u16) {
        if self.0 {
            let file = request.header("rm-filename").unwrap_or_default();
            eprintln!(
                "{status} {:?} {} {file}",
                request.method,
                request.url.as_str()
            );
        }
    }
}

/// the native platform, tracing each request to stderr when `RMAPI_TRACE` is set
pub(crate) fn native() -> NativePlatform<Trace> {
    let trace = Trace(std::env::var_os("RMAPI_TRACE").is_some());
    NativePlatform::new(
        NativeStore::default(),
        NativeState::default(),
        NativeOptions::default().with_on_answer(trace),
    )
}

fn config_dir() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) => PathBuf::from(dir).join("rmapi"),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/rmapi"),
    }
}

pub(crate) fn device_token() -> Result<DeviceToken, Box<dyn Error>> {
    if let Some(token) = std::env::var_os("RMAPI_DEVICE_TOKEN") {
        Ok(DeviceToken::parse(token.to_string_lossy().trim())?)
    } else {
        let path = config_dir().join("device-token");
        let token = std::fs::read_to_string(&path)
            .map_err(|error| format!("no RMAPI_DEVICE_TOKEN and no {}: {error}", path.display()))?;
        Ok(DeviceToken::parse(token.trim())?)
    }
}

/// every readable item with its metadata
pub(crate) async fn items(api: &Api) -> Result<Vec<(TypedRef, Metadata)>, Box<dyn Error>> {
    Ok(api
        .list_items()
        .await?
        .into_parts()
        .0
        .into_iter()
        .map(|listed| (listed.item(), listed.metadata().clone()))
        .collect())
}

/// the document with this id or name, ignoring case, or the one whose name contains it
pub(crate) async fn find(
    api: &Api,
    name_or_id: &str,
) -> Result<ItemRef<kind::Document>, Box<dyn Error>> {
    let all: Vec<(ItemRef<kind::Document>, Metadata)> = items(api)
        .await?
        .into_iter()
        .filter_map(|(item, metadata)| match item {
            TypedRef::Document(document) => Some((document, metadata)),
            _ => None,
        })
        .collect();
    let wanted = name_or_id.to_lowercase();
    let exact: Vec<ItemRef<kind::Document>> = all
        .iter()
        .filter(|(item, metadata)| {
            item.id().to_string() == name_or_id || metadata.name().to_lowercase() == wanted
        })
        .map(|(item, _)| *item)
        .collect();
    let mut matches = if exact.is_empty() {
        all.into_iter()
            .filter(|(_, metadata)| metadata.name().to_lowercase().contains(&wanted))
            .map(|(item, _)| item)
            .collect()
    } else {
        exact
    };
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(format!("no document is named {name_or_id:?}").into()),
        count => Err(format!("{count} documents match {name_or_id:?}; use an id").into()),
    }
}

pub(crate) async fn page_ids(
    api: &Api,
    item: &ItemRef<kind::Document>,
) -> Result<Vec<PageId>, Box<dyn Error>> {
    Ok(api.content(*item).await?.page_order().collect())
}

/// a page given as an id or a 1-based position
pub(crate) fn resolve_page(pages: &[PageId], given: &str) -> Result<PageId, Box<dyn Error>> {
    let named = given.parse::<PageId>().ok();
    if let Some(page) = named.filter(|page| pages.contains(page)) {
        Ok(page)
    } else if let Some(page) = given
        .parse::<usize>()
        .ok()
        .and_then(|position| pages.get(position.checked_sub(1)?))
    {
        Ok(*page)
    } else {
        Err(format!("the document has no page {given}").into())
    }
}
