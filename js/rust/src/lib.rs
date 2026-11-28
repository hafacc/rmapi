//! wasm-bindgen exports of [`rmapi`](https://docs.rs/rmapi-rs), wrapped by `rmapi-js`
//!
//! Each export converts its arguments, calls the core, and converts the result. JavaScript
//! supplies a [`PlatformObject`], which [`JsPlatform`] makes the core's `Platform`.

#![forbid(unsafe_code)]
mod auth;
mod blocks;
mod client;
mod convert;
mod files;
mod heap;
mod held;
mod library;
mod notifications;
mod page;
mod platform;
mod raw;
mod stop;
mod template;

pub use auth::{
    account_storage_name, device_account, device_token_device, fetch_session, parse_device_token,
    register, session_device,
};
pub use blocks::{
    author_id_install, author_id_of, blocks_header, blocks_read, blocks_resolve, blocks_sequence,
    blocks_write, legacy_header, legacy_write, page_limits,
};
pub use client::{Client, Listing, StoredBody};
pub use convert::{JsFailure, set_hooks};
pub use files::{
    DocumentContent, FolderContent, Metadata, PageData, PageHighlights, PageMetadata, Template,
    TemplateContent, file_name_text, parse_file_name,
};
pub use held::{BatchKeys, HeldFiles};
pub use library::{ArchiveChunks, Cancel, Library, LoadFailed, OpenPage};
pub use notifications::Notifications;
pub use page::{
    ClientPage, Page, PageBatch, PageEditor, PageGeometry, PageTransform, color_display_rgb,
    device_screens,
};
pub use platform::{JsPlatform, JsSocket, JsState, JsStore, PlatformObject, crc32c_append};
pub use raw::{ItemIndex, RawClient, RootIndex, StagedBlob};
pub use template::{built_in_page_name, page_template, page_template_name, papers};
