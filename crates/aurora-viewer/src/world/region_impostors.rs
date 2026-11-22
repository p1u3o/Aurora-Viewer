//! Versioned local cache of a neighbouring region baked into a decorative
//! impostor.
//!
//! This is a render cache, not an export: the file is sealed and named with
//! the installation's keyed name like every other file under
//! [`crate::cache`], never offered to the user as a file, and holds no asset
//! ids, object names or owner ids. No export permission filter is applied to
//! what it bakes (human decision, 2026-11-22).
//!
//! The payload is opaque here: the baker (a later module) decides what the
//! low-poly mesh and its colours look like. This module owns the envelope,
//! the key and the invalidation rules, all of which are pure logic and can
//! be tested without a viewer.
//!
//! The files live in the existing `objects` folder of the store with their
//! own extension: the rolling cache's size limit and Clear Cache already
//! cover them, and the Resource Monitor keeps naming that folder.

use aurora_net::RegionHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Folder of the disk store these files share with the object-update cache.
const FOLDER: &str = "objects";
/// Extension that tells a cached region apart from an object-update file.
const EXT: &str = "ric";

const MAGIC: &[u8; 4] = b"ARIC";
pub const VERSION: u32 = 1;

/// Magic (4), version (4), region id (16), handle (8), grid hash (8),
/// region size x and y (4 + 4), capture time in Unix milliseconds (8),
/// triangle count (4), payload length (4).
const HEADER: usize = 4 + 4 + 16 + 8 + 8 + 4 + 4 + 8 + 4 + 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakedRegion {
    /// The region's id from RegionHandshake; nil in the demo and on grids
    /// that do not send one, where the handle and grid identify it instead.
    pub region_id: Uuid,
    pub handle: RegionHandle,
    /// Hash of the grid, so a region of one grid cannot be shown on another.
    pub grid_hash: u64,
    pub size: (u32, u32),
    /// When the snapshot was taken, Unix milliseconds.
    pub captured_ms: u64,
    pub triangles: u32,
    /// The baked geometry, opaque to this module.
    pub payload: Vec<u8>,
}

