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

// ── Baker: terrain and static objects into a low-poly mesh payload ──
//
// The baker reduces a connected region to a decorative mesh: the terrain
// sampled on a coarse grid, coloured by its composition value, plus one box
// per static object near the ground, coloured by its face colour — and the
// decimated low LOD of mesh objects whose asset sits in the local cache,
// coloured per submesh by its face colour. Meshes keep no texture, UV,
// material or id: the asset id only fetches, the payload only holds vertex
// colours, so the 2026-11-22 no-export-filter decision covers decimated mesh
// vertices under these exact constraints (lossy, non-reconstructible, never a
// user-facing file). All inputs are owned snapshots, so the bake runs on a
// worker thread and only touches the disk once it is done.

use super::objects::{ObjKey, Object, ObjectStore};
use super::terrain::{Composition, Heightmap};
use aurora_prim::params::{LL_PCODE_LEGACY_AVATAR, LL_PCODE_VOLUME};
use glam::{Quat, Vec3};

/// How a neighbouring region is reduced to a decorative mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeParams {
    /// Terrain samples every N metres (4: a 256 m region becomes 65 x 65).
    /// Doubled while the terrain alone would take over half the budget.
    pub terrain_step: u32,
    /// Never more triangles than this in the finished mesh.
    pub max_tris: u32,
    /// Objects further than this above or below the ground are left out:
    /// skyboxes and deep pits are not the ground's neighbourhood.
    pub ground_band: f32,
    /// Never more object boxes than this; the biggest stay.
    pub max_objects: usize,
    /// Triangles of decimated mesh geometry per object (stride-decimated low
    /// LOD, biggest objects first); boxes keep whatever the meshes leave of
    /// the object half of `max_tris`.
    pub mesh_tris_per_object: u32,
}

impl Default for BakeParams {
    fn default() -> Self {
        Self {
            terrain_step: 4,
            max_tris: 40_000,
            ground_band: 100.0,
            max_objects: 512,
            mesh_tris_per_object: 150,
        }
    }
}

/// Within this distance of the agent a region bakes full detail; past it a
/// coarse mesh is plenty, and the sweep reaches regions the agent may never
/// walk to.
pub const LOD_FULL_DISTANCE_M: f32 = 384.0;

/// Bake parameters for a region this far from the agent: full detail up
/// close, a quarter of the triangles and an 8 m terrain step past
/// `LOD_FULL_DISTANCE_M`. The ground band never changes: far skyboxes stay
/// out at any distance.
pub fn lod_params(distance_m: f32) -> BakeParams {
    if distance_m <= LOD_FULL_DISTANCE_M {
        BakeParams::default()
    } else {
        BakeParams {
            terrain_step: 8,
            max_tris: 10_000,
            ground_band: BakeParams::default().ground_band,
            max_objects: 128,
            mesh_tris_per_object: 40,
        }
    }
}

/// One static object as the baker sees it: an owned snapshot, so the bake
/// can run on a worker after the scene moved on. The colour is the prim's
/// face colour, never a texture or material id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeBox {
    pub position: [f32; 3],
    /// glam order (x, y, z, w).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub color: [f32; 4],
}

/// One mesh object as the baker sees it: owned decoded low-LOD faces plus the
/// face colour of each submesh (index-aligned, clamped to the last entry).
/// The mesh asset id fetched the faces and never enters the payload.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeMesh {
    pub position: [f32; 3],
    /// glam order (x, y, z, w).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub colors: Vec<[f32; 4]>,
    pub faces: Vec<aurora_assets::mesh::MeshFace>,
}

