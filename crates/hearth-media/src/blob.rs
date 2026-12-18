//! Byte storage. RECON_SPEC.md §15 Phase 8.
//!
//! One trait with two implementations in mind: a local filesystem, which is what a self-hosted
//! single binary wants and what this machine has, and an object store, which is what a hosted
//! deployment wants. §16 Q2's answer — self-hosted-capable — is why the filesystem is the one
//! that exists rather than the fallback.
//!
//! The trait is deliberately narrow. It knows nothing about assets, posts, scanning or
//! authorization: it moves bytes under an opaque key. Everything that decides *whether* bytes
//! may move lives in `hearth-api`, which is the only place that can see a capability.

use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt as _;

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("no such object")]
    NotFound,
    #[error("the object already holds bytes")]
    AlreadyWritten,
    #[error("storage failed: {0}")]
    Io(String),
    /// A key that would escape the storage root, which means a bug or an attack rather than a
    /// missing file, and is worth a distinct variant so it cannot be logged as the former.
    #[error("rejected key")]
    BadKey,
}

impl From<std::io::Error> for BlobError {
    fn from(err: std::io::Error) -> Self {
        match err.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound,
            _ => Self::Io(err.kind().to_string()),
        }
    }
}

/// What a backend reports after taking bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub byte_size: i64,
    /// Computed by the backend as it writes, never supplied by the uploader. A client-declared
    /// digest is a claim about bytes we are holding and can check ourselves.
    pub sha256: [u8; 32],
}

/// A future a `BlobStore` method returns.
///
/// Spelled out as a boxed future rather than written with `async fn` in the trait, because
/// `AppState` holds one of these as `Arc<dyn BlobStore>` and a trait with `async fn` is not
/// dyn-compatible. The same shape `hearth-gate`'s `StreamAccess` uses, for the same reason.
pub type BlobFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, BlobError>> + Send + 'a>>;

/// Moves opaque bytes under an opaque key.
pub trait BlobStore: Send + Sync {
    /// Writes bytes, refusing to overwrite.
    ///
    /// Refusing is the point: an asset's key is derived from its id, and a second write to a
    /// key that already holds bytes means either a replayed upload grant or an id collision.
    /// Neither should silently replace content that other rows already reference.
    fn put<'a>(&'a self, key: &'a str, bytes: &'a [u8]) -> BlobFuture<'a, Written>;

    fn get<'a>(&'a self, key: &'a str) -> BlobFuture<'a, Vec<u8>>;

    fn delete<'a>(&'a self, key: &'a str) -> BlobFuture<'a, ()>;
}

/// Stores objects as files under a root directory.
#[derive(Debug, Clone)]
pub struct FsBlobStore {
    root: PathBuf,
}

impl FsBlobStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves a key to a path inside the root, or refuses.
    ///
    /// Keys are generated from asset ids and never come from a client, so this cannot be
    /// reached by an upload — but a traversal check that only exists while the key source
    /// happens to be trustworthy is one refactor away from being absent. It validates the key
    /// shape rather than canonicalising a path, because canonicalisation can only be done on
    /// a path that already exists and so cannot protect a create.
    fn path_for(&self, key: &str) -> Result<PathBuf, BlobError> {
        if key.is_empty() || key.len() > 200 {
            return Err(BlobError::BadKey);
        }
        // An allowlist: lowercase hex, digits, dash and a single separating slash. Checking
        // for ".." instead would still admit a leading "/", a backslash on some platforms,
        // and a NUL.
        let mut last_was_slash = true;
        for ch in key.chars() {
            let ok = ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '/';
            if !ok {
                return Err(BlobError::BadKey);
            }
            if ch == '/' && last_was_slash {
                return Err(BlobError::BadKey);
            }
            last_was_slash = ch == '/';
        }
        if last_was_slash {
            return Err(BlobError::BadKey);
        }
        Ok(self.root.join(key))
    }
}

impl BlobStore for FsBlobStore {
    fn put<'a>(&'a self, key: &'a str, bytes: &'a [u8]) -> BlobFuture<'a, Written> {
        Box::pin(self.put_inner(key, bytes))
    }

    fn get<'a>(&'a self, key: &'a str) -> BlobFuture<'a, Vec<u8>> {
        Box::pin(self.get_inner(key))
    }

    fn delete<'a>(&'a self, key: &'a str) -> BlobFuture<'a, ()> {
        Box::pin(self.delete_inner(key))
    }
}

