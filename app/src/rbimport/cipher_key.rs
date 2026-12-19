//! Derive the SQLCipher page key of rekordbox's `master.db` once per database
//! salt (#198).
//!
//! With a passphrase, SQLCipher 4 runs PBKDF2-HMAC-SHA512 with 256,000
//! iterations on every open. A write-back opens the library and its copies
//! several times. Opening with the raw key and the file's own salt
//! (`x'<64 hex key><32 hex salt>'`) skips that work. SQLCipher derives the page
//! HMAC key from the encryption key in both cases, so the pages read and written
//! are the same. If the raw key does not open a file, the passphrase is used.
//! Nothing here changes a database, its cipher settings or its schema.
use super::MASTER_DB_KEY;
use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

/// SQLCipher 4's default, which rekordbox 6 and 7 use (measured in #197).
const KDF_ITERATIONS: u32 = 256_000;
const CACHE_LIMIT: usize = 32;

#[cfg(test)]
static RAW_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Measurements compare both ways of opening on the same build.
#[cfg(test)]
pub(crate) fn use_raw_keys(enabled: bool) {
    RAW_KEYS.store(enabled, std::sync::atomic::Ordering::SeqCst);
}

fn raw_keys_enabled() -> bool {
    #[cfg(test)]
    return RAW_KEYS.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(test))]
    true
}

/// HMAC-SHA512 with the key's inner and outer pads absorbed once.
struct Hmac {
    inner: Sha512,
    outer: Sha512,
}

impl Hmac {
    fn new(key: &[u8]) -> Self {
        let mut block = [0u8; 128];
        if key.len() > block.len() {
            block[..64].copy_from_slice(&Sha512::digest(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let pad = |byte: u8| {
            let mut h = Sha512::new();
            h.update(block.map(|b| b ^ byte));
            h
        };
        Self {
            inner: pad(0x36),
            outer: pad(0x5c),
        }
    }

    fn mac(&self, parts: &[&[u8]]) -> [u8; 64] {
        let mut inner = self.inner.clone();
        for part in parts {
            inner.update(part);
        }
        let mut outer = self.outer.clone();
        outer.update(inner.finalize());
        outer.finalize().into()
    }
}

/// The first 32 bytes of PBKDF2-HMAC-SHA512 (RFC 8018), which is one block.
fn pbkdf2_sha512_32(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let hmac = Hmac::new(password);
    let mut u = hmac.mac(&[salt, &1u32.to_be_bytes()]);
    let mut t = u;
    for _ in 1..iterations {
        u = hmac.mac(&[&u]);
        for (t, u) in t.iter_mut().zip(u) {
            *t ^= u;
        }
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&t[..32]);
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SQLCipher stores the salt in the first 16 bytes of the main file. A plain
/// SQLite file, a missing file or a file shorter than that has none.
fn salt_of(path: &Path) -> Option<[u8; 16]> {
    use std::io::Read;
    let mut salt = [0u8; 16];
    std::fs::File::open(path).ok()?.read_exact(&mut salt).ok()?;
    (&salt != b"SQLite format 3\0").then_some(salt)
}

/// `PRAGMA key` value with the raw key for this file's salt, derived once per salt.
fn raw_key(path: &Path) -> Option<String> {
    if !raw_keys_enabled() {
        return None;
    }
    let salt = salt_of(path)?;
    static CACHE: OnceLock<Mutex<HashMap<[u8; 16], [u8; 32]>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let cached = cache.lock().get(&salt).copied();
    let key = match cached {
        Some(key) => key,
        None => {
            // Derive outside the lock; two threads may both derive the same key once.
            let key = pbkdf2_sha512_32(MASTER_DB_KEY.as_bytes(), &salt, KDF_ITERATIONS);
            let mut cache = cache.lock();
            if cache.len() >= CACHE_LIMIT {
                cache.clear();
            }
            cache.insert(salt, key);
            key
        }
    };
    Some(format!("x'{}{}'", hex(&key), hex(&salt)))
}

/// Open an existing rekordbox database with its key. `setup` runs on the new
/// handle before the key, for settings such as the busy timeout. The raw key
/// is confirmed by reading the schema; otherwise the handle is reopened with
/// the passphrase, exactly as before (#198).
pub(crate) fn open(
    path: &Path,
    flags: OpenFlags,
    setup: impl Fn(&Connection) -> rusqlite::Result<()>,
) -> rusqlite::Result<Connection> {
    if let Some(raw) = raw_key(path) {
        let conn = Connection::open_with_flags(path, flags)?;
        setup(&conn)?;
        conn.pragma_update(None, "key", &raw)?;
        if conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })
            .is_ok()
        {
            return Ok(conn);
        }
    }
    let conn = Connection::open_with_flags(path, flags)?;
    setup(&conn)?;
    conn.pragma_update(None, "key", MASTER_DB_KEY)?;
    Ok(conn)
}

/// Create `path` for a copy of `like`, keyed with `like`'s raw key and salt
/// when it has one, so reopening the copy needs no further derivation. The
/// passphrase opens the copy as well. Without a salt this is the passphrase.
pub(crate) fn create_like(
    path: &Path,
    like: &Path,
    flags: OpenFlags,
    setup: impl Fn(&Connection) -> rusqlite::Result<()>,
) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, flags)?;
    setup(&conn)?;
    let key = raw_key(like).unwrap_or_else(|| MASTER_DB_KEY.to_owned());
    conn.pragma_update(None, "key", &key)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_hmac_sha512_matches_published_vectors() {
        // Test vectors for PBKDF2-HMAC-SHA512 ("password"/"salt"), the first 32 bytes.
        assert_eq!(
            hex(&pbkdf2_sha512_32(b"password", b"salt", 1)),
            "867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252"
        );
        assert_eq!(
            hex(&pbkdf2_sha512_32(b"password", b"salt", 2)),
            "e1d9c16aa681708a45f5c7c4e215ceb66e011a2e9f0040713f18aefdb866d53c"
        );
        assert_eq!(
            hex(&pbkdf2_sha512_32(b"password", b"salt", 4096)),
            "d197b1b33db0143e018b12f3d1d1479e6cdebdcc97c5c0f87f6902e072f457b5"
        );
    }

