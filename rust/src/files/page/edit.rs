//! the [`PageMut`] that edits a [`Page`]

use super::editable::Page;
use super::error::LayerError;
use super::layer::{LayerId, LayerMut};
use super::model::PageModel;
use super::text::{TextEntry, TextMut, VacantText};

/// a page, to edit
///
/// Create one with [`Page::edit_as`]. [`drawing_layer`](Self::drawing_layer),
/// [`layer`](Self::layer) and [`add_layer`](Self::add_layer) give a [`LayerMut`]
/// that draws, erases and changes one layer. [`text`](Self::text) gives the
/// [`TextEntry`] that leads to the [`TextMut`] that types.
///
/// # Examples
///
/// ```
/// use rmapi::files::page::{DeviceModel, InstallId, Page, TextOffset};
///
/// let mut page = Page::blank(DeviceModel::Rm110);
/// let mut edit = page.edit_as(InstallId::parse("0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e")?)?;
/// edit.add_layer("notes")?.make_current()?;
/// edit.text().or_create(DeviceModel::Rm110)?.insert(TextOffset::START, "typed")?;
/// assert_eq!(edit.page().layers().count(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct PageMut<'page> {
    page: &'page mut Page,
}

impl<'page> PageMut<'page> {
    pub(crate) const fn new(page: &'page mut Page) -> Self {
        PageMut { page }
    }

    /// the page, to read
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that the handle stays a plain borrow of its page"
    )]
    pub fn page(&self) -> &Page {
        self.page
    }

    /// the page, to take the ops it kept
    #[cfg(feature = "library")]
    pub(crate) const fn page_mut(&mut self) -> &mut Page {
        self.page
    }

    /// the layer with this id, to edit
    pub fn layer(&mut self, layer: LayerId) -> Option<LayerMut<'_>> {
        let model = self.page.model()?;
        let node = model.node_of(layer)?;
        let node = model.layer_nodes().find(|found| *found == node)?;
        Some(LayerMut::new(self.page, node))
    }

    /// the layer that is the node `node`, to edit
    #[cfg(test)]
    pub(crate) fn layer_at(&mut self, node: super::v6::CrdtId) -> Option<LayerMut<'_>> {
        let layer = self.page.layer_id(node);
        self.layer(layer)
    }

    /// the layer to draw on, which is the current layer, else the first, else a new one
    ///
    /// # Errors
    /// As for [`add_layer`](Self::add_layer), if the page has no layer.
    pub fn drawing_layer(&mut self) -> Result<LayerMut<'_>, LayerError> {
        let (node, op) = self.page.drawing_layer_node()?;
        if let Some(op) = op {
            self.page.made(op);
        }
        Ok(LayerMut::new(self.page, node))
    }

    /// add a layer after the page's last one
    ///
    /// # Errors
    /// [`LayerError::CountersUsedUp`] on a page with no id left, and [`LayerError::TooLarge`]
    /// on one that holds as many blocks as a page may.
    pub fn add_layer(&mut self, name: &str) -> Result<LayerMut<'_>, LayerError> {
        let (node, op) = self.page.add_layer_node(name)?;
        self.page.made(op);
        Ok(LayerMut::new(self.page, node))
    }

    /// the typed text to edit, or the place to create it on a page without any
    pub fn text(&mut self) -> TextEntry<'_> {
        let has_text = self
            .page
            .model()
            .is_some_and(|model: &PageModel| model.text.is_some());
        if has_text {
            TextEntry::Occupied(TextMut::new(self.page))
        } else {
            TextEntry::Vacant(VacantText::new(self.page))
        }
    }
}
