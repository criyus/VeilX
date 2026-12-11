use std::fmt::Write as _;

use veil_core::MediaThumbnail;
use sha2::{Digest, Sha256};
use tracing::warn;
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

use crate::error::SmtcError;

const MAX_THUMBNAIL_BYTES: usize = 16 * 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Computes the lowercase hex-encoded SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Deduplicating album artwork cache keyed by the SHA-256 hash of the last
/// emitted thumbnail bytes.
#[derive(Debug, Default, Clone)]
pub struct ThumbnailCache {
    last_hash: Option<String>,
}

impl ThumbnailCache {
    /// Creates an empty thumbnail cache.
    pub const fn new() -> Self {
        Self { last_hash: None }
    }

    /// Returns the SHA-256 hex digest of the most recently cached thumbnail, if any.
    pub fn last_hash(&self) -> Option<&str> {
        self.last_hash.as_deref()
    }

    /// Clears the cached thumbnail hash (for example when all media sessions close).
    pub fn clear(&mut self) {
        self.last_hash = None;
    }

    /// Hashes `bytes` with SHA-256 and returns `(hash, Some(MediaThumbnail))` only
    /// when the digest differs from the previously cached value.
    pub fn update(&mut self, bytes: Vec<u8>) -> (String, Option<MediaThumbnail>) {
        let hash = sha256_hex(&bytes);
        if self.last_hash.as_deref() == Some(hash.as_str()) {
            return (hash, None);
        }

        self.last_hash = Some(hash.clone());
        let thumbnail = MediaThumbnail {
            hash: hash.clone(),
            bytes,
        };
        (hash, Some(thumbnail))
    }
}

/// Reads an SMTC thumbnail `IRandomAccessStreamReference` completely into memory.
pub async fn read_thumbnail_bytes(
    thumb_ref: &IRandomAccessStreamReference,
) -> Result<Option<Vec<u8>>, SmtcError> {
    let stream_op = thumb_ref
        .OpenReadAsync()
        .map_err(|source| SmtcError::WinRt {
            context: "IRandomAccessStreamReference::OpenReadAsync",
            source,
        })?;
    let stream = stream_op.await.map_err(|source| SmtcError::WinRt {
        context: "OpenReadAsync::await",
        source,
    })?;

    let result = read_stream_contents(&stream).await;
    let _ = stream.Close();
    result
}

async fn read_stream_contents(
    stream: &windows::Storage::Streams::IRandomAccessStreamWithContentType,
) -> Result<Option<Vec<u8>>, SmtcError> {
    let size_u64 = stream.Size().map_err(|source| SmtcError::WinRt {
        context: "IRandomAccessStreamWithContentType::Size",
        source,
    })?;

    if size_u64 == 0 {
        return Ok(None);
    }

    let Ok(expected_size) = usize::try_from(size_u64) else {
        warn!(size = size_u64, "thumbnail stream size exceeds usize; skipping");
        return Ok(None);
    };

    if expected_size > MAX_THUMBNAIL_BYTES {
        warn!(
            size = expected_size,
            limit = MAX_THUMBNAIL_BYTES,
            "thumbnail exceeds maximum allowed size; skipping"
        );
        return Ok(None);
    }

    let input_stream = stream
        .GetInputStreamAt(0)
        .map_err(|source| SmtcError::WinRt {
            context: "IRandomAccessStreamWithContentType::GetInputStreamAt",
            source,
        })?;
    let reader = DataReader::CreateDataReader(&input_stream).map_err(|source| SmtcError::WinRt {
        context: "DataReader::CreateDataReader",
        source,
    })?;

    let mut buffer = Vec::with_capacity(expected_size);
    while buffer.len() < expected_size {
        let remaining = expected_size - buffer.len();
        let chunk_len = u32::try_from(remaining.min(STREAM_CHUNK_BYTES)).unwrap_or(u32::MAX);

        let load_op = reader
            .LoadAsync(chunk_len)
            .map_err(|source| SmtcError::WinRt {
                context: "DataReader::LoadAsync",
                source,
            })?;
        let loaded = load_op.await.map_err(|source| SmtcError::WinRt {
            context: "DataReader::LoadAsync::await",
            source,
        })?;

        if loaded == 0 {
            break;
        }

        let unconsumed = reader
            .UnconsumedBufferLength()
            .map_err(|source| SmtcError::WinRt {
                context: "DataReader::UnconsumedBufferLength",
                source,
            })?;
        let to_read = usize::try_from(loaded.min(unconsumed)).unwrap_or(0);
        if to_read == 0 {
            break;
        }

        let start = buffer.len();
        buffer.resize(start + to_read, 0);
        if let Err(source) = reader.ReadBytes(&mut buffer[start..]) {
            let _ = reader.DetachStream();
            return Err(SmtcError::WinRt {
                context: "DataReader::ReadBytes",
                source,
            });
        }
    }

    let _ = reader.DetachStream();
    if buffer.is_empty() {
        Ok(None)
    } else {
        Ok(Some(buffer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn thumbnail_cache_emits_only_when_hash_changes() {
        let mut cache = ThumbnailCache::new();
        assert_eq!(cache.last_hash(), None);

        let (first_hash, first_thumb) = cache.update(vec![1, 2, 3, 4]);
        assert_eq!(cache.last_hash(), Some(first_hash.as_str()));
        assert_eq!(
            first_thumb,
            Some(MediaThumbnail {
                hash: first_hash.clone(),
                bytes: vec![1, 2, 3, 4],
            })
        );

        // Identical artwork bytes produce the same hash and no new event payload.
        let (dup_hash, dup_thumb) = cache.update(vec![1, 2, 3, 4]);
        assert_eq!(dup_hash, first_hash);
        assert_eq!(dup_thumb, None);

        // Changed artwork bytes emit a fresh thumbnail payload.
        let (next_hash, next_thumb) = cache.update(vec![5, 6, 7, 8]);
        assert_ne!(next_hash, first_hash);
        assert_eq!(
            next_thumb,
            Some(MediaThumbnail {
                hash: next_hash,
                bytes: vec![5, 6, 7, 8],
            })
        );

        // Clearing resets deduplication state.
        cache.clear();
        assert_eq!(cache.last_hash(), None);
        let (re_emitted_hash, re_emitted_thumb) = cache.update(vec![5, 6, 7, 8]);
        assert!(re_emitted_thumb.is_some());
        assert_eq!(cache.last_hash(), Some(re_emitted_hash.as_str()));
    }
}