impl FsBlobStore {
    async fn put_inner(&self, key: &str, bytes: &[u8]) -> Result<Written, BlobError> {
        let path = self.path_for(key)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        // Write to a temporary name and rename into place. A rename within one filesystem is
        // atomic, so a reader never sees a half-written object and a crash mid-upload leaves a
        // stray temp file rather than a truncated asset that looks complete.
        let temp = path.with_extension("partial");
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .await
            .map_err(|err| match err.kind() {
                // Another writer holds the temp name: treat as a duplicate rather than as a
                // generic failure, so the caller answers idempotently.
                std::io::ErrorKind::AlreadyExists => BlobError::AlreadyWritten,
                _ => BlobError::from(err),
            })?;
        file.write_all(bytes).await?;
        file.sync_all().await?;
        drop(file);

        // `create_new` on the destination is not available through `rename`, so the existence
        // check happens here. A race between the check and the rename would overwrite, which
        // is why the temp file's `create_new` above is the real mutual exclusion.
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(BlobError::AlreadyWritten);
        }
        tokio::fs::rename(&temp, &path).await?;

        let mut digest = <sha2::Sha256 as sha2::Digest>::new();
        sha2::Digest::update(&mut digest, bytes);
        let sha256: [u8; 32] = sha2::Digest::finalize(digest).into();
        Ok(Written {
            byte_size: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
            sha256,
        })
    }

    async fn get_inner(&self, key: &str) -> Result<Vec<u8>, BlobError> {
        Ok(tokio::fs::read(self.path_for(key)?).await?)
    }

    async fn delete_inner(&self, key: &str) -> Result<(), BlobError> {
        match tokio::fs::remove_file(self.path_for(key)?).await {
            Ok(()) => Ok(()),
            // Deleting what is not there is the state the caller wanted.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

/// Keeps objects in memory. For tests, and for a second implementation of the trait.
///
/// Worth having beyond convenience: a trait with one implementation is an assertion about
/// abstraction rather than a demonstration of it. This one shares no code with the filesystem
/// backend and passes the same tests, which is what makes the object-store claim credible.
#[derive(Debug, Default)]
pub struct MemoryBlobStore {
    objects: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
}

impl MemoryBlobStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Vec<u8>>> {
        // A panicking writer leaves the map intact: the data behind this lock is plain bytes
        // with no invariant a partial write could break, so recovering beats propagating.
        self.objects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl BlobStore for MemoryBlobStore {
    fn put<'a>(&'a self, key: &'a str, bytes: &'a [u8]) -> BlobFuture<'a, Written> {
        Box::pin(async move {
            // The same key validation as the filesystem backend. A test double that accepts
            // keys the real backend refuses would hide exactly the bug worth catching.
            FsBlobStore::new("/").path_for(key)?;
            let mut map = self.guard();
            if map.contains_key(key) {
                return Err(BlobError::AlreadyWritten);
            }
            map.insert(key.to_owned(), bytes.to_vec());
            let mut digest = <sha2::Sha256 as sha2::Digest>::new();
            sha2::Digest::update(&mut digest, bytes);
            Ok(Written {
                byte_size: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
                sha256: sha2::Digest::finalize(digest).into(),
            })
        })
    }

    fn get<'a>(&'a self, key: &'a str) -> BlobFuture<'a, Vec<u8>> {
        Box::pin(async move { self.guard().get(key).cloned().ok_or(BlobError::NotFound) })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BlobFuture<'a, ()> {
        Box::pin(async move {
            self.guard().remove(key);
            Ok(())
        })
    }
}

/// The storage key for an asset.
///
/// Sharded by the first two hex characters of the id. A single directory holding every object
/// is slow to enumerate and hits per-directory limits on some filesystems; two levels keep it
/// bounded without a deep tree. The id is a UUIDv7, whose leading characters are a timestamp,
/// so the shards fill in order rather than uniformly — acceptable, since the point is to cap
/// directory size rather than to distribute load.
#[must_use]
pub fn key_for(asset_id: uuid::Uuid) -> String {
    let hex = asset_id.simple().to_string();
    format!("{}/{}", &hex[..2], hex)
}

/// Whether a path lies inside a directory, used by tests and by startup checks.
#[must_use]
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let p = std::env::temp_dir().join(format!("hearth-blob-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&p).expect("mkdir");
        p
    }

    #[tokio::test]
    async fn bytes_round_trip_and_the_digest_is_computed_not_declared() {
        let root = temp_root();
        let store = FsBlobStore::new(&root);
        let key = key_for(uuid::Uuid::now_v7());

        let written = store.put(&key, b"hello world").await.expect("put");
        assert_eq!(written.byte_size, 11);
        // The known SHA-256 of "hello world".
        assert_eq!(
            hex::encode(written.sha256),
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
        assert_eq!(store.get(&key).await.expect("get"), b"hello world");

        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_second_write_to_the_same_key_is_refused_rather_than_overwriting() {
        let root = temp_root();
        let store = FsBlobStore::new(&root);
        let key = key_for(uuid::Uuid::now_v7());

        store.put(&key, b"original").await.expect("first");
        let err = store.put(&key, b"replacement").await.expect_err("second");
        assert!(matches!(err, BlobError::AlreadyWritten), "{err:?}");
        // And the original survives: a refused write must not have damaged it.
        assert_eq!(store.get(&key).await.expect("get"), b"original");

        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_key_that_would_escape_the_root_is_refused() {
        let root = temp_root();
        let store = FsBlobStore::new(&root);
        for key in [
            "../escape",
            "/etc/passwd",
            "ab/../../escape",
            "ab\\escape",
            "AB/CAPITALS",
            "ab//double",
            "ab/",
            "",
            "ab/nul\0byte",
        ] {
            let err = store.put(key, b"x").await.expect_err("should refuse {key}");
            assert!(matches!(err, BlobError::BadKey), "{key:?} gave {err:?}");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_missing_object_is_not_found_and_deleting_it_succeeds() {
        let root = temp_root();
        let store = FsBlobStore::new(&root);
        let key = key_for(uuid::Uuid::now_v7());
        assert!(matches!(
            store.get(&key).await.expect_err("missing"),
            BlobError::NotFound
        ));
        // Idempotent: the caller wanted it gone and it is gone.
        store.delete(&key).await.expect("delete missing");
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_deleted_object_is_gone_and_the_key_can_be_reused() {
        let root = temp_root();
        let store = FsBlobStore::new(&root);
        let key = key_for(uuid::Uuid::now_v7());
        store.put(&key, b"first").await.expect("put");
        store.delete(&key).await.expect("delete");
        assert!(store.get(&key).await.is_err());
        store.put(&key, b"second").await.expect("reuse");
        assert_eq!(store.get(&key).await.expect("get"), b"second");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn keys_are_sharded_and_stay_inside_the_root() {
        let id = uuid::Uuid::now_v7();
        let key = key_for(id);
        let hex = id.simple().to_string();
        assert_eq!(key, format!("{}/{}", &hex[..2], hex));
        let root = PathBuf::from("/var/hearth");
        assert!(is_within(&root, &root.join(&key)));
    }

    #[tokio::test]
    async fn a_partial_write_leaves_no_readable_object() {
        // The rename-into-place property, approached from the only angle a test can reach:
        // a `.partial` file left behind must not be served under the real key.
        let root = temp_root();
        let store = FsBlobStore::new(&root);
        let id = uuid::Uuid::now_v7();
        let key = key_for(id);
        let path = root.join(&key);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path.with_extension("partial"), b"half written").expect("write");

        assert!(matches!(
            store.get(&key).await.expect_err("not readable"),
            BlobError::NotFound
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    /// Runs the trait's contract against any backend.
    async fn conformance(store: &dyn BlobStore) {
        let key = key_for(uuid::Uuid::now_v7());
        let w = store.put(&key, b"contract").await.expect("put");
        assert_eq!(w.byte_size, 8);
        assert_eq!(store.get(&key).await.expect("get"), b"contract");
        assert!(matches!(
            store.put(&key, b"again").await.expect_err("no overwrite"),
            BlobError::AlreadyWritten
        ));
        assert_eq!(store.get(&key).await.expect("unchanged"), b"contract");
        store.delete(&key).await.expect("delete");
        assert!(matches!(
            store.get(&key).await.expect_err("gone"),
            BlobError::NotFound
        ));
        store.delete(&key).await.expect("delete is idempotent");
        assert!(matches!(
            store.put("../escape", b"x").await.expect_err("bad key"),
            BlobError::BadKey
        ));
    }

    #[tokio::test]
    async fn both_backends_satisfy_the_same_contract() {
        let root = temp_root();
        conformance(&FsBlobStore::new(&root)).await;
        conformance(&MemoryBlobStore::new()).await;
        std::fs::remove_dir_all(&root).ok();
    }
}
