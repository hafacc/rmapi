//! reading the pdf and epub bodies of documents

use super::Client;
use crate::DownloadProgress;
use crate::entities::{BodyKind, DocumentKind, DocumentRef, ItemFile, StoredBody};
use crate::error::BodyError;
use crate::files::PageIdSeed;
use crate::files::{DocumentContent, FileRole};
use crate::platform::Platform;
use bytes::Bytes;

/// the result of a read of a body through the platform `P`
type BodyResult<T, P> = Result<T, BodyError<<P as Platform>::Error>>;

impl<P: Platform> Client<P> {
    /// a document's pdf or epub as bytes, with the kind read
    ///
    /// `None` reads the body of the document's own type, and the other if it has none.
    ///
    /// # Errors
    /// [`BodyError::NoBody`] if the document has no such body.
    pub async fn body(
        &self,
        item: DocumentRef,
        kind: Option<BodyKind>,
    ) -> BodyResult<(BodyKind, Bytes), P> {
        let (kind, file) = self.body_file(item, kind).await?;
        Ok((kind, self.raw.blob(&file).await?))
    }

    /// read a document's pdf or epub into the platform's store and return the file read
    ///
    /// `None` reads the body of the document's own type, and the other if it has none.
    ///
    /// # Errors
    /// [`BodyError::NoBody`] if it has no such body, and [`BodyError::Account`] if the
    /// account refused it or what was read is not the body asked for.
    pub async fn store_body(
        &self,
        item: DocumentRef,
        kind: Option<BodyKind>,
    ) -> BodyResult<StoredBody, P> {
        self.store_body_with_progress(item, kind, |_| {}).await
    }

    /// [`store_body`](Self::store_body), giving `on_progress` each [`DownloadProgress`] as
    /// the body arrives
    ///
    /// Dropping the future, or signing out the library loaded into the client, stops the
    /// download where it is and stores nothing.
    ///
    /// # Errors
    /// As for [`store_body`](Self::store_body).
    pub async fn store_body_with_progress(
        &self,
        item: DocumentRef,
        kind: Option<BodyKind>,
        on_progress: impl FnMut(DownloadProgress),
    ) -> BodyResult<StoredBody, P> {
        let (kind, file) = self.body_file(item, kind).await?;
        let size = self.raw.download_with_progress(&file, on_progress).await?;
        Ok(StoredBody::new(kind, file.hash, size))
    }

