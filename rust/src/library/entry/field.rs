//! setting a `.content` field of a document

use super::Document;
use crate::files::ContentField;
use crate::library::{ContentResult, LibraryRef};

impl<R: LibraryRef + Clone> Document<R> {
    /// set one field of the document's `.content`, and return the document as it is now
    ///
    /// # Errors
    /// As for [`content`](Document::content).
    pub async fn set_field(&self, field: &ContentField<'_>) -> ContentResult<Self, R::Platform> {
        let library = self.held.library.library();
        let tree = library.set_content_field(self.held.id, field).await?;
        Ok(self.refreshed(tree)?)
    }
}
