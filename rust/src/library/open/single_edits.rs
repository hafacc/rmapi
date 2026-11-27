//! single page edits for tests, each opening the page, editing it and closing it

use crate::entities::{ItemId, PageId};
use crate::files::page::blocks::CrdtId;
use crate::files::page::blocks::Stroke;
use crate::files::page::{At, EditOp, OpError, Page};
use crate::library::{FetchError, Library, OpenPage, OpenPageError, OpenResult as Result};
use crate::platform::Platform;

impl<P: Platform> Library<P> {
    async fn edit_once<T>(
        &self,
        id: &ItemId,
        page: PageId,
        change: impl FnOnce(&mut Page) -> std::result::Result<(T, EditOp), OpError>,
    ) -> Result<T, P> {
        let mut open =
            OpenPage::open(self, *id, page, crate::files::page::DeviceModel::Rm110).await?;
        let made = {
            let mut edit = open.edit().expect("a test edit applies");
            let copy = edit.page_mut();
            let (made, op) = change(copy).expect("a test edit applies");
            copy.made(op);
            made
        };
        open.close().await.map_err(closed)?;
        Ok(made)
    }

    /// draw `line` on `layer` right after the item `after`, or at the end for `None`
    pub(crate) async fn add_stroke(
        &self,
        id: &ItemId,
        page: PageId,
        layer: CrdtId,
        after: Option<CrdtId>,
        line: Stroke,
    ) -> Result<CrdtId, P> {
        let mut open =
            OpenPage::open(self, *id, page, crate::files::page::DeviceModel::Rm110).await?;
        let made = {
            let mut edit = open.edit().expect("a test edit applies");
            let at = after.map_or(At::End, |item| {
                At::After(edit.page().slot_of(item).expect("the item to draw after"))
            });
            let slot = edit
                .layer_at(layer)
                .expect("the layer")
                .add_stroke_from(at, &line)
                .expect("a test edit applies");
            edit.page().id_of(slot).expect("the stroke drawn")
        };
        open.close().await.map_err(closed)?;
        Ok(made)
    }

    pub(crate) async fn erase_item(
        &self,
        id: &ItemId,
        page: PageId,
        node: CrdtId,
        item: CrdtId,
    ) -> Result<(), P> {
        self.edit_once(id, page, |copy| {
            let slot = copy
                .slot_of(item)
                .filter(|_| copy.sequence(node).contains(&item))
                .ok_or(OpError::ItemNotFound(item))?;
            Ok(((), copy.erase_in(node, [slot])?))
        })
        .await
    }

    pub(crate) async fn add_layer(
        &self,
        id: &ItemId,
        page: PageId,
        label: &str,
    ) -> Result<CrdtId, P> {
        self.edit_once(id, page, |copy| copy.add_layer_node(label))
            .await
    }

    pub(crate) async fn drawing_layer(&self, id: &ItemId, page: PageId) -> Result<CrdtId, P> {
        let mut open =
            OpenPage::open(self, *id, page, crate::files::page::DeviceModel::Rm110).await?;
        let layer = open
            .edit()
            .expect("a test edit applies")
            .drawing_layer()
            .expect("a layer")
            .node();
        open.close().await.map_err(closed)?;
        Ok(layer)
    }

    pub(crate) async fn rename_layer(
        &self,
        id: &ItemId,
        page: PageId,
        layer: CrdtId,
        label: &str,
    ) -> Result<(), P> {
        self.edit_once(id, page, |copy| {
            copy.rename_layer(layer, label).map(|op| ((), op))
        })
        .await
    }

    pub(crate) async fn set_layer_visible(
        &self,
        id: &ItemId,
        page: PageId,
        layer: CrdtId,
        visible: bool,
    ) -> Result<(), P> {
        self.edit_once(id, page, |copy| {
            copy.set_layer_visible(layer, visible).map(|op| ((), op))
        })
        .await
    }
}

/// a failed close as the error of the edit it ends
fn closed<T>(error: FetchError<T>) -> OpenPageError<T> {
    match error {
        FetchError::Account(error) => OpenPageError::Account(error),
        FetchError::Store(error) => OpenPageError::Store(error),
    }
}