    /// the body `kind` picks, and its file as the item's index lists it
    async fn body_file(
        &self,
        item: DocumentRef,
        kind: Option<BodyKind>,
    ) -> BodyResult<(BodyKind, ItemFile), P> {
        let index = self.raw.item_index(item).await?;
        let find = |kind: BodyKind| Some((kind, index.role(FileRole::Body(kind))?.clone()));
        let found = match kind {
            Some(kind) => find(kind),
            None => match (find(BodyKind::Pdf), find(BodyKind::Epub)) {
                (Some(pdf), Some(epub)) => {
                    // only a document with both needs its `.content` to choose
                    let own = match index.role(FileRole::Content) {
                        Some(file) => {
                            let bytes = self.json_bytes(file).await?;
                            DocumentContent::parse(&bytes, 0, PageIdSeed::random())
                                .map_err(crate::Error::<P::Error>::from)?
                                .file_type()
                        }
                        None => DocumentKind::Pdf,
                    };
                    Some(if own == DocumentKind::Epub { epub } else { pdf })
                }
                (pdf, epub) => pdf.or(epub),
            },
        };
        found.ok_or(BodyError::NoBody {
            id: item.id(),
            kind,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ClientFiles as _;
    use crate::client::DocumentOptions;
    use crate::entities::{BodyKind, DocumentKind, FileHash};
    use crate::entities::{Destination, DocumentBody};
    use crate::error::{BodyError, CreateDocumentError, Error, ValidationErrorKind};
    use crate::fake::{FakeCloud, client};
    use crate::files::FileRole;
    use crate::platform::{Body, BodyFailure, BodyHashes};
    use crate::platform::{Platform as _, Store as _};
    use crate::raw::SendBodyError;
    use bytes::Bytes;
    use std::time::Duration;

    #[tokio::test]
    async fn a_body_is_sent_by_the_platform_and_read_back_into_its_store() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let pdf = Bytes::from_static(b"%PDF held");
        let document = api
            .create_document(
                "held",
                DocumentBody::Given {
                    body: &pdf,
                    kind: BodyKind::Pdf,
                },
                Destination::Root,
                &DocumentOptions::default(),
            )
            .await
            .unwrap();
        assert!(cloud.is_whole());
        assert_eq!(api.platform().uploads(), 1);
        assert_eq!(
            api.body(document, Some(BodyKind::Pdf)).await.unwrap().1,
            "%PDF held"
        );
        let content = api.content(document).await.unwrap();
        assert_eq!(content.size_in_bytes(), Some("9"));

        let hash = FileHash::of(b"%PDF held");
        let file = api.store_body(document, Some(BodyKind::Pdf)).await.unwrap();
        assert_eq!(
            (file.kind(), file.sha256(), file.size()),
            (BodyKind::Pdf, hash, 9)
        );
        let store = api.platform().store();
        assert_eq!(store.get(hash).await.unwrap().unwrap(), "%PDF held");

        // the account has it now, so a second document with the same body sends nothing
        let again = api
            .create_document(
                "again",
                DocumentBody::Stored(file),
                Destination::Root,
                &DocumentOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(api.platform().uploads(), 1);
        // the stored body keeps the kind it was found as
        assert_eq!(
            api.body(again, Some(BodyKind::Pdf)).await.unwrap().1,
            "%PDF held"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_is_sent_beside_the_small_files_not_before_them() {
        let cloud = FakeCloud::default();
        cloud.pace(Duration::from_secs(1), Duration::from_secs(3));
        let api = client(&cloud);
        let pdf = Bytes::from_static(b"%PDF large");
        let started = tokio::time::Instant::now();
        api.create_document(
            "large",
            DocumentBody::Given {
                body: &pdf,
                kind: BodyKind::Pdf,
            },
            Destination::Root,
            &DocumentOptions::default(),
        )
        .await
        .unwrap();
        assert!(cloud.is_whole());

        // the body overlaps the root read and the files' batch; sent first, it would make eight
        assert_eq!(started.elapsed().as_secs(), 6, "round trips, end to end");
        assert_eq!(cloud.calls().crossings, 6);
        assert_eq!(
            cloud.paced(),
            [
                "body out",
                "batch of 1 out",
                "batch of 4 out",
                "body in",
                "batch of 1 out",
                "batch of 1 out",
                "batch of 1 out",
            ]
        );
    }

    #[tokio::test]
    async fn a_body_read_cut_short_is_refused() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let pdf = Bytes::from_static(b"%PDF real");
        let document = api
            .create_document(
                "doc",
                DocumentBody::Given {
                    body: &pdf,
                    kind: BodyKind::Pdf,
                },
                Destination::Root,
                &DocumentOptions::default(),
            )
            .await
            .unwrap();
        cloud.truncate_reads(1);
        let refused = api
            .store_body(document, Some(BodyKind::Pdf))
            .await
            .unwrap_err();
        assert!(matches!(
            refused,
            BodyError::Account(Error::Validation(error))
                if matches!(error.kind(), ValidationErrorKind::HashMismatch { .. })
        ));
        assert!(matches!(
            api.store_body(document, Some(BodyKind::Epub)).await,
            Err(BodyError::NoBody { id, kind: Some(BodyKind::Epub) }) if id == document.id()
        ));
        assert!(matches!(
            api.raw()
                .download(&crate::entities::ItemFile::new(
                    document.id(),
                    FileRole::Body(BodyKind::Pdf).into(),
                    FileHash::of(b"never sent"),
                    0
                ))
                .await,
            Err(Error::Status { status: 404, .. })
        ));
    }

    /// a document whose `.content` says it is of `file_type`, with `bodies`
    fn with_bodies(
        cloud: &FakeCloud,
        name: &str,
        file_type: DocumentKind,
        bodies: &[(BodyKind, &[u8])],
    ) -> crate::DocumentRef {
        let id = crate::fake::id(name);
        let metadata = crate::files::Metadata::new_item_at(
            name,
            crate::entities::Parent::Root,
            crate::entities::ItemKind::Document,
            1,
        );
        let content = crate::files::DocumentContent::from_fields(crate::files::DocumentFields {
            file_type,
            ..crate::fake::pdf_fields(0)
        });
        let mut files = vec![
            (format!("{id}.metadata"), metadata.to_bytes()),
            (format!("{id}.content"), content.to_bytes()),
        ];
        for (kind, bytes) in bodies {
            let file = crate::files::FileName::from(FileRole::Body(*kind));
            files.push((file.display(id).to_string(), bytes.to_vec()));
        }
        crate::ItemRef::assume(id, cloud.insert_files(&id.text(), &files))
    }

    #[tokio::test]
    async fn a_body_left_to_choose_is_of_the_document_s_own_type_or_else_the_other() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let both: &[(BodyKind, &[u8])] = &[(BodyKind::Epub, b"epub"), (BodyKind::Pdf, b"pdf")];
        let book = with_bodies(&cloud, "book", DocumentKind::Epub, both);
        let paper = with_bodies(&cloud, "paper", DocumentKind::Pdf, both);
        let rendered = with_bodies(
            &cloud,
            "rendered",
            DocumentKind::Epub,
            &[(BodyKind::Pdf, b"pdf")],
        );
        for (document, kind, bytes) in [
            (book, BodyKind::Epub, &b"epub"[..]),
            (paper, BodyKind::Pdf, b"pdf"),
            (rendered, BodyKind::Pdf, b"pdf"),
        ] {
            assert_eq!(
                api.body(document, None).await.unwrap(),
                (kind, Bytes::copy_from_slice(bytes))
            );
            assert_eq!(api.store_body(document, None).await.unwrap().kind(), kind);
        }
    }

    #[tokio::test]
    async fn a_missing_body_names_the_kind_asked_for() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let id = crate::fake::id("bare");
        let metadata = crate::files::Metadata::new_item_at(
            "bare",
            crate::entities::Parent::Root,
            crate::entities::ItemKind::Document,
            1,
        );
        let bare = crate::ItemRef::assume(id, cloud.insert_raw(&id.text(), &metadata));
        for kind in [None, Some(BodyKind::Pdf), Some(BodyKind::Epub)] {
            let error = api.body(bare, kind).await.unwrap_err();
            assert!(
                matches!(error, BodyError::NoBody { id: named, kind: asked } if named == id && asked == kind),
                "{error}"
            );
        }
        let error = api.store_body(bare, None).await.unwrap_err();
        assert_eq!(error.to_string(), format!("item {id} has no pdf or epub"));
    }

    #[tokio::test]
    async fn a_body_is_handed_to_the_ingestion_endpoint_once() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let pdf = Bytes::from_static(b"%PDF ingested");
        let made = api
            .raw()
            .ingest("made", BodyKind::Pdf, Body::Given(&pdf))
            .await
            .unwrap();
        assert_eq!(
            api.body(made, Some(BodyKind::Pdf)).await.unwrap().1,
            "%PDF ingested"
        );
        api.raw()
            .ingest("made too", BodyKind::Epub, Body::Given(&pdf))
            .await
            .unwrap();
        let once = cloud.calls().once;
        assert_eq!(
            once.iter()
                .filter(|url| url.ends_with("/doc/v2/files"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn a_body_the_store_does_not_hold_is_unavailable_not_a_platform_failure() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let gone = FileHash::of(b"%PDF gone");
        let stored = crate::entities::StoredBody::new(BodyKind::Pdf, gone, 9);
        assert!(matches!(
            api.create_document(
                "gone",
                DocumentBody::Stored(stored),
                Destination::Root,
                &DocumentOptions::default(),
            )
            .await,
            Err(CreateDocumentError::Unavailable(hash)) if hash == gone
        ));
        assert!(matches!(
            api.raw().hash_body(Body::Stored(gone)).await,
            Err(BodyFailure::Unavailable(hash)) if hash == gone
        ));
        let hashes = BodyHashes::of(b"%PDF gone");
        assert!(matches!(
            api.raw()
                .send_body(
                    crate::fake::id("x"),
                    &FileRole::Body(BodyKind::Pdf).into(),
                    Body::Stored(gone),
                    &hashes
                )
                .await,
            Err(SendBodyError::Unavailable(hash)) if hash == gone
        ));
        assert!(matches!(
            api.raw()
                .ingest("gone", BodyKind::Pdf, Body::Stored(gone))
                .await,
            Err(SendBodyError::Unavailable(hash)) if hash == gone
        ));
        assert!(cloud.named_items().is_empty(), "nothing was written");
    }

    #[tokio::test]
    async fn a_refused_body_is_reported_with_its_status() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        cloud.server_errors(1);
        let pdf = Bytes::from_static(b"%PDF");
        let hashes = api.raw().hash_body(Body::Given(&pdf)).await.unwrap();
        assert!(matches!(
            api.raw()
                .send_body(
                    crate::fake::id("x"),
                    &FileRole::Body(BodyKind::Pdf).into(),
                    Body::Given(&pdf),
                    &hashes
                )
                .await,
            Err(SendBodyError::Account(Error::Status { status: 503, .. }))
        ));
        cloud.server_errors(1);
        assert!(matches!(
            api.raw()
                .ingest("refused", BodyKind::Pdf, Body::Given(&pdf))
                .await,
            Err(SendBodyError::Account(Error::Status { status: 503, .. }))
        ));
    }
}