/// A stable hash of the grid's name: FNV-1a over its bytes. Only equality
/// matters, and the name itself is not written into the cache.
pub fn grid_hash(grid: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in grid.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// The store key of a region. Its id is used when the region sent one;
/// otherwise the grid and handle make a stable id. A nil region id must not
/// collide with a real one, so the derived value keeps the handle in its low
/// bits and the grid hash in its high bits.
pub fn cache_key(region_id: Uuid, handle: RegionHandle, grid_hash: u64) -> Uuid {
    if !region_id.is_nil() {
        return region_id;
    }
    Uuid::from_u128(((grid_hash as u128) << 64) | handle as u128)
}

impl BakedRegion {
    /// A snapshot taken now. The baker calls this once its payload is ready.
    pub fn new(region_id: Uuid, handle: RegionHandle, grid_hash: u64, size: (u32, u32), triangles: u32, payload: Vec<u8>) -> Self {
        Self {
            region_id,
            handle,
            grid_hash,
            size,
            captured_ms: now_ms(),
            triangles,
            payload,
        }
    }

    pub fn key(&self) -> Uuid {
        cache_key(self.region_id, self.handle, self.grid_hash)
    }

    /// Whether this snapshot still describes the region now connected:
    /// a new id (a region restart), a different handle, grid or size
    /// invalidates it. The baker refreshes those files.
    pub fn is_for(&self, region_id: Uuid, handle: RegionHandle, grid_hash: u64, size: (u32, u32)) -> bool {
        self.region_id == region_id && self.handle == handle && self.grid_hash == grid_hash && self.size == size
    }

    pub fn captured_at(&self) -> Option<SystemTime> {
        UNIX_EPOCH.checked_add(Duration::from_millis(self.captured_ms))
    }

    /// How old the snapshot is at `now`, or `None` if its clock is unusable.
    pub fn age_at(&self, now: SystemTime) -> Option<Duration> {
        now.duration_since(self.captured_at()?).ok()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn take_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn take_u64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// The bytes of a sealed cache file. A version we do not know, a truncated
/// header and a damaged payload are all misses: the region is rebaked.
pub fn encode(region: &BakedRegion) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + region.payload.len());
    out.extend_from_slice(MAGIC);
    put_u32(&mut out, VERSION);
    out.extend_from_slice(region.region_id.as_bytes());
    put_u64(&mut out, region.handle);
    put_u64(&mut out, region.grid_hash);
    put_u32(&mut out, region.size.0);
    put_u32(&mut out, region.size.1);
    put_u64(&mut out, region.captured_ms);
    put_u32(&mut out, region.triangles);
    put_u32(&mut out, region.payload.len() as u32);
    out.extend_from_slice(&region.payload);
    out
}

pub fn decode(bytes: &[u8]) -> Option<BakedRegion> {
    if bytes.len() < HEADER || bytes.get(..4) != Some(MAGIC.as_slice()) || take_u32(bytes, 4)? != VERSION {
        return None;
    }
    let region_id = Uuid::from_slice(bytes.get(8..24)?).ok()?;
    let handle = take_u64(bytes, 24)?;
    let grid_hash = take_u64(bytes, 32)?;
    let size = (take_u32(bytes, 40)?, take_u32(bytes, 44)?);
    let captured_ms = take_u64(bytes, 48)?;
    let triangles = take_u32(bytes, 56)?;
    let len = take_u32(bytes, 60)? as usize;
    let end = HEADER.checked_add(len)?;
    if bytes.len() != end || size.0 == 0 || size.1 == 0 {
        return None;
    }
    Some(BakedRegion {
        region_id,
        handle,
        grid_hash,
        size,
        captured_ms,
        triangles,
        payload: bytes.get(HEADER..end)?.to_vec(),
    })
}

pub fn path(store: &Path, key: Uuid) -> PathBuf {
    crate::cache::path(store, FOLDER, &key, EXT)
}

pub fn load(store: &Path, key: Uuid) -> Option<BakedRegion> {
    decode(&crate::cache::read(path(store, key)).ok()?)
}

pub fn save(store: &Path, region: &BakedRegion) -> std::io::Result<()> {
    let file = path(store, region.key());
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::cache::write(file, &encode(region))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(payload: &[u8]) -> BakedRegion {
        BakedRegion {
            region_id: Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0),
            handle: 0x0100_0000_0002_0000,
            grid_hash: grid_hash("https://grid.example/"),
            size: (256, 256),
            captured_ms: 1_700_000_000_123,
            triangles: 1234,
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn a_new_snapshot_stamps_the_capture_time() {
        let region = BakedRegion::new(Uuid::nil(), 7, 9, (256, 256), 3, vec![1, 2, 3]);
        assert_eq!(region.payload, vec![1, 2, 3]);
        assert_eq!(region.triangles, 3);
        assert!(region.captured_at().is_some());
        assert_eq!(region.key(), cache_key(Uuid::nil(), 7, 9));
    }

    #[test]
    fn a_snapshot_round_trips_through_its_envelope() {
        let region = sample(&[1, 2, 3, 4, 0, 255]);
        let bytes = encode(&region);
        assert_eq!(bytes.len(), HEADER + 6);
        assert_eq!(decode(&bytes), Some(region));
    }

    #[test]
    fn an_empty_payload_is_a_valid_snapshot() {
        let region = sample(&[]);
        assert_eq!(decode(&encode(&region)), Some(region));
    }

    #[test]
    fn bad_magic_version_or_length_is_a_miss() {
        let mut region = sample(&[7; 16]);
        let mut bytes = encode(&region);
        bytes[0] = b'X';
        assert_eq!(decode(&bytes), None, "foreign magic");

        let bytes = encode(&region);
        let mut wrong = bytes.clone();
        wrong[4] = (VERSION + 1) as u8;
        assert_eq!(decode(&wrong), None, "newer version");

        let mut short = bytes.clone();
        short.pop();
        assert_eq!(decode(&short), None, "truncated payload");

        let mut long = bytes;
        long.push(0);
        assert_eq!(decode(&long), None, "trailing byte");

        region.size.1 = 0;
        assert_eq!(decode(&encode(&region)), None, "no region size");
    }

    #[test]
    fn the_key_is_the_region_id_or_a_stable_id_from_grid_and_handle() {
        let region = sample(&[]);
        assert_eq!(region.key(), region.region_id);

        let nil = Uuid::nil();
        let a = cache_key(nil, 42, grid_hash("grid one"));
        assert_eq!(a, cache_key(nil, 42, grid_hash("grid one")), "stable");
        assert_ne!(a, cache_key(nil, 43, grid_hash("grid one")), "another region");
        assert_ne!(a, cache_key(nil, 42, grid_hash("grid two")), "another grid");
        assert_ne!(a, region.region_id, "a derived id is not a real region id");
    }

    #[test]
    fn a_new_id_grid_handle_or_size_invalidates_the_snapshot() {
        let region = sample(&[]);
        let g = region.grid_hash;
        assert!(region.is_for(region.region_id, region.handle, g, region.size));
        assert!(!region.is_for(Uuid::new_v4(), region.handle, g, region.size));
        assert!(!region.is_for(region.region_id, region.handle + 1, g, region.size));
        assert!(!region.is_for(region.region_id, region.handle, g + 1, region.size));
        assert!(!region.is_for(region.region_id, region.handle, g, (512, 256)));
    }

    #[test]
    fn the_age_uses_the_capture_time_and_handles_a_bad_clock() {
        let region = sample(&[]);
        let at = region.captured_at().expect("a valid capture time");
        assert_eq!(region.age_at(at + Duration::from_secs(30)), Some(Duration::from_secs(30)));
        assert_eq!(region.age_at(at - Duration::from_secs(1)), None);

        let mut broken = region;
        broken.captured_ms = u64::MAX;
        assert_eq!(broken.captured_at(), None);
        assert_eq!(broken.age_at(SystemTime::now()), None);
    }

    #[test]
    fn saving_and_loading_goes_through_the_sealed_store() {
        let dir = std::env::temp_dir().join(format!("aurora-region-impostor-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a temporary store");
        let region = sample(b"baked mesh".as_slice());
        let key = region.key();

        assert_eq!(load(&dir, key), None, "nothing cached yet");
        save(&dir, &region).expect("save the snapshot");
        assert_eq!(load(&dir, key), Some(region));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