/// Everything a bake needs, owned: heights row by row, the composition of
/// the RegionHandshake, and the object snapshots of `snapshot_object`.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeRequest {
    pub region_id: Uuid,
    pub handle: RegionHandle,
    pub grid_hash: u64,
    pub size: (u32, u32),
    pub heights: Vec<f32>,
    pub comp_start: [f32; 4],
    pub comp_range: [f32; 4],
    pub origin: (f64, f64),
    pub water_height: f32,
    pub boxes: Vec<BakeBox>,
    pub meshes: Vec<BakeMesh>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakedVert {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [u8; 4],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakedMesh {
    pub verts: Vec<BakedVert>,
    pub indices: Vec<u32>,
}

impl BakedMesh {
    pub fn triangles(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }
}

/// First byte of every payload: the mesh layout below. The envelope's
/// version stays the cache generation; this one lets a new layout refuse an
/// old payload without touching it.
pub const PAYLOAD_VERSION: u8 = 2;

/// A normal packed octahedrally into two bytes: under half a degree off,
/// against 12 bytes as floats.
pub fn oct_encode(n: [f32; 3]) -> [u8; 2] {
    let l = (n[0].abs() + n[1].abs() + n[2].abs()).max(1e-9);
    let (mut x, mut y) = (n[0] / l, n[1] / l);
    if n[2] < 0.0 {
        // reflect the lower hemisphere onto the upper octahedron
        let (ox, oy) = (x, y);
        x = (1.0 - oy.abs()).copysign(ox);
        y = (1.0 - ox.abs()).copysign(oy);
    }
    [
        ((x * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((y * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

pub fn oct_decode(packed: [u8; 2]) -> [f32; 3] {
    let f = [(packed[0] as f32 / 255.0) * 2.0 - 1.0, (packed[1] as f32 / 255.0) * 2.0 - 1.0];
    let mut n = [f[0], f[1], 1.0 - f[0].abs() - f[1].abs()];
    if n[2] < 0.0 {
        let (ox, oy) = (n[0], n[1]);
        n[0] = (1.0 - oy.abs()).copysign(ox);
        n[1] = (1.0 - ox.abs()).copysign(oy);
    }
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
    [n[0] / l, n[1] / l, n[2] / l]
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn take_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// Payload layout, all little-endian: version (1), the position bounds
/// min (12) and max (12), vertex count (4), index count (4), then per
/// vertex position as u16 within the bounds (6), octahedral normal (2)
/// and colour (4), then the indices (4 each). Positions quantize to ~4 mm
/// on a 256 m region; colours ride through exactly.
pub fn encode_mesh(mesh: &BakedMesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(33 + mesh.verts.len() * 12 + mesh.indices.len() * 4);
    out.push(PAYLOAD_VERSION);
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for v in &mesh.verts {
        for k in 0..3 {
            lo[k] = lo[k].min(v.pos[k]);
            hi[k] = hi[k].max(v.pos[k]);
        }
    }
    if mesh.verts.is_empty() {
        lo = [0.0; 3];
        hi = [0.0; 3];
    }
    for x in lo {
        out.extend_from_slice(&x.to_le_bytes());
    }
    for x in hi {
        out.extend_from_slice(&x.to_le_bytes());
    }
    put_u32(&mut out, mesh.verts.len() as u32);
    put_u32(&mut out, mesh.indices.len() as u32);
    for v in &mesh.verts {
        for k in 0..3 {
            let extent = hi[k] - lo[k];
            // A flat axis quantizes to its one value exactly.
            let q = if extent <= 0.0 {
                0
            } else {
                ((v.pos[k] - lo[k]) / extent * 65535.0).round().clamp(0.0, 65535.0) as u16
            };
            put_u16(&mut out, q);
        }
        out.extend_from_slice(&oct_encode(v.normal));
        out.extend_from_slice(&v.color);
    }
    for i in &mesh.indices {
        out.extend_from_slice(&i.to_le_bytes());
    }
    out
}

pub fn decode_mesh(bytes: &[u8]) -> Option<BakedMesh> {
    if bytes.first() != Some(&PAYLOAD_VERSION) || bytes.len() < 33 {
        return None;
    }
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    let mut at = 1;
    for x in &mut lo {
        *x = f32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
        at += 4;
    }
    for x in &mut hi {
        *x = f32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
        at += 4;
    }
    if lo.iter().chain(hi.iter()).any(|x| !x.is_finite()) {
        return None;
    }
    let verts = take_u32(bytes, at)? as usize;
    let indices = take_u32(bytes, at + 4)? as usize;
    at += 8;
    if bytes.len() != at + verts * 12 + indices * 4 || verts == 0 && indices != 0 {
        return None;
    }
    let mut mesh = BakedMesh {
        verts: Vec::with_capacity(verts),
        indices: Vec::with_capacity(indices),
    };
    for _ in 0..verts {
        let mut pos = [0.0; 3];
        for k in 0..3 {
            let q = take_u16(bytes, at)? as f32;
            at += 2;
            pos[k] = lo[k] + q * (hi[k] - lo[k]) / 65535.0;
        }
        let packed = [bytes.get(at).copied()?, bytes.get(at + 1).copied()?];
        at += 2;
        let mut color = [0; 4];
        color.copy_from_slice(bytes.get(at..at + 4)?);
        at += 4;
        mesh.verts.push(BakedVert {
            pos,
            normal: oct_decode(packed),
            color,
        });
    }
    for _ in 0..indices {
        mesh.indices.push(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        at += 4;
    }
    if !mesh.indices.len().is_multiple_of(3) || mesh.indices.iter().any(|&i| i as usize >= verts) {
        return None;
    }
    Some(mesh)
}

/// Whether this object bakes to a box at all: a volume or tree the simulator
/// holds still, not an avatar, an attachment, a flexi, a client preview or
/// anything with a degenerate or absurd size. Moving objects would freeze
/// mid-air in a static snapshot, so they stay out.
fn bakeable_shape(o: &Object) -> bool {
    o.pcode != LL_PCODE_LEGACY_AVATAR
        && !o.is_attachment()
        && !o.is_flexible()
        && !o.is_client_preview()
        && !o.extrapolates()
        && o.rotation.is_finite()
        && o.position.is_finite()
        && o.scale.is_finite()
        && o.scale.min_element() > 0.0
        && o.scale.max_element() <= 1024.0
}

/// The world transform of an object, following its parent chain (children
/// arrive parent-relative). A broken chain bakes nothing rather than a box
/// in the wrong place.
fn world_transform(store: &ObjectStore, idx: usize) -> Option<(Vec3, Quat)> {
    let first = store.get(idx)?;
    let mut pos = first.position;
    let mut rot = first.rotation;
    let mut cur = first;
    for _ in 0..32 {
        if cur.parent_id == 0 {
            return Some((pos, rot));
        }
        let key = ObjKey {
            region: cur.parent_region,
            local_id: cur.parent_id,
        };
        let parent = store.get(store.index_of(&key)?)?;
        pos = parent.position + parent.rotation * pos;
        rot = (parent.rotation * rot).normalize();
        cur = parent;
    }
    None
}

/// Where one object stands for the baker: its world placement, or `None`
/// when it bakes to nothing (filtered out, misplaced, or further than `band`
/// above or below the ground it stands on).
fn placement(store: &ObjectStore, idx: usize, hm: &Heightmap, band: f32) -> Option<(Vec3, Quat)> {
    let o = store.get(idx)?;
    if !bakeable_shape(o) {
        return None;
    }
    let (pos, rot) = world_transform(store, idx)?;
    if !pos.is_finite() {
        return None;
    }
    if (pos.z - hm.sample(pos.x, pos.y)).abs() > band {
        return None;
    }
    Some((pos, rot))
}

/// The snapshot of one object for the baker, or `None` when it bakes to
/// nothing (see `placement`). Mesh objects keep their box here: the request
/// builder snapshots the cached ones as meshes first and only asks for the
/// boxes of the rest.
pub fn snapshot_object(store: &ObjectStore, idx: usize, hm: &Heightmap, band: f32) -> Option<BakeBox> {
    let o = store.get(idx)?;
    let (pos, rot) = placement(store, idx, hm, band)?;
    // Trees carry no texture entry: a fixed leaf green reads as vegetation.
    // Anything else keeps its face colour, which is a plain colour, not an
    // asset id.
    let color = if o.pcode == LL_PCODE_VOLUME {
        o.visual_texture_face(0).color
    } else if o.is_tree() {
        [0.25, 0.4, 0.18, 1.0]
    } else {
        return None;
    };
    Some(BakeBox {
        position: pos.to_array(),
        rotation: rot.to_array(),
        scale: o.scale.to_array(),
        color,
    })
}

/// Biggest mesh cache file the baker opens: low LODs are small, and anything
/// larger falls back to its box. Bounds the snapshot thread's reads for a
/// downtown region.
const MAX_MESH_FILE_BYTES: u64 = 1024 * 1024;
/// Most mesh snapshots per bake request, biggest objects first: bounds the
/// snapshot thread's reads, and the triangle budget keeps about this many
/// anyway. The rest fall back to their boxes.
pub const MAX_MESH_SNAPSHOTS: usize = 128;
/// Most triangles decoded per mesh object: the stride pass keeps a tenth of
/// this at most, so decoding more only burns time.
const MAX_MESH_DECODE_TRIS: usize = 2048;

/// The parts of a mesh cache file, by their start in the asset: a whole asset
/// is one part at zero. Mirrors `scene::mesh_bytes` (canonical there), failing
/// safe — any mismatch bakes the object's box — without depending on the scene.
fn mesh_cache_sections(file: &[u8]) -> Option<Vec<(u64, &[u8])>> {
    const MAGIC: &[u8; 4] = b"AMSH";
    if !file.starts_with(MAGIC) {
        return (!file.is_empty()).then(|| vec![(0, file)]);
    }
    let mut at = MAGIC.len() + 1;
    let take = |at: &mut usize, n: usize| -> Option<&[u8]> {
        let bytes = file.get(*at..at.checked_add(n)?)?;
        *at += n;
        Some(bytes)
    };
    if file.get(MAGIC.len()) != Some(&1) {
        return None;
    }
    let mut count = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?) as usize;
    if count == 0 || count > 64 {
        return None;
    }
    let mut parts = Vec::with_capacity(count);
    while count > 0 {
        count -= 1;
        let start = u64::from_le_bytes(take(&mut at, 8)?.try_into().ok()?);
        let len = u64::from_le_bytes(take(&mut at, 8)?.try_into().ok()?) as usize;
        parts.push((start, take(&mut at, len)?));
    }
    Some(parts)
}

/// The snapshot of one mesh object for the baker: the decoded low LOD from
/// the local mesh cache, or `None` when the object is not a mesh, its asset
/// is missing, or anything about the file looks off — the caller then bakes
/// its box. The asset id fetches the bytes and never leaves this function.
pub fn snapshot_mesh(store: &ObjectStore, idx: usize, hm: &Heightmap, band: f32, mesh_dir: &std::path::Path) -> Option<BakeMesh> {
    use aurora_assets::mesh::{decode_mesh_lod, parse_mesh_header};
    let o = store.get(idx)?;
    let sculpt = o.visual_volume().sculpt.filter(|s| s.is_mesh())?;
    if sculpt.texture.is_nil() {
        return None;
    }
    let (pos, rot) = placement(store, idx, hm, band)?;
    let path = crate::cache::path(mesh_dir, "mesh", &sculpt.texture, "mesh");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_MESH_FILE_BYTES) {
        return None;
    }
    let file = crate::cache::read(&path).ok()?;
    let parts = mesh_cache_sections(&file)?;
    let first = parts.iter().find(|(start, _)| *start == 0)?.1;
    let header = parse_mesh_header(first).ok()?;
    // Low or lowest only: a bake never fetches medium or high.
    let lod = header.actual_lod(1)?;
    if lod > 1 {
        return None;
    }
    let (start, len) = header.lods[lod]?;
    if len == 0 {
        return None;
    }
    let section = parts.iter().find_map(|(s, p)| {
        let s = *s as usize;
        (s <= start && s + p.len() >= start + len).then(|| &p[start - s..start - s + len])
    })?;
    let faces = decode_mesh_lod(section).ok()?;
    let mut kept = Vec::new();
    let mut tris = 0;
    for face in faces {
        let face_tris = face.indices.len() / 3;
        if face_tris == 0 || face.positions.is_empty() {
            continue;
        }
        if tris + face_tris > MAX_MESH_DECODE_TRIS {
            break;
        }
        tris += face_tris;
        kept.push(face);
    }
    if kept.is_empty() {
        return None;
    }
    let mut colors = Vec::with_capacity(kept.len());
    for i in 0..kept.len() {
        colors.push(o.visual_texture_face(i).color);
    }
    Some(BakeMesh {
        position: pos.to_array(),
        rotation: rot.to_array(),
        scale: o.scale.to_array(),
        colors,
        faces: kept,
    })
}

fn to_u8_channel(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Approximate bands of the composition's four detail layers. The impostor
/// carries no textures, so these stand in for them; close enough to read the
/// ground, deliberately not a copy of any texture.
const BAND_COLORS: [[f32; 3]; 4] = [[0.55, 0.50, 0.32], [0.32, 0.46, 0.20], [0.38, 0.30, 0.22], [0.45, 0.45, 0.47]];

/// Drowned ground turns murky blue-green with depth.
const WATER_COLOR: [f32; 3] = [0.10, 0.23, 0.30];

fn terrain_color(comp: &Composition, hm: &Heightmap, water: f32, x: f32, y: f32, h: f32) -> [u8; 4] {
    let c = comp.value(hm, x, y, h).clamp(0.0, 3.0);
    let i = (c.floor() as usize).min(2);
    let f = c - i as f32;
    let mut rgb = [0.0; 3];
    for k in 0..3 {
        rgb[k] = BAND_COLORS[i][k] + (BAND_COLORS[i + 1][k] - BAND_COLORS[i][k]) * f;
    }
    if h < water {
        let t = ((water - h) / 4.0).clamp(0.0, 0.8);
        for k in 0..3 {
            rgb[k] += (WATER_COLOR[k] - rgb[k]) * t;
        }
    }
    [to_u8_channel(rgb[0]), to_u8_channel(rgb[1]), to_u8_channel(rgb[2]), 255]
}

/// One-metre axial stencil through the clamped heightmap: coarser than the
/// scene's four-metre diagonal stencil, fine for a distant impostor.
fn terrain_normal(hm: &Heightmap, x: i32, y: i32) -> [f32; 3] {
    let dx = (hm.height(x + 1, y) - hm.height(x - 1, y)) * 0.5;
    let dy = (hm.height(x, y + 1) - hm.height(x, y - 1)) * 0.5;
    Vec3::new(-dx, -dy, 1.0).normalize_or_zero().to_array()
}

/// How far the edge skirt hangs below the ground: it hides the cracks
/// where the coarse edge meets the live ground next door.
pub const SKIRT_DEPTH: f32 = 5.0;

/// The terrain on a coarse grid: `step` metres between samples, the far edge
/// pinned to the region's last height so no strip is left out when the step
/// does not divide the size, and a skirt below every boundary edge so the
/// cracks against the live ground next door read as ground, not sky.
pub fn bake_terrain(hm: &Heightmap, comp: &Composition, water: f32, step: u32) -> BakedMesh {
    if hm.size_x == 0 || hm.size_y == 0 {
        return BakedMesh::default();
    }
    let step = step.max(1);
    let mut xs = Vec::new();
    let mut x = 0;
    while x < hm.size_x - 1 {
        xs.push(x);
        x += step;
    }
    xs.push(hm.size_x - 1);
    let mut ys = Vec::new();
    let mut y = 0;
    while y < hm.size_y - 1 {
        ys.push(y);
        y += step;
    }
    ys.push(hm.size_y - 1);
    let (nx, ny) = (xs.len() as u32, ys.len() as u32);
    let mut mesh = BakedMesh {
        verts: Vec::with_capacity((nx * ny) as usize),
        indices: Vec::with_capacity((nx.saturating_sub(1) * ny.saturating_sub(1) * 6) as usize),
    };
    for gy in 0..ny {
        for gx in 0..nx {
            let x = xs[gx as usize] as f32;
            let y = ys[gy as usize] as f32;
            let h = hm.sample(x, y);
            mesh.verts.push(BakedVert {
                pos: [x, y, h],
                normal: terrain_normal(hm, x as i32, y as i32),
                color: terrain_color(comp, hm, water, x, y, h),
            });
        }
    }
    for gy in 0..ny.saturating_sub(1) {
        for gx in 0..nx.saturating_sub(1) {
            let a = gy * nx + gx;
            let b = a + 1;
            let c = a + nx;
            let d = c + 1;
            mesh.indices.extend_from_slice(&[a, b, d, a, d, c]);
        }
    }
    if nx >= 2 && ny >= 2 {
        // Each border walked with the inside on the left, so (edge, skirt,
        // edge) winds outward.
        let borders: Vec<(Vec<(u32, u32)>, [f32; 3])> = vec![
            ((0..nx).map(|gx| (gx, 0)).collect(), [0.0, -1.0, 0.0]),
            ((0..nx).map(|gx| (nx - 1 - gx, ny - 1)).collect(), [0.0, 1.0, 0.0]),
            ((0..ny).map(|gy| (0, ny - 1 - gy)).collect(), [-1.0, 0.0, 0.0]),
            ((0..ny).map(|gy| (nx - 1, gy)).collect(), [1.0, 0.0, 0.0]),
        ];
        let mut skirt_of: Vec<Option<u32>> = vec![None; mesh.verts.len()];
        let mut skirt = |mesh: &mut BakedMesh, at: u32, normal: [f32; 3]| -> u32 {
            if let Some(s) = skirt_of[at as usize] {
                return s;
            }
            let edge = mesh.verts[at as usize];
            let s = mesh.verts.len() as u32;
            mesh.verts.push(BakedVert {
                pos: [edge.pos[0], edge.pos[1], edge.pos[2] - SKIRT_DEPTH],
                normal,
                color: edge.color,
            });
            skirt_of[at as usize] = Some(s);
            s
        };
        for (line, normal) in borders {
            for pair in line.windows(2) {
                let (e0, e1) = (pair[0].1 * nx + pair[0].0, pair[1].1 * nx + pair[1].0);
                let (s0, s1) = (skirt(&mut mesh, e0, normal), skirt(&mut mesh, e1, normal));
                mesh.indices.extend_from_slice(&[e0, s1, e1, e0, s0, s1]);
            }
        }
    }
    mesh
}

const BOX_CORNERS: [[f32; 3]; 8] = [
    [-0.5, -0.5, -0.5],
    [0.5, -0.5, -0.5],
    [0.5, 0.5, -0.5],
    [-0.5, 0.5, -0.5],
    [-0.5, -0.5, 0.5],
    [0.5, -0.5, 0.5],
    [0.5, 0.5, 0.5],
    [-0.5, 0.5, 0.5],
];

/// Each face with its corners wound counter-clockwise from outside, so the
/// triangle normal agrees with the face normal.
const BOX_FACES: [([usize; 4], [f32; 3]); 6] = [
    ([1, 2, 6, 5], [1.0, 0.0, 0.0]),
    ([0, 4, 7, 3], [-1.0, 0.0, 0.0]),
    ([3, 7, 6, 2], [0.0, 1.0, 0.0]),
    ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
    ([4, 5, 6, 7], [0.0, 0.0, 1.0]),
    ([0, 3, 2, 1], [0.0, 0.0, -1.0]),
];

fn push_box(mesh: &mut BakedMesh, b: &BakeBox) {
    let pos = Vec3::from_array(b.position);
    let rot = Quat::from_array(b.rotation).normalize();
    let scale = Vec3::from_array(b.scale);
    let color = [
        to_u8_channel(b.color[0]),
        to_u8_channel(b.color[1]),
        to_u8_channel(b.color[2]),
        to_u8_channel(b.color[3]),
    ];
    for (corners, n) in BOX_FACES {
        let base = mesh.verts.len() as u32;
        let normal = (rot * Vec3::from_array(n)).to_array();
        for c in corners {
            let p = pos + rot * (Vec3::from_array(BOX_CORNERS[c]) * scale);
            mesh.verts.push(BakedVert {
                pos: p.to_array(),
                normal,
                color,
            });
        }
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

fn box_volume(b: &BakeBox) -> f32 {
    (b.scale[0] * b.scale[1] * b.scale[2]).abs()
}

fn mesh_volume(m: &BakeMesh) -> f32 {
    (m.scale[0] * m.scale[1] * m.scale[2]).abs()
}

/// Append a decimated mesh object: every Nth triangle of each submesh, within
/// `budget` triangles for the object, in world space with the submesh's face
/// colour. Asset normals ride along when present, else the world's geometric
/// normal. Unused vertices stay out. Returns the triangles added.
fn push_mesh(mesh: &mut BakedMesh, m: &BakeMesh, budget: u32) -> u32 {
    if budget == 0 {
        return 0;
    }
    let pos = Vec3::from_array(m.position);
    let rot = Quat::from_array(m.rotation).normalize();
    let scale = Vec3::from_array(m.scale);
    if !rot.is_finite() || !scale.is_finite() || scale.min_element() <= 0.0 {
        return 0;
    }
    let total: usize = m.faces.iter().map(|f| f.indices.len() / 3).sum();
    if total == 0 {
        return 0;
    }
    let fallback_color = [1.0f32; 4];
    let mut added = 0u32;
    for (face_no, face) in m.faces.iter().enumerate() {
        if added >= budget {
            break;
        }
        let face_tris = face.indices.len() / 3;
        if face_tris == 0 {
            continue;
        }
        // Proportional share of the object budget, at least one triangle.
        let keep = (budget as usize * face_tris / total.max(1)).max(1).min(face_tris);
        let stride = face_tris.div_ceil(keep).max(1);
        let face_color = m.colors.get(face_no).or(m.colors.last()).copied().unwrap_or(fallback_color);
        let color = [
            to_u8_channel(face_color[0]),
            to_u8_channel(face_color[1]),
            to_u8_channel(face_color[2]),
            to_u8_channel(face_color[3]),
        ];
        let world_of = |index: u16| pos + rot * (Vec3::from_array(face.positions[index as usize]) * scale);
        if face.normals.len() == face.positions.len() {
            // Smooth: share vertices, rotate the asset normals.
            let mut remap: Vec<Option<u32>> = vec![None; face.positions.len()];
            for tri in face.indices.as_chunks::<3>().0.iter().step_by(stride) {
                if added >= budget {
                    break;
                }
                let mut vs = [0u32; 3];
                for (k, index) in tri.iter().enumerate() {
                    let vi = *index as usize;
                    if let Some(v) = remap.get(vi).copied().flatten() {
                        vs[k] = v;
                        continue;
                    }
                    let n = face.normals[vi];
                    let v = mesh.verts.len() as u32;
                    mesh.verts.push(BakedVert {
                        pos: world_of(*index).to_array(),
                        normal: (rot * Vec3::from_array(n)).normalize_or_zero().to_array(),
                        color,
                    });
                    remap[vi] = Some(v);
                    vs[k] = v;
                }
                mesh.indices.extend_from_slice(&vs);
                added += 1;
            }
        } else {
            // Flat: fresh vertices per triangle carry its geometric normal.
            for tri in face.indices.as_chunks::<3>().0.iter().step_by(stride) {
                if added >= budget {
                    break;
                }
                let (a, b, c) = (world_of(tri[0]), world_of(tri[1]), world_of(tri[2]));
                let normal = (b - a).cross(c - a).normalize_or_zero().to_array();
                let base = mesh.verts.len() as u32;
                for p in [a, b, c] {
                    mesh.verts.push(BakedVert {
                        pos: p.to_array(),
                        normal,
                        color,
                    });
                }
                mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
                added += 1;
            }
        }
    }
    added
}

/// Reduce a region to its impostor mesh, or `None` when the request itself
/// is unusable (no size, heights that do not fill it, a bad water level).
/// The mesh never holds more than `params.max_tris` triangles: objects keep
/// up to half the budget — decimated meshes first, biggest first, then boxes
/// with whatever remains — and the terrain step doubles until the rest fits.
/// The layout is unchanged by meshes (positions, normals, colours), so the
/// payload version stays put and old files keep decoding.
pub fn bake(req: &BakeRequest, params: BakeParams) -> Option<BakedRegion> {
    if req.size.0 == 0 || req.size.1 == 0 {
        return None;
    }
    if req.heights.len() != (req.size.0 * req.size.1) as usize || !req.water_height.is_finite() {
        return None;
    }
    let hm = Heightmap {
        size_x: req.size.0,
        size_y: req.size.1,
        heights: req.heights.clone(),
        patch_received: vec![true; (req.size.0 / 16 * req.size.1 / 16).max(1) as usize],
        patches_x: req.size.0 / 16,
    };
    let comp = Composition {
        start_height: req.comp_start,
        height_range: req.comp_range,
        origin_x: req.origin.0,
        origin_y: req.origin.1,
    };
    let mut boxes: Vec<BakeBox> = req
        .boxes
        .iter()
        .copied()
        .filter(|b| {
            Vec3::from_array(b.position).is_finite()
                && Quat::from_array(b.rotation).is_finite()
                && Vec3::from_array(b.scale).is_finite()
                && Vec3::from_array(b.scale).min_element() > 0.0
                && Vec3::from_array(b.scale).max_element() <= 1024.0
        })
        .collect();
    boxes.sort_by(|a, b| box_volume(b).partial_cmp(&box_volume(a)).unwrap_or(std::cmp::Ordering::Equal));
    boxes.truncate(params.max_objects);
    let mut meshes: Vec<&BakeMesh> = req.meshes.iter().collect();
    meshes.sort_by(|a, b| mesh_volume(b).partial_cmp(&mesh_volume(a)).unwrap_or(std::cmp::Ordering::Equal));
    let object_budget = params.max_tris / 2;
    let mut kept_tris = 0u32;
    let mut step = params.terrain_step.max(1);
    let mesh = loop {
        let mut mesh = bake_terrain(&hm, &comp, req.water_height, step);
        for m in &meshes {
            let left = object_budget.saturating_sub(kept_tris);
            if left == 0 {
                break;
            }
            kept_tris += push_mesh(&mut mesh, m, params.mesh_tris_per_object.min(left));
        }
        for b in &boxes {
            if kept_tris + 12 > object_budget {
                break;
            }
            push_box(&mut mesh, b);
            kept_tris += 12;
        }
        if mesh.triangles() <= params.max_tris || step >= req.size.0.max(req.size.1).max(1) {
            break mesh;
        }
        step *= 2;
    };
    let triangles = mesh.triangles();
    let payload = encode_mesh(&mesh);
    Some(BakedRegion::new(
        req.region_id,
        req.handle,
        req.grid_hash,
        req.size,
        triangles,
        payload,
    ))
}

/// Bake on a worker and seal the result into the store: the caller hands over
/// owned snapshots and gets the baked region back. Pure logic so far: the
/// scene path that feeds it live regions arrives next.
pub fn spawn_bake_and_save(store: PathBuf, req: BakeRequest, params: BakeParams) -> std::thread::JoinHandle<std::io::Result<BakedRegion>> {
    std::thread::Builder::new()
        .name("region-bake".to_owned())
        .spawn(move || {
            let Some(region) = bake(&req, params) else {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unusable bake request"));
            };
            save(&store, &region)?;
            Ok(region)
        })
        .expect("a bake worker")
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

#[cfg(test)]
mod baker_tests {
    use super::*;
    use aurora_net::objects::{ObjectUpdate, ParticleUpdate};
    use aurora_prim::{ExtraParams, TextureEntry, VolumeParams};
    use glam::{Quat, Vec3};
    use std::sync::Arc;

    fn test_update(local_id: u32) -> ObjectUpdate {
        ObjectUpdate {
            local_id,
            full_id: Uuid::new_v4(),
            parent_id: 0,
            pcode: LL_PCODE_VOLUME,
            state: 0,
            crc: 0,
            material: 0,
            click_action: 0,
            scale: Vec3::new(2.0, 3.0, 4.0),
            position: Vec3::new(10.0, 20.0, 22.0),
            rotation: Quat::IDENTITY,
            velocity: Vec3::ZERO,
            acceleration: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            update_flags: 0,
            owner_id: Uuid::new_v4(),
            volume: VolumeParams::default(),
            texture_entry: None,
            extra: ExtraParams::default(),
            name_values: String::new(),
            text: String::new(),
            text_color: [0, 0, 0, 0],
            media_url: String::new(),
            tree_species: None,
            texture_anim: None,
            foot_plane: None,
            particles: ParticleUpdate::Keep,
            sound: Default::default(),
        }
    }

    fn flat_heights(size: u32, h: f32) -> Heightmap {
        Heightmap {
            size_x: size,
            size_y: size,
            heights: vec![h; (size * size) as usize],
            patch_received: vec![true; (size / 16 * size / 16).max(1) as usize],
            patches_x: size / 16,
        }
    }

    fn test_comp() -> Composition {
        Composition {
            start_height: [10.0; 4],
            height_range: [60.0; 4],
            origin_x: 0.0,
            origin_y: 0.0,
        }
    }

    fn test_request(size: u32, h: f32, boxes: Vec<BakeBox>) -> BakeRequest {
        BakeRequest {
            region_id: Uuid::new_v4(),
            handle: 0x0100_0000_0002_0000,
            grid_hash: grid_hash("https://grid.example/"),
            size: (size, size),
            heights: vec![h; (size * size) as usize],
            comp_start: [10.0; 4],
            comp_range: [60.0; 4],
            origin: (256000.0, 256000.0),
            water_height: 20.0,
            boxes,
            meshes: Vec::new(),
        }
    }

    #[test]
    fn the_terrain_grid_matches_the_step_and_pins_its_far_edge() {
        let hm = flat_heights(256, 21.0);
        let mesh = bake_terrain(&hm, &test_comp(), 20.0, 4);
        // 0, 4, …, 252 pinned with 255: 65 samples a side, plus the skirt
        // around its 256 boundary verts.
        assert_eq!(mesh.verts.len(), 65 * 65 + 256);
        assert_eq!(mesh.indices.len(), 64 * 64 * 6 + 256 * 6);
        assert!(mesh.indices.iter().all(|&i| (i as usize) < mesh.verts.len()));
        assert_eq!(mesh.verts[65 * 65 - 1].pos[0], 255.0);

        let odd = flat_heights(100, 21.0);
        let mesh = bake_terrain(&odd, &test_comp(), 20.0, 32);
        // 0, 32, 64, 96 pinned with 99: the strip is kept.
        assert_eq!(mesh.verts.len(), 5 * 5 + 16);
        assert_eq!(mesh.verts[5 * 5 - 1].pos[0], 99.0);
    }

    #[test]
    fn the_skirt_hangs_below_every_boundary_edge_and_faces_out() {
        let hm = flat_heights(16, 21.0);
        let mesh = bake_terrain(&hm, &test_comp(), 20.0, 8);
        // 0, 8, 15: 9 ground verts, 8 skirt verts.
        assert_eq!(mesh.verts.len(), 9 + 8);
        assert_eq!(mesh.indices.len(), 2 * 2 * 6 + 8 * 6);
        for v in &mesh.verts[9..] {
            assert!((v.pos[2] - (21.0 - SKIRT_DEPTH)).abs() < 1e-5, "below: {v:?}");
            assert_eq!(v.normal[2], 0.0, "sideways: {v:?}");
            assert!(v.normal[0].abs() + v.normal[1].abs() == 1.0, "outward: {v:?}");
        }
        assert!(mesh.indices.iter().all(|&i| (i as usize) < mesh.verts.len()));
    }

    #[test]
    fn flat_ground_points_up() {
        let hm = flat_heights(32, 21.0);
        let mesh = bake_terrain(&hm, &test_comp(), 20.0, 8);
        assert!(!mesh.verts.is_empty());
        for v in &mesh.verts {
            if v.normal == [0.0, 0.0, 1.0] {
                assert_eq!(v.pos[2], 21.0);
            } else {
                // the skirt hangs below and faces sideways
                assert_eq!(v.normal[2], 0.0);
                assert_eq!(v.pos[2], 21.0 - SKIRT_DEPTH);
            }
        }
    }

    #[test]
    fn drowned_ground_turns_blue() {
        // Whatever band the noise picks, a drowned vertex keeps at most a
        // fifth of it and takes four fifths of murky blue: its red always
        // stays under any dry red, and its blue always tops its own red.
        let dry = flat_heights(16, 30.0);
        let wet = flat_heights(16, -5.0);
        let dry = bake_terrain(&dry, &test_comp(), 20.0, 8);
        let wet = bake_terrain(&wet, &test_comp(), 20.0, 8);
        let dry = &dry.verts[0].color;
        let wet = &wet.verts[0].color;
        assert!(dry[0] > wet[0], "dry ground is not drowned: {dry:?} vs {wet:?}");
        assert!(wet[2] > wet[0], "drowned ground reads blue: {wet:?}");
    }

    #[test]
    fn only_still_ground_level_volumes_snapshot() {
        let mut store = ObjectStore::default();
        let plain = store.upsert(7, test_update(101));
        let mut avatar = test_update(102);
        avatar.pcode = LL_PCODE_LEGACY_AVATAR;
        let avatar = store.upsert(7, avatar);
        let mut worn = test_update(103);
        worn.state = 1;
        let worn = store.upsert(7, worn);
        let mut moving = test_update(104);
        moving.velocity = Vec3::X;
        let moving = store.upsert(7, moving);
        let mut flexi = test_update(105);
        flexi.volume.path.curve_type = aurora_prim::params::LL_PCODE_PATH_FLEXIBLE;
        let flexi = store.upsert(7, flexi);
        let mut skybox = test_update(106);
        skybox.position.z = 200.0;
        let skybox = store.upsert(7, skybox);
        let mut flat = test_update(107);
        flat.scale = Vec3::ZERO;
        let flat = store.upsert(7, flat);
        let hm = flat_heights(256, 21.0);
        let params = BakeParams::default();

        assert!(snapshot_object(&store, plain, &hm, params.ground_band).is_some());
        for (idx, why) in [
            (avatar, "an avatar"),
            (worn, "a worn attachment"),
            (moving, "a moving object"),
            (flexi, "a flexi"),
            (skybox, "a skybox above the band"),
            (flat, "a degenerate size"),
        ] {
            assert_eq!(snapshot_object(&store, idx, &hm, params.ground_band), None, "{why}");
        }
    }

    #[test]
    fn a_child_follows_its_parent_and_a_broken_chain_bakes_nothing() {
        let mut store = ObjectStore::default();
        let mut root = test_update(201);
        root.position = Vec3::new(100.0, 100.0, 22.0);
        root.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let _root = store.upsert(7, root);
        let mut child = test_update(202);
        child.parent_id = 201;
        child.position = Vec3::new(5.0, 0.0, 0.0);
        let child = store.upsert(7, child);
        let hm = flat_heights(256, 21.0);
        let params = BakeParams::default();

        let shot = snapshot_object(&store, child, &hm, params.ground_band).expect("the child bakes");
        // a quarter turn about Z sends +X to +Y.
        assert!((shot.position[0] - 100.0).abs() < 1e-4, "{:?}", shot.position);
        assert!((shot.position[1] - 105.0).abs() < 1e-4, "{:?}", shot.position);

        let mut orphan = test_update(203);
        orphan.parent_id = 999;
        let orphan = store.upsert(7, orphan);
        assert_eq!(snapshot_object(&store, orphan, &hm, params.ground_band), None, "no misplaced box");
    }

    #[test]
    fn boxes_keep_their_face_colour_and_no_asset_id() {
        let texture = Uuid::new_v4();
        let mut faces = TextureEntry::default();
        faces.faces[0].texture = texture;
        faces.faces[0].color = [1.0, 0.0, 0.0, 1.0];
        let mut store = ObjectStore::default();
        let mut update = test_update(301);
        update.texture_entry = Some(Arc::new(faces));
        let idx = store.upsert(7, update);
        let hm = flat_heights(256, 21.0);
        let params = BakeParams::default();

        let shot = snapshot_object(&store, idx, &hm, params.ground_band).expect("the prim bakes");
        assert_eq!(shot.color, [1.0, 0.0, 0.0, 1.0]);
        let mut mesh = BakedMesh::default();
        push_box(&mut mesh, &shot);
        assert_eq!(mesh.verts.len(), 24);
        assert_eq!(mesh.indices.len(), 36);
        assert!(mesh.verts.iter().all(|v| v.color == [255, 0, 0, 255]));

        let payload = encode_mesh(&mesh);
        let id: &[u8] = texture.as_bytes();
        assert!(payload.windows(id.len()).all(|w| w != id), "no asset id in the payload");
    }

    fn fixture_faces() -> Vec<aurora_assets::mesh::MeshFace> {
        use aurora_assets::mesh::{FixtureFace, decode_mesh_lod, fixture_low_lod, parse_mesh_header, section_bytes};
        let asset = fixture_low_lod(&[
            FixtureFace {
                positions: vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0], [0.0, 4.0, 0.0]],
                normals: Some(vec![[0.0, 0.0, 1.0]; 4]),
                indices: vec![0, 1, 2, 0, 2, 3],
            },
            FixtureFace {
                positions: vec![[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]],
                normals: None,
                indices: vec![0, 1, 2],
            },
        ]);
        let header = parse_mesh_header(&asset).expect("the fixture parses");
        let lod = header.actual_lod(1).expect("low lod");
        let (start, len) = header.lods[lod].expect("low range");
        decode_mesh_lod(section_bytes(&asset, (start, len)).expect("the section")).expect("the fixture decodes")
    }

    fn test_mesh(scale: f32, colors: Vec<[f32; 4]>) -> BakeMesh {
        BakeMesh {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [scale, scale, scale],
            colors,
            faces: fixture_faces(),
        }
    }

    #[test]
    fn meshes_decimate_proportionally_and_transform_to_world() {
        // Two faces, three triangles: the smooth quad keeps both, the flat
        // triangle keeps its one, within a budget of two only one each stays.
        let faces = fixture_faces();
        let mut mesh = BakedMesh::default();
        let m = BakeMesh {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [2.0, 2.0, 2.0],
            colors: vec![[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]],
            faces,
        };
        let added = push_mesh(&mut mesh, &m, 2);
        assert_eq!(added, 2);
        // The quad's first triangle and the flat triangle, scaled by two.
        assert_eq!(mesh.verts.len(), 3 + 3);
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        assert!(mesh.verts.iter().take(3).all(|v| v.color == red));
        assert!(mesh.verts.iter().skip(3).all(|v| v.color == green));
        // Fixture (4, 0, 0) lands at (18, 10, 22): scaled, then placed.
        assert!(mesh.verts.iter().any(|v| v.pos == [18.0, 10.0, 22.0]));
        // Asset normals ride along where present.
        assert!(mesh.verts.iter().take(3).all(|v| (v.normal[2] - 1.0).abs() < 0.01));
        // The flat triangle's geometric normal faces up.
        assert!(mesh.verts.iter().skip(3).all(|v| (v.normal[2] - 1.0).abs() < 1e-5));
    }

    #[test]
    fn smooth_faces_share_vertices_flat_ones_do_not() {
        let mut mesh = BakedMesh::default();
        let m = test_mesh(1.0, vec![[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]]);
        let added = push_mesh(&mut mesh, &m, 150);
        assert_eq!(added, 3);
        // The smooth quad shares its middle edge (4 verts, not 6).
        assert_eq!(mesh.verts.len(), 4 + 3);
        assert_eq!(mesh.indices.len(), 9);
        assert!(mesh.indices.iter().all(|&i| (i as usize) < mesh.verts.len()));
    }

    #[test]
    fn meshes_come_before_boxes_in_half_the_budget() {
        // 24 terrain triangles (8 grid + 16 skirt) at step 32, like the box
        // budget test: a budget of 28 leaves 14 for objects, so the 3-tri
        // mesh fits and the 12-tri box does not — with no step doubling.
        let biggest = test_mesh(8.0, vec![[1.0, 0.0, 1.0, 1.0], [1.0, 0.0, 1.0, 1.0]]);
        let mut req = test_request(64, 21.0, vec![test_box(1.0, [1.0, 0.0, 0.0, 1.0])]);
        req.meshes = vec![biggest];
        let params = BakeParams {
            terrain_step: 32,
            max_tris: 28,
            ground_band: 100.0,
            max_objects: 64,
            mesh_tris_per_object: 150,
        };
        let region = bake(&req, params).expect("a bake");
        assert_eq!(region.triangles, 24 + 3, "terrain plus the mesh, no box");
        let mesh = decode_mesh(&region.payload).expect("the payload still decodes");
        assert!(mesh.verts.iter().any(|v| v.color == [255, 0, 255, 255]), "the mesh stays");
        assert!(mesh.verts.iter().all(|v| v.color != [255, 0, 0, 255]), "no room for the box");
    }

    fn mesh_update(local_id: u32, mesh_id: Uuid) -> ObjectUpdate {
        let mut update = test_update(local_id);
        update.volume.sculpt = Some(aurora_prim::params::SculptParams {
            texture: mesh_id,
            sculpt_type: aurora_prim::params::LL_SCULPT_TYPE_MESH,
        });
        update
    }

    fn write_mesh_fixture(dir: &std::path::Path, mesh_id: &Uuid) {
        use aurora_assets::mesh::{FixtureFace, fixture_low_lod};
        let asset = fixture_low_lod(&[FixtureFace {
            positions: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            normals: None,
            indices: vec![0, 1, 2],
        }]);
        let path = crate::cache::path(dir, "mesh", mesh_id, "mesh");
        std::fs::create_dir_all(path.parent().expect("a mesh folder")).expect("a mesh folder");
        std::fs::write(&path, &asset).expect("the fixture file");
    }

    #[test]
    fn snapshot_mesh_reads_the_cache_and_leaves_no_id() {
        let mesh_id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-mesh-{mesh_id}"));
        write_mesh_fixture(&dir, &mesh_id);
        let mut store = ObjectStore::default();
        let idx = store.upsert(7, mesh_update(401, mesh_id));
        let hm = flat_heights(256, 21.0);
        let params = BakeParams::default();

        let shot = snapshot_mesh(&store, idx, &hm, params.ground_band, &dir).expect("the cached mesh snapshots");
        assert_eq!(shot.faces.len(), 1);
        assert_eq!(shot.faces[0].indices.len(), 3);
        // The asset id fetched the bytes and stays out of the snapshot.
        let mut req = test_request(64, 21.0, Vec::new());
        req.meshes = vec![shot];
        let params = BakeParams {
            terrain_step: 32,
            max_tris: 10_000,
            ground_band: 100.0,
            max_objects: 64,
            mesh_tris_per_object: 150,
        };
        let region = bake(&req, params).expect("a bake");
        assert_eq!(region.triangles, 24 + 1, "terrain plus the mesh triangle");
        let id: &[u8] = mesh_id.as_bytes();
        assert!(region.payload.windows(id.len()).all(|w| w != id), "no asset id in the payload");

        // A missing file falls back to nothing here (the request builder
        // takes the box instead); a nil id never touches the disk.
        let missing = store.upsert(7, mesh_update(402, Uuid::new_v4()));
        assert_eq!(snapshot_mesh(&store, missing, &hm, params.ground_band, &dir), None);
        let nil = store.upsert(7, mesh_update(403, Uuid::nil()));
        assert_eq!(snapshot_mesh(&store, nil, &hm, params.ground_band, &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn box_faces_point_outward() {
        let shot = BakeBox {
            position: [0.0, 0.0, 30.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [2.0, 4.0, 6.0],
            color: [1.0; 4],
        };
        let mut mesh = BakedMesh::default();
        push_box(&mut mesh, &shot);
        for tri in mesh.indices.as_chunks::<3>().0 {
            let a = Vec3::from_array(mesh.verts[tri[0] as usize].pos);
            let b = Vec3::from_array(mesh.verts[tri[1] as usize].pos);
            let c = Vec3::from_array(mesh.verts[tri[2] as usize].pos);
            let geometric = (b - a).cross(c - a).normalize_or_zero();
            let stored = Vec3::from_array(mesh.verts[tri[0] as usize].normal);
            assert!(geometric.dot(stored) > 0.99, "outward: {geometric} vs {stored}");
        }
    }

    fn test_box(scale: f32, color: [f32; 4]) -> BakeBox {
        BakeBox {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [scale, scale, scale],
            color,
        }
    }

    #[test]
    fn the_budget_keeps_the_biggest_boxes() {
        // Terrain on a 3 x 3 grid is 8 triangles plus its 16-triangle skirt,
        // so a budget of 100 keeps 4 boxes of 12: the biggest and the three
        // biggest small ones.
        let biggest = test_box(8.0, [1.0, 0.0, 1.0, 1.0]);
        let mut boxes = vec![biggest];
        for i in 0..9 {
            // a distinct red per rank: the smallest stays the darkest.
            boxes.push(test_box(1.0 + i as f32 * 0.1, [(i + 1) as f32 / 10.0, 0.0, 0.0, 1.0]));
        }
        let req = test_request(64, 21.0, boxes);
        let params = BakeParams {
            terrain_step: 32,
            max_tris: 100,
            ground_band: 100.0,
            max_objects: 64,
            mesh_tris_per_object: 150,
        };
        let region = bake(&req, params).expect("a bake");
        assert!(region.triangles <= 100, "within budget: {}", region.triangles);
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        assert_eq!(mesh.triangles(), region.triangles);
        // 9 terrain verts, 8 skirt verts, 4 boxes of 24 verts.
        assert_eq!(mesh.verts.len(), 9 + 8 + 4 * 24);
        assert!(mesh.verts.iter().any(|v| v.color == [255, 0, 255, 255]), "the biggest box stays");
        let third_small = [to_u8_channel(0.7), 0, 0, 255];
        assert!(
            mesh.verts.iter().any(|v| v.color == third_small),
            "the third biggest small box stays"
        );
        let smallest = [to_u8_channel(0.1), 0, 0, 255];
        assert!(mesh.verts.iter().all(|v| v.color != smallest), "the smallest box goes first");
    }

    #[test]
    fn a_tiny_budget_still_bakes_ground_but_no_boxes() {
        let req = test_request(64, 21.0, vec![test_box(4.0, [1.0, 0.0, 0.0, 1.0])]);
        let params = BakeParams {
            max_tris: 10,
            ..BakeParams::default()
        };
        let region = bake(&req, params).expect("a bake");
        assert!(region.triangles <= 10);
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        assert!(!mesh.verts.is_empty(), "the ground stays");
        assert!(mesh.verts.iter().all(|v| v.color != [255, 0, 0, 255]), "no room for the box");
    }

    #[test]
    fn bad_requests_bake_nothing() {
        let params = BakeParams::default();
        let mut req = test_request(16, 21.0, Vec::new());
        req.size = (0, 16);
        assert_eq!(bake(&req, params), None, "no size");
        let mut req = test_request(16, 21.0, Vec::new());
        req.heights.pop();
        assert_eq!(bake(&req, params), None, "heights must fill the region");
        let mut req = test_request(16, 21.0, Vec::new());
        req.water_height = f32::NAN;
        assert_eq!(bake(&req, params), None, "a usable water level");
        // a degenerate box never sinks the bake, it is just left out
        let req = test_request(16, 21.0, vec![test_box(0.0, [1.0, 0.0, 0.0, 1.0])]);
        assert!(bake(&req, params).is_some());
    }

    /// A decoded mesh against the mesh it came from: positions within a
    /// quantization step, normals within a degree, colours exact.
    fn assert_close(mesh: &BakedMesh, back: &BakedMesh) {
        assert_eq!(back.indices, mesh.indices);
        assert_eq!(back.verts.len(), mesh.verts.len());
        assert_eq!(back.triangles(), mesh.triangles());
        for (a, b) in mesh.verts.iter().zip(&back.verts) {
            let extent = a.pos.iter().zip(b.pos).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            assert!(extent <= 256.0 / 65535.0 + 1e-3, "quantized position: {a:?} vs {b:?}");
            let dot = (a.normal[0] * b.normal[0] + a.normal[1] * b.normal[1] + a.normal[2] * b.normal[2]).clamp(-1.0, 1.0);
            assert!(dot > 0.9995, "packed normal: {:?} vs {:?}", a.normal, b.normal);
            assert_eq!(b.color, a.color);
        }
    }

    #[test]
    fn the_payload_round_trips_and_refuses_foreign_bytes() {
        let req = test_request(32, 21.0, vec![test_box(3.0, [0.0, 1.0, 0.0, 1.0])]);
        let region = bake(&req, BakeParams::default()).expect("a bake");
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        // quantized, so compared with tolerance, not byte equality
        assert_close(&decode_mesh(&encode_mesh(&mesh)).expect("re-encodes"), &mesh);
        // 12 bytes a vertex, not 28
        assert_eq!(region.payload.len(), 33 + mesh.verts.len() * 12 + mesh.indices.len() * 4);

        let empty = BakedMesh::default();
        assert_eq!(decode_mesh(&encode_mesh(&empty)), Some(empty));

        let mut wrong = region.payload.clone();
        wrong[0] = PAYLOAD_VERSION + 1;
        assert_eq!(decode_mesh(&wrong), None, "a newer layout");
        let mut old = region.payload.clone();
        old[0] = PAYLOAD_VERSION - 1;
        assert_eq!(decode_mesh(&old), None, "the float layout bakes again");
        let mut short = region.payload.clone();
        short.pop();
        assert_eq!(decode_mesh(&short), None, "truncated");
        let mut bad_index = region.payload.clone();
        // the counts sit after the version and the bounds, the indices
        // after the header and every vertex
        let verts = u32::from_le_bytes(bad_index[25..29].try_into().expect("a count")) as usize;
        let at = 33 + verts * 12;
        bad_index[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_mesh(&bad_index), None, "an index past the verts");
    }

    #[test]
    fn detail_follows_distance() {
        assert_eq!(lod_params(0.0), BakeParams::default());
        assert_eq!(lod_params(LOD_FULL_DISTANCE_M), BakeParams::default());
        let far = lod_params(LOD_FULL_DISTANCE_M + 1.0);
        assert_eq!(far.terrain_step, 8);
        assert_eq!(far.max_tris, 10_000);
        assert_eq!(far.max_objects, 128);
        assert_eq!(far.ground_band, BakeParams::default().ground_band);
        // the same ground bakes smaller far away
        let req = test_request(64, 21.0, vec![test_box(4.0, [1.0, 0.0, 0.0, 1.0])]);
        let near = bake(&req, BakeParams::default()).expect("a bake").triangles;
        let coarse = bake(&req, far).expect("a bake").triangles;
        assert!(coarse < near, "{coarse} vs {near}");
        assert!(coarse <= far.max_tris);
    }

    #[test]
    fn octahedral_normals_survive_all_octants_and_flat_axes() {
        use std::f32::consts::FRAC_PI_4;
        // axis, diagonal, lower hemisphere, and degenerate inputs
        let normals = [
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [FRAC_PI_4.cos(), 0.0, -FRAC_PI_4.cos()],
            [-0.5, -0.5, -0.7],
            [0.0, 0.0, 0.0],
        ];
        for n in normals {
            let back = oct_decode(oct_encode(n));
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if l < 1e-6 {
                continue;
            }
            let dot = (n[0] * back[0] + n[1] * back[1] + n[2] * back[2]) / l;
            assert!(dot > 0.9995, "packed {n:?} reads {back:?}");
        }
        // (the all-zero input above reads near enough to straight up)
        {
            let back = oct_decode(oct_encode([0.0, 0.0, 0.0]));
            assert!(back[2] > 0.9999, "degenerate reads up: {back:?}");
        }
        // a flat axis quantizes to its one value exactly
        let mesh = BakedMesh {
            verts: vec![BakedVert {
                pos: [3.0, 7.0, 21.0],
                normal: [0.0, 0.0, 1.0],
                color: [1, 2, 3, 4],
            }],
            indices: vec![],
        };
        let back = decode_mesh(&encode_mesh(&mesh)).expect("round trip");
        assert_eq!(back.verts[0].pos, [3.0, 7.0, 21.0]);
    }

    #[test]
    fn a_worker_bake_lands_in_the_sealed_store() {
        let dir = std::env::temp_dir().join(format!("aurora-region-bake-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a temporary store");
        let req = test_request(32, 21.0, vec![test_box(3.0, [0.0, 0.0, 1.0, 1.0])]);
        let key = cache_key(req.region_id, req.handle, req.grid_hash);
        let region = spawn_bake_and_save(dir.clone(), req, BakeParams::default())
            .join()
            .expect("the worker")
            .expect("the bake");
        assert_eq!(load(&dir, key), Some(region));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worker_bake_reports_an_unusable_request() {
        let dir = std::env::temp_dir().join(format!("aurora-region-bake-{}", Uuid::new_v4()));
        let mut req = test_request(16, 21.0, Vec::new());
        req.heights.clear();
        let err = spawn_bake_and_save(dir, req, BakeParams::default())
            .join()
            .expect("the worker")
            .expect_err("an unusable request");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;
    use crate::scene::avatar::AvatarLibrary;
    use aurora_net::NetEvent;
    use std::sync::Arc;

    fn demo_world() -> (super::super::World, RegionHandle, aurora_net::RegionInfo) {
        let mut world = super::super::World::new(Arc::new(AvatarLibrary::load()));
        let info = crate::demo::events()
            .into_iter()
            .find_map(|e| match e {
                NetEvent::RegionHandshake(info) => Some((*info).clone()),
                _ => None,
            })
            .expect("a demo handshake");
        let handle = info.handle;
        world.main_region = Some(handle);
        world.grid_name = "demo".to_owned();
        for event in crate::demo::events() {
            world.apply(event);
        }
        (world, handle, info)
    }

    #[test]
    fn a_removed_region_is_remembered_until_its_handshake() {
        let (mut world, handle, info) = demo_world();
        assert!(world.dropped_regions.is_empty());
        world.apply(NetEvent::RegionRemoved { handle });
        let dropped = world.dropped_regions.get(&handle).expect("the drop is remembered");
        assert_eq!(dropped.region_id, info.region_id);
        assert!(!world.regions.contains_key(&handle));
        world.apply(NetEvent::RegionHandshake(Arc::new(info)));
        assert!(world.dropped_regions.is_empty(), "the live region replaces it");
    }

    #[test]
    fn bake_requests_need_a_grid_and_ground() {
        let (mut world, handle, _) = demo_world();
        assert!(world.impostor_bake_request(handle, 100.0).is_some(), "demo ground bakes");
        world.grid_name.clear();
        assert_eq!(world.impostor_bake_request(handle, 100.0), None, "no cache identity");
        let fresh = super::super::World::new(Arc::new(AvatarLibrary::load()));
        assert_eq!(fresh.impostor_bake_request(handle, 100.0), None, "no region");
    }

    #[test]
    fn a_baked_region_loads_back_by_its_drop_key() {
        let (mut world, handle, info) = demo_world();
        // The demo's heightmap arrives without patches: give it ground.
        if let Some(region) = world.regions.get_mut(&handle) {
            region.heightmap.heights.fill(21.0);
        }
        let req = world.impostor_bake_request(handle, 100.0).expect("demo ground bakes");
        let region = bake(&req, BakeParams::default()).expect("a bake");
        assert!(region.triangles > 0);
        let dir = std::env::temp_dir().join(format!("aurora-region-flow-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a temporary store");
        save(&dir, &region).expect("save the snapshot");
        world.apply(NetEvent::RegionRemoved { handle });
        let dropped = world.dropped_regions.get(&handle).expect("the drop is remembered");
        assert_eq!((dropped.region_id, handle), (info.region_id, handle));
        let key = cache_key(dropped.region_id, handle, grid_hash(&world.grid_name));
        let back = load(&dir, key).expect("the file is there");
        assert!(back.is_for(back.region_id, handle, back.grid_hash, back.size));
        decode_mesh(&back.payload).expect("the mesh decodes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
