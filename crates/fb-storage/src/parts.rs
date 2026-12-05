//! Uploads in parts (resumable TUS uploads, S3 multipart uploads): each part's bytes wait in the backend at
//! `uploads/<upload id>/<part>`, and the finished file is their concatenation written as a new version. Parts live
//! in the backend, not in memory, so an upload survives a restart and works the same on a folder and on S3.

use crate::{Res, StorageError, bytes_at};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use object_store::path::Path;
use object_store::{ObjectStore, WriteMultipart};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// Where an upload's parts are.
pub(crate) fn upload_dir(id: &str) -> Path {
    Path::from(format!("uploads/{id}"))
}

/// Where one part is.
pub(crate) fn part_at(id: &str, part: &str) -> Path {
    Path::from(format!("uploads/{id}/{part}"))
}

/// The ETag of `bytes`' SHA-256 (as every file's): its first 16 bytes as hex, quoted.
pub(crate) fn etag_of(hash: &[u8]) -> String {
    format!("\"{}\"", hex::encode(&hash[..16]))
}

/// What came of writing a stream.
pub(crate) struct Written {
    pub size: u64,
    pub hash: [u8; 32],
    /// The stream failed (or brought more than allowed) after `size` bytes: those are written.
    pub cut: Option<StorageError>,
}

/// Writes `body` to `at`, at most `cap` bytes; on a failure of the stream, what came before it is still written (a
/// resumable upload keeps it). Nothing is written when nothing came.
pub(crate) async fn write_stream<S, E>(store: &Arc<dyn ObjectStore>, at: &Path, body: S, cap: u64) -> Res<Written>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    let mut body = body;
    let mut w: Option<WriteMultipart> = None;
    let mut size = 0u64;
    let mut sha = Sha256::new();
    let mut cut = None;
    while let Some(chunk) = body.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                cut = Some(StorageError::bad(format!("the body ended early: {e}")));
                break;
            }
        };
        if chunk.is_empty() {
            continue;
        }
        let room = cap.saturating_sub(size);
        let take = (chunk.len() as u64).min(room) as usize;
        if take > 0 {
            if w.is_none() {
                let up = store.put_multipart(at).await.map_err(StorageError::internal)?;
                w = Some(WriteMultipart::new(up));
            }
            let wm = w.as_mut().expect("made above");
            wm.wait_for_capacity(4).await.map_err(StorageError::internal)?;
            sha.update(&chunk[..take]);
            wm.put(chunk.slice(..take));
            size += take as u64;
        }
        if take < chunk.len() {
            cut = Some(StorageError::new(
                axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "The object exceeded the maximum allowed size",
            ));
            break;
        }
    }
    if let Some(wm) = w {
        wm.finish().await.map_err(StorageError::internal)?;
    }
    Ok(Written { size, hash: sha.finalize().into(), cut })
}

/// Writes the parts at `parts` (in order) one after another as a new version: (version, size, etag). The parts are
/// left for the caller to remove.
pub(crate) async fn assemble(store: &Arc<dyn ObjectStore>, parts: &[Path]) -> Res<(String, u64, String)> {
    let version = fb_core::id("v");
    let at = bytes_at(&version);
    let mut sha = Sha256::new();
    let mut size = 0u64;
    let up = store.put_multipart(&at).await.map_err(StorageError::internal)?;
    let mut w = WriteMultipart::new(up);
    for p in parts {
        let got = match store.get(p).await {
            Ok(g) => g,
            Err(e) => {
                let _ = w.abort().await;
                return Err(match e {
                    object_store::Error::NotFound { .. } => StorageError::internal(format!("the part {p} is missing")),
                    e => StorageError::internal(e),
                });
            }
        };
        let mut s = got.into_stream();
        while let Some(c) = s.next().await {
            let c = match c {
                Ok(c) => c,
                Err(e) => {
                    let _ = w.abort().await;
                    return Err(StorageError::internal(e));
                }
            };
            if let Err(e) = w.wait_for_capacity(4).await {
                return Err(StorageError::internal(e));
            }
            sha.update(&c);
            size += c.len() as u64;
            w.put(c);
        }
    }
    if size == 0 {
        // an empty file: a multipart upload of nothing is refused by S3, so write it whole
        let _ = w.abort().await;
        store.put(&at, Bytes::new().into()).await.map_err(StorageError::internal)?;
    } else {
        w.finish().await.map_err(StorageError::internal)?;
    }
    Ok((version, size, etag_of(&sha.finalize())))
}