    fn encrypted(path: &Path) -> rusqlite::Result<()> {
        let c = Connection::open(path)?;
        c.pragma_update(None, "key", MASTER_DB_KEY)?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             CREATE TABLE djmdContent(ID TEXT PRIMARY KEY, Title TEXT);
             INSERT INTO djmdContent VALUES ('1','written with the passphrase');",
        )
    }

    #[test]
    fn the_raw_key_reads_and_writes_the_same_pages_as_the_passphrase() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("master.db");
        encrypted(&path)?;
        let raw = raw_key(&path).expect("an encrypted file has a salt");
        let salt: String = {
            let c = Connection::open(&path)?;
            c.pragma_update(None, "key", MASTER_DB_KEY)?;
            c.query_row("PRAGMA cipher_salt", [], |r| r.get(0))?
        };
        assert!(raw.ends_with(&format!("{salt}'")), "{raw} {salt}");
        // Read the WAL content with the raw key, then write with it.
        let c = Connection::open(&path)?;
        c.pragma_update(None, "key", &raw)?;
        let title: String = c.query_row("SELECT Title FROM djmdContent", [], |r| r.get(0))?;
        assert_eq!(title, "written with the passphrase");
        c.execute(
            "INSERT INTO djmdContent VALUES ('2','written with the raw key')",
            [],
        )?;
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        assert_eq!(
            c.query_row("PRAGMA cipher_integrity_check", [], |r| r
                .get::<_, Option<String>>(0))
                .ok()
                .flatten(),
            None
        );
        drop(c);
        // The passphrase still opens the file, and sees both rows.
        let c = Connection::open(&path)?;
        c.pragma_update(None, "key", MASTER_DB_KEY)?;
        assert_eq!(
            c.query_row("SELECT count(*) FROM djmdContent", [], |r| r
                .get::<_, i64>(0))?,
            2
        );
        assert_eq!(
            c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        Ok(())
    }

    #[test]
    fn plain_new_and_foreign_files_fall_back_to_the_passphrase_path() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let plain = dir.path().join("plain.db");
        Connection::open(&plain)?.execute_batch("CREATE TABLE t(x);")?;
        assert_eq!(raw_key(&plain), None);
        assert_eq!(raw_key(&dir.path().join("missing.db")), None);
        // A file encrypted with another passphrase has a salt, but the raw key
        // derived for rekordbox's passphrase does not open it.
        let other = dir.path().join("other.db");
        let c = Connection::open(&other)?;
        c.pragma_update(None, "key", "another passphrase")?;
        c.execute_batch("CREATE TABLE t(x);")?;
        drop(c);
        let opened = open(&other, OpenFlags::SQLITE_OPEN_READ_ONLY, |_| Ok(()))?;
        assert!(opened
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r
                .get::<_, i64>(0))
            .is_err());
        // The rekordbox file opens through the raw key with setup applied.
        let path = dir.path().join("master.db");
        encrypted(&path)?;
        let opened = open(&path, OpenFlags::SQLITE_OPEN_READ_WRITE, |c| {
            c.busy_timeout(std::time::Duration::ZERO)
        })?;
        assert_eq!(
            opened.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))?,
            0
        );
        assert_eq!(
            opened.query_row("SELECT count(*) FROM djmdContent", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }
}
