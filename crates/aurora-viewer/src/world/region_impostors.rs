// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   llprimitive/llprimitive.h
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Versioned local cache of a neighbouring region baked into a decorative
//! impostor.
//!
//! This is a render cache, not an export: the file is sealed and named with
//! the installation's keyed name like every other file under
//! [`crate::cache`], never offered to the user as a file, and holds no asset
//! ids, object names or owner ids. No export permission filter is applied to
//! what it bakes.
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

/// One cached impostor for the manager window: the envelope header plus the
/// sealed file's size. The payload is never copied: the files hold
/// multi-megabyte atlases the list never draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedEntry {
    pub region_id: Uuid,
    pub handle: RegionHandle,
    pub grid_hash: u64,
    pub size: (u32, u32),
    pub captured_ms: u64,
    pub triangles: u32,
    /// The sealed file's bytes on disk.
    pub bytes: u64,
    /// Where it lives, for the delete button.
    pub file: PathBuf,
}

/// The header of a decoded envelope, without its payload.
fn header_of(bytes: &[u8]) -> Option<(Uuid, RegionHandle, u64, (u32, u32), u64, u32)> {
    if bytes.len() < HEADER || bytes.get(..4) != Some(MAGIC.as_slice()) || take_u32(bytes, 4)? != VERSION {
        return None;
    }
    Some((
        Uuid::from_slice(bytes.get(8..24)?).ok()?,
        take_u64(bytes, 24)?,
        take_u64(bytes, 32)?,
        (take_u32(bytes, 40)?, take_u32(bytes, 44)?),
        take_u64(bytes, 48)?,
        take_u32(bytes, 56)?,
    ))
}

/// Every cached impostor in the store, newest first. Damaged files and
/// other folders' files are skipped: the next bake overwrites the damaged
/// ones. Only each file's header is read (a sealed store file decrypts the
/// chunk it is asked for), so the list is cheap enough to redo on a timer:
/// the impostors of the neighbourhood are found from it at login, when
/// nothing has dropped yet.
pub fn list(store: &Path) -> Vec<CachedEntry> {
    let mut entries = Vec::new();
    let Ok(dir) = std::fs::read_dir(store.join(FOLDER)) else {
        return entries;
    };
    for entry in dir.flatten() {
        let file = entry.path();
        if file.extension().and_then(|extension| extension.to_str()) != Some(EXT) {
            continue;
        }
        let bytes = match std::fs::metadata(&file) {
            Ok(meta) if meta.is_file() => meta.len(),
            _ => continue,
        };
        let Ok(mut opened) = crate::cache::reader(&file) else { continue };
        let mut header = [0u8; HEADER];
        if std::io::Read::read_exact(&mut opened, &mut header).is_err() {
            continue;
        }
        let Some((region_id, handle, grid_hash, size, captured_ms, triangles)) = header_of(&header) else {
            continue;
        };
        entries.push(CachedEntry {
            region_id,
            handle,
            grid_hash,
            size,
            captured_ms,
            triangles,
            bytes,
            file,
        });
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.captured_ms));
    entries
}

/// Delete one cached impostor by the path [`list`] reported.
pub fn remove(file: &Path) -> std::io::Result<()> {
    std::fs::remove_file(file)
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
// sampled on a coarse grid, textured by the region's detail maps where
// cached (procedural composition colours where not), plus one box
// per static object near the ground, coloured by its face colour — and the
// decimated low LOD of mesh objects whose asset sits in the local cache,
// coloured per submesh by its face colour. One texture atlas rides along
// (the textured ground splat plus resampled diffuse texels per shared
// cell, solid-colour cells past the cell budget): asset ids only fetch on
// main thread and only owned pixels cross into the request. Cached geometry
// and texels are lossy and never offered as a user-facing file. All inputs
// are owned snapshots, so the bake runs on a worker thread and only touches
// the disk once it is done.

use super::objects::{ObjKey, Object, ObjectStore};
use super::terrain::{Composition, Heightmap};
use aurora_prim::params::{LL_PCODE_LEGACY_AVATAR, LL_PCODE_LEGACY_TREE, LL_PCODE_VOLUME};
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
    /// Target triangles per mesh object, with coherent faces retained when
    /// possible within the region's hard limit.
    pub mesh_tris_per_object: u32,
    /// Most mesh snapshots per bake, biggest objects first: bounds the
    /// snapshot thread's disk reads. The triangle budget, not this cap,
    /// should decide what survives: a city holds thousands of meshes and
    /// the rest fall back to flat boxes. Far bakes keep it small.
    pub max_mesh_snapshots: usize,
    /// Most unique textured cells from cached pixels (biggest first; faces
    /// sharing an image and tint share one cell, so thousands of faces fit
    /// hundreds of contents); the rest get solid-colour cells. Tint
    /// fragments sharing (every tinted prim is its own cell), so a city
    /// needs headroom past its image count. Bounds the snapshot thread's
    /// decodes.
    pub max_textured_cells: usize,
    /// Atlas side in texels (square, mipmapped at upload).
    pub atlas_side: u16,
}

impl Default for BakeParams {
    fn default() -> Self {
        Self {
            terrain_step: 4,
            // Sized for a city, not a village: a few thousand boxes and a
            // few hundred meshes decimate into ~100k triangles, a few MB
            // of mesh and a 5 MB atlas, baked in seconds on the worker.
            max_tris: 100_000,
            ground_band: 100.0,
            max_objects: 2048,
            mesh_tris_per_object: 800,
            max_mesh_snapshots: 8192,
            // A city references more maps than one 1024 atlas holds: past
            // the cell budget the smallest faces bake solid, which turned
            // whole tree species white (every tree shares one species map).
            // The atlas doubles only when the cell count needs it, so a
            // quiet region keeps its 5 MB file instead of 17.
            max_textured_cells: 4096,
            atlas_side: 1024,
        }
    }
}

/// Within this distance of the agent a region bakes full detail; past it a
/// coarse mesh is plenty, and the sweep reaches regions the agent may never
/// walk to.
pub const LOD_FULL_DISTANCE_M: f32 = 384.0;

/// Most triangles a bake past `LOD_FULL_DISTANCE_M` holds: the tour treats a
/// fresh file at or below this as a coarse distance bake and re-bakes the
/// visit in full, so a far sweep never freezes a region blocky or white.
pub const FAR_MAX_TRIS: u32 = 10_000;

/// Most vertices a baked mesh holds: the uploader draws with 16-bit indices,
/// and the flat mesh path spends three vertices a triangle, so a dense bake
/// would otherwise cross the cliff and draw nothing at all. Emission stops
/// here biggest-first; one object can still overshoot by its own budget, and
/// the margin to 65,535 holds it.
pub const MAX_BAKE_VERTS: usize = 65_000;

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
            max_tris: FAR_MAX_TRIS,
            ground_band: BakeParams::default().ground_band,
            max_objects: 128,
            mesh_tris_per_object: 40,
            max_mesh_snapshots: 256,
            max_textured_cells: 512,
            atlas_side: 1024,
        }
    }
}

/// Decoded texture pixels owned by a bake request: snapshotted on the main
/// thread (the worker never touches the texture cache), composited into the
/// atlas on the worker. Never an asset id, only pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeImage {
    pub size: [u32; 2],
    pub rgba: Vec<u8>,
}

/// Longest side a bake keeps of a source texture. An atlas cell is at most
/// 128 texels across, so anything finer is dropped on the way in: a busy
/// region's five hundred maps at 1024 would otherwise copy two gigabytes of
/// pixels into one request, and the viewer ran out of memory after a bake.
pub const MAX_BAKE_TEXTURE_SIDE: u32 = 256;

impl BakeImage {
    /// The image box-filtered down to `max_side` on its longest side, or
    /// itself when it already fits. Integer blocks keep it cheap, and the
    /// grid's textures are powers of two.
    pub fn fitted(self, max_side: u32) -> Self {
        let [w, h] = self.size;
        let longest = w.max(h);
        let max_side = max_side.max(1);
        if longest <= max_side || w == 0 || h == 0 {
            return self;
        }
        let block = longest.div_ceil(max_side);
        let (nw, nh) = (w.div_ceil(block).max(1), h.div_ceil(block).max(1));
        let mut rgba = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for sy in (y * block)..((y + 1) * block).min(h) {
                    for sx in (x * block)..((x + 1) * block).min(w) {
                        let o = ((sy * w + sx) * 4) as usize;
                        let Some(px) = self.rgba.get(o..o + 4) else { continue };
                        r += u32::from(px[0]);
                        g += u32::from(px[1]);
                        b += u32::from(px[2]);
                        a += u32::from(px[3]);
                        n += 1;
                    }
                }
                let n = n.max(1);
                let o = ((y * nw + x) * 4) as usize;
                if let Some(px) = rgba.get_mut(o..o + 4) {
                    px.copy_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8, (a / n) as u8]);
                }
            }
        }
        BakeImage { size: [nw, nh], rgba }
    }
}

/// update_flags bit for phantom prims (llprimitive.h PRIM_PHANTOM; the same
/// value as build::edits::FLAGS_PHANTOM, restated here so the world layer
/// stays off the build layer).
const PRIM_PHANTOM: u32 = 1 << 10;
/// Smallest shell that may swallow its interior (about a 4 x 4 x 3 m room):
/// furniture-scale boxes never cull their neighbours.
pub const MIN_CONTAINER_VOLUME: f32 = 48.0;
/// Smallest mesh that bakes on its own: a mesh under a metre on *every* side
/// (a lamp head, a planter, ground debris) is sub-pixel at impostor range,
/// and its decimated shards read as litter. Judged by the largest extent, not
/// by volume: a road connector is thin but wide, and a volume test would drop
/// the pieces that join the road together.
pub const MIN_MESH_EXTENT_M: f32 = 1.0;
/// Least triangles a mesh is worth baking with: below this it reads as a
/// handful of shreds rather than its own shape, so it is dropped whole
/// instead and its budget goes to what still reads as an object.
pub const MIN_MESH_KEEP_TRIS: usize = 64;
/// Face alpha at or above this reads as opaque: a wall of it hides what is
/// behind it, anything less shows the interior through.
const OPAQUE_ALPHA: f32 = 0.999;

/// AURORA_IMPOSTOR_BLANK_MAGENTA: paint solid (untextured) faces magenta.
/// A debug switch only: an impostor that looks white is then visibly split
/// between faces with no texture at all (magenta) and faces that have one.
const BLANK_MAGENTA: [u8; 4] = [255, 0, 255, 255];
fn blank_magenta() -> bool {
    std::env::var_os("AURORA_IMPOSTOR_BLANK_MAGENTA").is_some()
}

/// AURORA_IMPOSTOR_BOXES_YELLOW: paint prim boxes yellow. Debug only: a
/// region full of slab-like shapes can then be read as boxes standing in for
/// objects whose mesh was not snapshotted, or as boxes that belong.
fn boxes_yellow() -> bool {
    std::env::var_os("AURORA_IMPOSTOR_BOXES_YELLOW").is_some()
}
/// How one face's texture repeats across it: `scale` is the number of tiles
/// across the face and `offset` the shift in tiles (LLTextureEntry
/// `repeat`/`offset`, `indra/llprimitive/llprimitive.h`). Without it a prim
/// whose wall texture repeats four times bakes as one stretched tile.
/// Rotation is left out: no impostor detail survives it at range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceUv {
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl Default for FaceUv {
    fn default() -> Self {
        Self {
            scale: [1.0, 1.0],
            offset: [0.0, 0.0],
        }
    }
}

/// One static object as the baker sees it: an owned snapshot, so the bake
/// can run on a worker after the scene moved on. Colours are the prim's per-
/// face colours (six box sides, in `BOX_FACES` order), never texture or
/// material ids; `textures` indexes the request's images per side (the face's
/// diffuse map, if cached) or is `None` for a solid-colour cell.
/// `container` marks a known-solid blank box that can hide smaller objects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeBox {
    pub position: [f32; 3],
    /// glam order (x, y, z, w).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub colors: [[f32; 4]; 6],
    pub textures: [Option<usize>; 6],
    /// Each side's texture repeat, in `BOX_FACES` order.
    pub uvs: [FaceUv; 6],
    pub container: bool,
}

/// One mesh object as the baker sees it: owned decoded low-LOD faces plus the
/// face colour of each submesh (index-aligned, clamped to the last entry).
/// The mesh asset id fetched the faces and never enters the payload.
/// `images` parallels `faces`: the submesh's diffuse map as an index into
/// the request's images, or `None` for a solid-colour cell. `container` is
/// the conservative shell rule: only an opaque, non-phantom mesh whose scale
/// box stands in for its whole surface may hide a smaller object inside.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeMesh {
    pub position: [f32; 3],
    /// glam order (x, y, z, w).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub colors: Vec<[f32; 4]>,
    pub faces: Vec<aurora_assets::mesh::MeshFace>,
    pub images: Vec<Option<usize>>,
    /// Each submesh's texture repeat, parallel to `faces`.
    pub uvs: Vec<FaceUv>,
    /// Only solid, opaque shells hide their contents: a mesh with holes or a
    /// translucent face shows the interior, so it cannot cull it.
    pub container: bool,
    /// Triangles of decimated geometry kept for this object: `None` takes
    /// `BakeParams::mesh_tris_per_object`, `Some` overrides it. Generated
    /// LODs (trees) size their own budget: already minimal, a shared budget
    /// would shred them.
    pub budget: Option<u32>,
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
    /// Deduplicated texture pixels, indexed by the objects' `texture`
    /// fields and by `ground` below. Transient: encoded never, composited
    /// into the atlas.
    pub images: Vec<BakeImage>,
    /// Temporary indices of the region's four classic detail textures
    /// (`RegionInfo::terrain_detail`, composition order): decoded first like
    /// any face, sampled by the splat where present. PBR terrain materials
    /// stay procedural (a follow-up).
    pub ground: [Option<usize>; 4],
    /// Texture ids asked for that gave no pixels (uncached or undecodable):
    /// their faces bake solid. Diagnostics only, never encoded.
    pub images_missed: usize,
    /// Texture ids never attempted because the image cap was spent on
    /// bigger faces first: their faces bake solid. Diagnostics only, never
    /// encoded.
    pub images_capped: usize,
    /// Objects dropped as a bigger shell's interior: their walls hide them.
    /// Diagnostics only, never encoded.
    pub interiors_culled: usize,
    /// Boxes fully under the terrain: the opaque ground hides them.
    /// Diagnostics only, never encoded.
    pub buried_culled: usize,
    /// Mesh objects baked as boxes, past the snapshot cap or after a failed
    /// snapshot: flat instead of shaped. Diagnostics only, never encoded.
    pub mesh_box_fallbacks: usize,
    /// Mesh objects in the region when it baked: snapshots were attempted
    /// for the biggest up to the params cap. Diagnostics only.
    pub mesh_candidates: usize,
    /// Face-sides wearing the blank texture (white paint with a blank map,
    /// or PBR fallback to blank): baked as solid tint, spending no image
    /// decode or atlas budget. With `materials_missed` low, these are
    /// honest white prims. Diagnostics only, never encoded.
    pub blank_skipped: usize,
    /// PBR materials referenced but missing from the local cache: those faces
    /// fell back to their (usually blank) legacy map. White-from-blank hides
    /// in `textured` otherwise; this tells it apart from honest white paint.
    /// Diagnostics only, never encoded.
    pub materials_missed: usize,
}

/// How much of a bake wore texture pixels: reported with the bake so a
/// grey impostor reads as a cap (few textured faces while images or capped
/// ids pile up) or a pixel-lookup miss (few images, many misses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BakeStats {
    /// Faces emitted (meshes biggest first, then six per box).
    pub faces: usize,
    /// Faces that kept a textured atlas cell.
    pub textured: usize,
    /// Unique images resolved into the request.
    pub images: usize,
    /// Texture ids asked for that gave no pixels.
    pub missed: usize,
    /// Texture ids never attempted: the image cap went to bigger faces.
    pub capped: usize,
    /// Faces that carried an image but lost their textured cell to the cell
    /// budget: they bake solid. Tells a tint-fragmented city apart from
    /// uncached textures (`missed`).
    pub demoted: usize,
    /// Objects dropped as a bigger shell's interior.
    pub culled_interiors: usize,
    /// Boxes fully under the terrain.
    pub buried_culled: usize,
    /// Mesh objects baked as boxes: flat instead of shaped.
    pub mesh_fallbacks: usize,
    /// Mesh objects baked as meshes (trees included).
    pub meshes: usize,
    /// Mesh objects in the region when it baked.
    pub mesh_candidates: usize,
    /// Vertices in the emitted mesh: the uploader draws with 16-bit indices,
    /// so emission stops at `MAX_BAKE_VERTS` biggest-first.
    pub verts: usize,
    /// Mesh objects that survived the triangle and vertex budgets.
    pub meshes_kept: usize,
    /// Boxes that survived the triangle and vertex budgets.
    pub boxes_kept: usize,
    /// Boxes considered for emission (after the object-count truncation).
    pub boxes_total: usize,
    /// Face-sides skipped as blank texture (solid tint instead).
    pub blank_skipped: usize,
    /// PBR materials referenced but missing from the local cache.
    pub materials_missed: usize,
    /// Meshes dropped as sub-cubic-metre decor: invisible at impostor
    /// range, and their shards read as debris.
    pub decor_dropped: usize,
    /// Meshes the object budget could not give a usable shape to (ranked by
    /// footprint): dropped whole instead of baked as shreds.
    pub mesh_over_budget: usize,
    /// Boxes dropped by the object cap: smallest first, gone entirely.
    pub boxes_dropped: usize,
    /// Worker wall time for the whole bake, milliseconds.
    pub bake_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakedVert {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [u8; 4],
    /// Into the atlas (v3); `[0, 0]` on payloads baked without one (v2).
    pub uv: [f32; 2],
}

/// The atlas composited for a bake: square RGBA, mipmapped at upload.
#[derive(Clone, Debug, PartialEq)]
pub struct BakedAtlas {
    pub side: u16,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakedMesh {
    pub verts: Vec<BakedVert>,
    pub indices: Vec<u32>,
    /// `Some` on payloads baked with an atlas (v3), `None` before (v2).
    pub atlas: Option<BakedAtlas>,
}

impl BakedMesh {
    pub fn triangles(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }
}

/// First byte of every payload: the mesh layout below. The envelope's
/// version stays the cache generation; this one lets a new layout refuse an
/// old payload without touching it. Version 3 adds per-vertex UVs and the
/// atlas after the indices; version 2 still decodes (colour only), so old
/// files keep drawing while the next interval rebakes them textured.
pub const PAYLOAD_VERSION: u8 = 3;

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
/// and colour (4), then the indices (4 each). Version 3 adds per-vertex UV
/// as a u16 pair (4) after the colour and the atlas after the indices
/// (side u16, then RGBA8). Version 4 stores the atlas as BC7 blocks
/// (`side × side` bytes) instead: four times the texel detail for a quarter
/// of the file, decoded once when the region is loaded. Positions quantize
/// to ~4 mm on a 256 m region; colours ride through exactly.
pub fn encode_mesh(mesh: &BakedMesh) -> Vec<u8> {
    use std::io::Write;

    let raw = encode_mesh_raw(mesh);
    // Colour-only payloads already have a small legacy representation.
    if mesh.atlas.is_none() || raw.len() > 32 * 1024 * 1024 {
        return raw;
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    if encoder.write_all(&raw).is_ok()
        && let Ok(compressed) = encoder.finish()
        && compressed.len() + 5 < raw.len()
        && let Ok(length) = u32::try_from(raw.len())
    {
        let mut out = Vec::with_capacity(compressed.len() + 5);
        out.push(5);
        put_u32(&mut out, length);
        out.extend_from_slice(&compressed);
        return out;
    }
    raw
}

fn encode_mesh_raw(mesh: &BakedMesh) -> Vec<u8> {
    let Some(atlas) = mesh.atlas.as_ref() else {
        return encode_v2(mesh);
    };
    // BC7 when it can: a 2048 atlas costs 4 MB instead of 16, which is what
    // lets a texture-heavy region bake at 2048 at all. No harm check: an
    // atlas is a grid of cells with transparent gaps, whose border blocks
    // can never be coded exactly, and the checker refused every busy sheet
    // (so every big bake fell back to raw RGBA and the file grew to 17 MB).
    // A texture it would harm keeps the raw path.
    let blocks = aurora_render::bc7::encode_chain_forced(&[(u32::from(atlas.side), u32::from(atlas.side), atlas.rgba.clone())], true)
        .and_then(|chain| chain.into_iter().next().map(|(_, _, blocks)| blocks));
    let mut out = Vec::with_capacity(35 + mesh.verts.len() * 16 + mesh.indices.len() * 4 + atlas.rgba.len() / 4);
    out.push(if blocks.is_some() { 4 } else { PAYLOAD_VERSION });
    let (lo, hi) = pos_bounds(mesh);
    for x in lo {
        out.extend_from_slice(&x.to_le_bytes());
    }
    for x in hi {
        out.extend_from_slice(&x.to_le_bytes());
    }
    put_u32(&mut out, mesh.verts.len() as u32);
    put_u32(&mut out, mesh.indices.len() as u32);
    for v in &mesh.verts {
        put_vert_pos(&mut out, v, lo, hi);
        out.extend_from_slice(&oct_encode(v.normal));
        out.extend_from_slice(&v.color);
        put_u16(&mut out, (v.uv[0].clamp(0.0, 1.0) * 65535.0).round() as u16);
        put_u16(&mut out, (v.uv[1].clamp(0.0, 1.0) * 65535.0).round() as u16);
    }
    for i in &mesh.indices {
        out.extend_from_slice(&i.to_le_bytes());
    }
    put_u16(&mut out, atlas.side);
    match blocks {
        Some(blocks) => out.extend_from_slice(&blocks),
        None => out.extend_from_slice(&atlas.rgba),
    }
    out
}

fn encode_v2(mesh: &BakedMesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(33 + mesh.verts.len() * 12 + mesh.indices.len() * 4);
    out.push(2);
    let (lo, hi) = pos_bounds(mesh);
    for x in lo {
        out.extend_from_slice(&x.to_le_bytes());
    }
    for x in hi {
        out.extend_from_slice(&x.to_le_bytes());
    }
    put_u32(&mut out, mesh.verts.len() as u32);
    put_u32(&mut out, mesh.indices.len() as u32);
    for v in &mesh.verts {
        put_vert_pos(&mut out, v, lo, hi);
        out.extend_from_slice(&oct_encode(v.normal));
        out.extend_from_slice(&v.color);
    }
    for i in &mesh.indices {
        out.extend_from_slice(&i.to_le_bytes());
    }
    out
}

fn pos_bounds(mesh: &BakedMesh) -> ([f32; 3], [f32; 3]) {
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
    (lo, hi)
}

fn put_vert_pos(out: &mut Vec<u8>, v: &BakedVert, lo: [f32; 3], hi: [f32; 3]) {
    for k in 0..3 {
        let extent = hi[k] - lo[k];
        // A flat axis quantizes to its one value exactly.
        let q = if extent <= 0.0 {
            0
        } else {
            ((v.pos[k] - lo[k]) / extent * 65535.0).round().clamp(0.0, 65535.0) as u16
        };
        put_u16(out, q);
    }
}

pub fn decode_mesh(bytes: &[u8]) -> Option<BakedMesh> {
    match bytes.first() {
        Some(2) => decode_v2(bytes),
        Some(4) => decode_v4(bytes),
        Some(5) => {
            use std::io::Read;

            // Bound decompression before allocating or handing data to a
            // legacy decoder. Current bakes are well below this limit.
            const MAX_PAYLOAD: usize = 32 * 1024 * 1024;
            let len = take_u32(bytes, 1)? as usize;
            if len == 0 || len > MAX_PAYLOAD {
                return None;
            }
            let mut raw = Vec::with_capacity(len);
            flate2::read::ZlibDecoder::new(bytes.get(5..)?)
                .take(len as u64 + 1)
                .read_to_end(&mut raw)
                .ok()?;
            if raw.len() != len {
                return None;
            }
            match raw.first() {
                Some(3) => decode_v3(&raw),
                Some(4) => decode_v4(&raw),
                _ => None,
            }
        }
        Some(v) if *v == PAYLOAD_VERSION => decode_v3(bytes),
        _ => None,
    }
}

fn decode_head(bytes: &[u8]) -> Option<([f32; 3], [f32; 3], usize, usize, usize)> {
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
    Some((lo, hi, at, verts, indices))
}

fn decode_indices(bytes: &[u8], at: &mut usize, indices: usize, verts: usize) -> Option<Vec<u32>> {
    let mut out = Vec::with_capacity(indices);
    for _ in 0..indices {
        out.push(u32::from_le_bytes(bytes.get(*at..*at + 4)?.try_into().ok()?));
        *at += 4;
    }
    if !out.len().is_multiple_of(3) || out.iter().any(|&i| i as usize >= verts) {
        return None;
    }
    Some(out)
}

fn decode_v2(bytes: &[u8]) -> Option<BakedMesh> {
    if bytes.len() < 33 {
        return None;
    }
    let (lo, hi, mut at, verts, indices) = decode_head(bytes)?;
    if bytes.len() != at + verts * 12 + indices * 4 || verts == 0 && indices != 0 {
        return None;
    }
    let mut mesh = BakedMesh {
        verts: Vec::with_capacity(verts),
        indices: Vec::with_capacity(indices),
        atlas: None,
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
            uv: [0.0, 0.0],
        });
    }
    mesh.indices = decode_indices(bytes, &mut at, indices, verts)?;
    if at != bytes.len() {
        return None;
    }
    Some(mesh)
}

fn decode_v3(bytes: &[u8]) -> Option<BakedMesh> {
    if bytes.len() < 35 {
        return None;
    }
    let (lo, hi, mut at, verts, indices) = decode_head(bytes)?;
    if at
        .checked_add(verts.checked_mul(16)?)?
        .checked_add(indices.checked_mul(4)?)?
        .checked_add(2)?
        > bytes.len()
    {
        return None;
    }
    let mut mesh = BakedMesh {
        verts: Vec::with_capacity(verts),
        indices: Vec::with_capacity(indices),
        atlas: None,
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
        let u = take_u16(bytes, at)? as f32 / 65535.0;
        let v = take_u16(bytes, at + 2)? as f32 / 65535.0;
        at += 4;
        mesh.verts.push(BakedVert {
            pos,
            normal: oct_decode(packed),
            color,
            uv: [u, v],
        });
    }
    mesh.indices = decode_indices(bytes, &mut at, indices, verts)?;
    let side = take_u16(bytes, at)?;
    at += 2;
    if side == 0 {
        return None;
    }
    let rgba_len = side as usize * side as usize * 4;
    if verts == 0 && indices != 0 || bytes.len() != at + rgba_len {
        return None;
    }
    let mut rgba = vec![0u8; rgba_len];
    rgba.copy_from_slice(bytes.get(at..at + rgba_len)?);
    mesh.atlas = Some(BakedAtlas { side, rgba });
    Some(mesh)
}

/// Version 4: the same vertices and indices as version 3, with the atlas
/// held as BC7 blocks (`side × side` bytes) and decoded here, once, into the
/// RGBA the uploader takes. BC7 is lossy within a block, so a round trip is
/// close rather than exact.
fn decode_v4(bytes: &[u8]) -> Option<BakedMesh> {
    if bytes.len() < 35 {
        return None;
    }
    let (lo, hi, mut at, verts, indices) = decode_head(bytes)?;
    if at
        .checked_add(verts.checked_mul(16)?)?
        .checked_add(indices.checked_mul(4)?)?
        .checked_add(2)?
        > bytes.len()
    {
        return None;
    }
    let mut mesh = BakedMesh {
        verts: Vec::with_capacity(verts),
        indices: Vec::with_capacity(indices),
        atlas: None,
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
        let u = take_u16(bytes, at)? as f32 / 65535.0;
        let v = take_u16(bytes, at + 2)? as f32 / 65535.0;
        at += 4;
        mesh.verts.push(BakedVert {
            pos,
            normal: oct_decode(packed),
            color,
            uv: [u, v],
        });
    }
    mesh.indices = decode_indices(bytes, &mut at, indices, verts)?;
    let side = take_u16(bytes, at)?;
    at += 2;
    if side == 0 || !side.is_multiple_of(4) {
        return None;
    }
    let blocks_len = side as usize * side as usize;
    if verts == 0 && indices != 0 || bytes.len() != at + blocks_len {
        return None;
    }
    let blocks = bytes.get(at..at + blocks_len)?;
    let rgba = aurora_render::bc7::decode_level(blocks, side.into(), side.into())?;
    mesh.atlas = Some(BakedAtlas { side, rgba });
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

/// The PBR material a face wears. `Object::visual_material` answers only for
/// the faces the object lists, and a prim whose material covers the whole
/// object usually lists it once (face 0): the other faces then found no
/// material, fell back to a blank legacy map, and baked white while the live
/// viewer painted the material on all of them. A single listed material is
/// therefore taken as the object's.
fn object_material(o: &Object, face_no: usize) -> Option<Uuid> {
    if let Some(id) = o.visual_material(face_no) {
        return Some(id);
    }
    let mut listed = o.extra.render_materials.iter().map(|(_, id)| *id).filter(|id| !id.is_nil());
    let first = listed.next()?;
    listed.next().is_none().then_some(first)
}

/// The diffuse pixels and tint one face bakes with: the PBR base colour
/// when the face wears a cached material, else the legacy texture entry.
/// Faces default to the legacy map, but a PBR home wears a blank legacy
/// texture and would bake white, so a cached material wins. An uncached
/// material falls back the same way: its pixels would only arrive later.
/// `mat_dir` is the cache's `mat` folder next to the mesh one; `None` (tests
/// without a store) takes the legacy map. Only pixels cross into the
/// request, never the material id.
fn face_diffuse(
    o: &Object,
    face_no: usize,
    mat_dir: Option<&std::path::Path>,
    textures: &mut dyn FnMut(Uuid) -> Option<usize>,
) -> ([f32; 4], Option<usize>, FaceUv) {
    let legacy = o.visual_texture_face(face_no);
    // The repeat travels with the face whichever map wins: a PBR base colour
    // map is laid out in the same face's texture space.
    let uv = FaceUv {
        scale: [legacy.scale_s, legacy.scale_t],
        offset: [legacy.offset_s, legacy.offset_t],
    };
    let Some(mat_id) = object_material(o, face_no) else {
        return (legacy.color, textures(legacy.texture), uv);
    };
    if mat_id.is_nil() {
        return (legacy.color, textures(legacy.texture), uv);
    }
    let mat = mat_dir
        .and_then(|dir| crate::cache::read(crate::cache::path(dir, "mat", &mat_id, "mat")).ok())
        .and_then(|bytes| aurora_assets::parse_material_asset(&bytes).ok());
    let Some(mat) = mat else {
        return (legacy.color, textures(legacy.texture), uv);
    };
    // GLTF_OVERRIDE_NULL_UUID clears the base texture: the factor colour
    // stands alone.
    let texture = match mat.base_color_texture {
        Some(id) if id != aurora_assets::OVERRIDE_NULL_UUID => textures(id),
        Some(_) => None,
        None => textures(legacy.texture),
    };
    let mut tint = [0.0; 4];
    for k in 0..4 {
        tint[k] = legacy.color[k] * mat.base_color_factor[k];
    }
    (tint, texture, uv)
}

/// The snapshot of one object for the baker, or `None` when it bakes to
/// nothing (see `placement`). Mesh objects keep their box here: the request
/// builder snapshots the cached ones as meshes first and only asks for the
/// boxes of the rest. `textures` maps a face's texture id to the request's
/// image (deduplicated and budgeted by the builder); `None` bakes solid.
/// `mat_dir` feeds `face_diffuse` the material cache.
pub fn snapshot_object(
    store: &ObjectStore,
    idx: usize,
    hm: &Heightmap,
    band: f32,
    mat_dir: Option<&std::path::Path>,
    textures: &mut dyn FnMut(Uuid) -> Option<usize>,
) -> Option<BakeBox> {
    let o = store.get(idx)?;
    let (pos, rot) = placement(store, idx, hm, band)?;
    // Grass keeps a fixed leaf green: a tuft-sized box reads as vegetation.
    // Anything else keeps its face colour, which is a plain colour, not an
    // asset id. Legacy trees never bake here: `snapshot_tree` grows their
    // procedural mesh instead. Only an opaque, non-phantom volume counts as
    // a shell only when its real shape and all its faces are known solid.
    let phantom = o.update_flags & PRIM_PHANTOM != 0;
    let (colors, textures_per_face, uvs, shell) = if o.pcode == LL_PCODE_VOLUME {
        let mut colors = [[1.0; 4]; 6];
        let mut textures_per_face = [None; 6];
        let mut uvs = [FaceUv::default(); 6];
        let mut opaque = true;
        let mut solid = o.visual_volume() == aurora_prim::params::VolumeParams::default();
        for (side, te_face) in BOX_FACE_TE.iter().enumerate() {
            // The prim's TextureEntry numbers its faces the way the Legacy
            // Viewer does (top cap first), not the way our box sides are
            // ordered: sample by that index, never by the side.
            let (color, texture, uv) = face_diffuse(o, *te_face, mat_dir, textures);
            // A texture or material may have transparent areas, even when
            // its face tint is opaque. Only the built-in blank is certain.
            solid &= o.visual_texture_face(*te_face).texture == aurora_prim::te::BLANK_TEXTURE
                && object_material(o, *te_face).is_none_or(|id| id.is_nil());
            if color[3] < OPAQUE_ALPHA {
                opaque = false;
            }
            colors[side] = color;
            textures_per_face[side] = texture;
            uvs[side] = uv;
        }
        // A prim whose every face is fully transparent draws nothing: it is a
        // marker, a collision proxy or an alpha-0 shell. Baking it as a box
        // puts an opaque slab where the live view shows nothing.
        if colors.iter().all(|c| c[3] < 1.0 / 255.0) {
            return None;
        }
        (colors, textures_per_face, uvs, !phantom && opaque && solid)
    } else if o.pcode != LL_PCODE_LEGACY_TREE && o.is_tree() {
        ([[0.25, 0.4, 0.18, 1.0]; 6], [None; 6], [FaceUv::default(); 6], false)
    } else {
        return None;
    };
    Some(BakeBox {
        position: pos.to_array(),
        rotation: rot.to_array(),
        scale: o.scale.to_array(),
        colors,
        textures: textures_per_face,
        uvs,
        container: shell,
    })
}

/// Biggest mesh cache file the baker opens: low LODs are small, and anything
/// larger falls back to its box. 2 MB keeps big city buildings meshed;
/// bounds the snapshot thread's reads for a downtown region.
const MAX_MESH_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Most unique textures decoded per bake request: the cell budget picks
/// which faces keep pixels, this one bounds the main thread's decodes.
/// A city of ~7,800 faces referenced 512+ maps and hit the old cap, so the
/// tail (shared tree species among it) baked solid.
pub const MAX_IMAGES_PER_BAKE: usize = 1024;
/// Most triangles decoded per mesh object at the default LOD.
const MAX_MESH_DECODE_TRIS: usize = 2048;
/// Grow the decode cap with the LOD, keeping snapshot reads bounded.
pub fn max_mesh_decode_tris(lod: u32) -> usize {
    (MAX_MESH_DECODE_TRIS << (2 * lod.saturating_sub(1))).min(8192)
}

/// Triangles of decimated mesh geometry kept per object at this mesh LOD:
/// higher LODs decode denser meshes, so a fixed budget loses detail. Four times per level
/// above low (lod 1), the level both the near and the far params are tuned
/// for; lower levels keep the base budget.
pub fn mesh_tris_for_lod(base: u32, lod: u32) -> u32 {
    base.saturating_mul(4u32.saturating_pow(lod.saturating_sub(1)))
}
/// Highest mesh LOD the baker takes: 0 lowest … 3 high, like the asset
/// (`MeshHeader::lods`). A debug knob, low by default like the live view.
pub const MESH_LOD_MAX: u32 = 3;
/// The mesh LOD the baker takes unless the knob says otherwise: 0 lowest
/// (coarsest, the fewest triangles) … 3 highest. One is what the live view
/// draws at impostor distance: coarser levels are coherent simplifications.
pub const MESH_LOD_DEFAULT: u32 = 1;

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

/// The snapshot of one mesh object for the baker: the decoded LOD from the
/// local mesh cache (a debug knob, low by default), or `None` when the
/// object is not a mesh, its asset is missing, or anything about the file
/// looks off — the caller then bakes its box. A missing LOD falls back like
/// the live viewer: the next lower one, else the next higher one. The asset
/// id fetches the bytes and never leaves this function. `textures` maps
/// each submesh's texture id like the box snapshot's.
pub fn snapshot_mesh(
    store: &ObjectStore,
    idx: usize,
    hm: &Heightmap,
    band: f32,
    mesh_dir: &std::path::Path,
    textures: &mut dyn FnMut(Uuid) -> Option<usize>,
    lod: usize,
) -> Option<BakeMesh> {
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
    let requested = header.actual_lod(lod)?;
    let mut candidate = None;
    // A whole, coarser level is preferable to dropping the later faces of a
    // level that exceeds the bounded snapshot budget.
    for level in std::iter::once(requested).chain((0..requested).rev()) {
        let Some((start, len)) = header.lods[level] else { continue };
        let Some(end) = start.checked_add(len) else { continue };
        let section = parts.iter().find_map(|(s, p)| {
            let s = usize::try_from(*s).ok()?;
            (s <= start && s.checked_add(p.len())? >= end).then(|| &p[start - s..end - s])
        });
        let Some(faces) = section.and_then(|section| decode_mesh_lod(section).ok()) else {
            continue;
        };
        // Never let a corrupt position poison the region's bounds.
        if faces.iter().any(|f| {
            f.positions.iter().any(|p| !p.iter().all(|c| c.is_finite())) || f.indices.iter().any(|i| (*i as usize) >= f.positions.len())
        }) {
            continue;
        }
        let triangles: usize = faces.iter().map(|f| f.indices.len() / 3).sum();
        if triangles == 0 {
            continue;
        }
        let fits = triangles <= max_mesh_decode_tris(level as u32);
        candidate = Some((level, faces));
        if fits {
            break;
        }
    }
    let (lod, faces) = candidate?;
    let mut kept = Vec::new();
    let mut tris = 0;
    let decode_cap = max_mesh_decode_tris(lod.min(MESH_LOD_MAX as usize) as u32);
    for (face_no, face) in faces.into_iter().enumerate() {
        let face_tris = face.indices.len() / 3;
        if face_tris == 0 || face.positions.is_empty() {
            continue;
        }
        if tris + face_tris > decode_cap {
            break;
        }
        tris += face_tris;
        kept.push((face_no, face));
    }
    if kept.is_empty() {
        return None;
    }
    let mut colors = Vec::with_capacity(kept.len());
    let mut images = Vec::with_capacity(kept.len());
    let mut uvs = Vec::with_capacity(kept.len());
    for (face_no, _) in &kept {
        let (color, image, uv) = face_diffuse(o, *face_no, Some(mesh_dir), textures);
        colors.push(color);
        images.push(image);
        uvs.push(uv);
    }
    // Every face fully transparent: the mesh draws nothing (an invisible
    // marker or proxy), so it bakes nothing either.
    if colors.iter().all(|c| c[3] < 1.0 / 255.0) {
        return None;
    }
    // Only a solid, opaque shell may hide what is inside it. The scale box
    // stands in for the surface here — an approximation, but the alternative
    // (no mesh shells at all) lets thousands of concealed interior faces
    // spend the vertex budget that visible nearby geometry needs.
    let container = o.update_flags & PRIM_PHANTOM == 0 && colors.iter().all(|c| c[3] >= OPAQUE_ALPHA);
    Some(BakeMesh {
        position: pos.to_array(),
        rotation: rot.to_array(),
        scale: o.scale.to_array(),
        colors,
        faces: kept.into_iter().map(|(_, face)| face).collect(),
        images,
        uvs,
        container,
        budget: None,
    })
}

/// Target triangles for the coarsest generated tree LOD.
pub const TREE_TRIS_PER_OBJECT: u32 = 800;
/// The tree LOD the baker generates: the coarsest — leaves are identical at
/// every level, only the trunk cylinders lose slices.
const TREE_LOD: usize = 3;

/// The snapshot of one legacy tree: its procedural species mesh at the live
/// placement (a uniform `tree_model_scale`, quarter-turned, 0.1 m under —
/// like `scene::plant_model`), wearing the species texture, so the mask
/// list alpha-tests its leaves like the live cutout. `None` for anything
/// but a legacy tree and for the placement failures that drop a box; grass
/// keeps its box.
pub fn snapshot_tree(
    store: &ObjectStore,
    idx: usize,
    hm: &Heightmap,
    band: f32,
    textures: &mut dyn FnMut(Uuid) -> Option<usize>,
) -> Option<BakeMesh> {
    use aurora_prim::tree as legacy_tree;
    let o = store.get(idx)?;
    if o.pcode != LL_PCODE_LEGACY_TREE {
        return None;
    }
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
    let species = legacy_tree::tree_species(o.tree_species);
    let generated = legacy_tree::generate_tree(species, TREE_LOD);
    let mut faces = Vec::with_capacity(generated.faces.len());
    for face in generated.faces {
        // (VolumeFace and MeshFace share the layout: positions, normals,
        // uvs and a u16 triangle list, counter-clockwise.)
        faces.push(aurora_assets::mesh::MeshFace {
            positions: face.positions,
            normals: face.normals,
            uvs: face.uvs,
            indices: face.indices,
            joints: Vec::new(),
            weights: Vec::new(),
            normalized_scale: None,
        });
    }
    if faces.iter().all(|f| f.indices.is_empty() || f.positions.is_empty()) {
        return None;
    }
    // Bark uvs repeat along the trunk while the atlas clamp holds [0, 1]:
    // the trunk samples its edge texels, a flat bark tone at distance.
    let s = legacy_tree::tree_model_scale(o.scale).max(0.001);
    Some(BakeMesh {
        position: (pos - Vec3::Z * 0.1).to_array(),
        rotation: (rot * Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)).to_array(),
        scale: Vec3::splat(s).to_array(),
        colors: vec![[1.0; 4]],
        faces,
        images: vec![textures(species.texture)],
        uvs: vec![FaceUv::default()],
        container: false,
        budget: Some(TREE_TRIS_PER_OBJECT),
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
    // The samples sit at whole metres, 0 .. size-1, but a region is `size`
    // metres wide: the last metre belongs to the neighbour's first sample.
    // A mesh that stopped at `size - 1` left a one-metre crack between two
    // impostors (a visible gap at every seam), so the positions stretch over
    // the region's full width: 1/255 of a metre a patch, invisible, and the
    // seam closes against the neighbour's own first vertex.
    let sx = hm.size_x as f32 / hm.size_x.saturating_sub(1).max(1) as f32;
    let sy = hm.size_y as f32 / hm.size_y.saturating_sub(1).max(1) as f32;
    let mut mesh = BakedMesh {
        verts: Vec::with_capacity((nx * ny) as usize),
        indices: Vec::with_capacity((nx.saturating_sub(1) * ny.saturating_sub(1) * 6) as usize),
        atlas: None,
    };
    for gy in 0..ny {
        for gx in 0..nx {
            let x = xs[gx as usize] as f32;
            let y = ys[gy as usize] as f32;
            let h = hm.sample(x, y);
            mesh.verts.push(BakedVert {
                pos: [x * sx, y * sy, h],
                normal: terrain_normal(hm, x as i32, y as i32),
                color: terrain_color(comp, hm, water, x, y, h),
                // Planar over the region bounds: the splat's texel of this
                // ground, clamped at the edges. Stretched with the positions
                // so the last texel reaches the region's edge.
                uv: [
                    ((x * sx) / hm.size_x as f32).clamp(0.0, 1.0),
                    ((y * sy) / hm.size_y as f32).clamp(0.0, 1.0),
                ],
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
                uv: edge.uv,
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

/// The TextureEntry face index of each [`BOX_FACES`] side. The Legacy Viewer
/// numbers a box by `LLVolume::createVolumeFaces`: the top cap first, then
/// the four outer sides (from the profile's first vertex: -Y, +X, +Y, -X),
/// then the bottom cap (indra/llprimitive/llprimitive.h, `LL_FACE_PATH_BEGIN`
/// and `LL_FACE_OUTER_SIDE_0`). A prim's top texture is face 0, so sampling
/// by our own side order put a wall's map on the roof: roads, textured only
/// on top, baked white.
const BOX_FACE_TE: [usize; 6] = [2, 4, 3, 1, 0, 5];

/// Box corners in face UV space: each quad maps its whole cell.
const QUAD_UV: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

fn push_box(mesh: &mut BakedMesh, b: &BakeBox, cells: &[UvRect; 6]) {
    let pos = Vec3::from_array(b.position);
    let rot = Quat::from_array(b.rotation).normalize();
    let scale = Vec3::from_array(b.scale);
    for (((corners, n), cell), face_color) in BOX_FACES.iter().zip(cells.iter()).zip(b.colors.iter()) {
        let color = [
            to_u8_channel(face_color[0]),
            to_u8_channel(face_color[1]),
            to_u8_channel(face_color[2]),
            to_u8_channel(face_color[3]),
        ];
        let base = mesh.verts.len() as u32;
        let normal = (rot * Vec3::from_array(*n)).to_array();
        for (k, c) in corners.iter().enumerate() {
            let p = pos + rot * (Vec3::from_array(BOX_CORNERS[*c]) * scale);
            let q = QUAD_UV[k];
            mesh.verts.push(BakedVert {
                pos: p.to_array(),
                normal,
                color,
                uv: [cell.u0 + q[0] * (cell.u1 - cell.u0), cell.v0 + q[1] * (cell.v1 - cell.v0)],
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

/// How much of the region a mesh covers: its largest bounding face, not its
/// volume. A road connector is thin but wide — a few square metres of screen
/// for a fraction of a cubic metre — and ordering (and sharing the triangle
/// budget) by volume buried it under compact clutter until it was cut.
fn mesh_area(m: &BakeMesh) -> f32 {
    let s = Vec3::from_array(m.scale).abs();
    (s.x * s.y).max(s.y * s.z).max(s.z * s.x)
}

/// Boxes too broken to emit (and to spend image decodes on): non-finite
/// or degenerate scales. `bake` filters with this; keep them together.
fn keep_box(b: &BakeBox) -> bool {
    Vec3::from_array(b.position).is_finite()
        && Quat::from_array(b.rotation).is_finite()
        && Vec3::from_array(b.scale).is_finite()
        && Vec3::from_array(b.scale).min_element() > 0.0
        && Vec3::from_array(b.scale).max_element() <= 1024.0
}

/// Ground above a box point by this still reads as buried: the bilinear
/// slope tilts between samples, so a grazing top stays.
const BURIED_MARGIN: f32 = 0.05;

/// Whether a box sits fully under the terrain: its centre and every corner
/// below the heightfield. Foundations and half-buried walls keep baking;
/// only what the opaque ground hides everywhere bakes nothing. Water stays
/// out of it: drowned ground still shows through. Unstreamed or
/// out-of-region ground keeps the box: burying against zero-fill would erase
/// what the next patch raises.
pub fn buried(b: &BakeBox, hm: &Heightmap) -> bool {
    let pos = Vec3::from_array(b.position);
    let rot = Quat::from_array(b.rotation).normalize();
    let scale = Vec3::from_array(b.scale);
    if !pos.is_finite() || !rot.is_finite() || !scale.is_finite() {
        return false;
    }
    let corners = BOX_CORNERS.iter().map(|c| pos + rot * (Vec3::from_array(*c) * scale));
    corners.chain(std::iter::once(pos)).all(|p| {
        p.x >= 0.0
            && p.y >= 0.0
            && hm
                .received_height(p.x as u32, p.y as u32)
                .is_some_and(|ground| ground > p.z + BURIED_MARGIN)
    })
}

/// Temporary image indices in the order the baker emits their faces
/// (meshes biggest first, then boxes, deduplicated): decode in this order
/// and the image budget serves the faces that keep textured cells, instead
/// of whichever the object store happened to iterate first. Mirrors the
/// sorts in `bake` (which additionally truncates dropped tails, whose ids
/// decode last); keep them together.
pub fn image_decode_order(boxes: &[BakeBox], meshes: &[BakeMesh]) -> Vec<usize> {
    let mut ordered_meshes: Vec<&BakeMesh> = meshes.iter().collect();
    ordered_meshes.sort_by(|a, b| mesh_area(b).partial_cmp(&mesh_area(a)).unwrap_or(std::cmp::Ordering::Equal));
    let mut ordered_boxes: Vec<&BakeBox> = boxes.iter().filter(|b| keep_box(b)).collect();
    ordered_boxes.sort_by(|a, b| box_volume(b).partial_cmp(&box_volume(a)).unwrap_or(std::cmp::Ordering::Equal));
    let mut seen = std::collections::HashSet::new();
    let mut order = Vec::new();
    for m in ordered_meshes {
        for index in m.images.iter().flatten() {
            if seen.insert(*index) {
                order.push(*index);
            }
        }
    }
    for index in ordered_boxes.iter().flat_map(|b| b.textures.iter().flatten()) {
        if seen.insert(*index) {
            order.push(*index);
        }
    }
    order
}

/// Decode deduplicated images biggest face first: `ids` parallels the
/// snapshots' temporary indices, `order` is their emission order from
/// `image_decode_order`. Decodes until `cap` images resolve; a decode that
/// fails counts as missed and the next id is tried, ids never attempted
/// count as capped. Returns the images and the temporary-to-final index
/// remap (`None` bakes solid).
pub fn resolve_images(
    ids: &[Uuid],
    order: &[usize],
    cap: usize,
    decode: &dyn Fn(Uuid) -> Option<BakeImage>,
) -> (Vec<BakeImage>, Vec<Option<usize>>, usize, usize) {
    let mut images = Vec::new();
    let mut remap: Vec<Option<usize>> = vec![None; ids.len()];
    let mut attempted = vec![false; ids.len()];
    let mut missed = 0usize;
    for &temp in order {
        if images.len() >= cap || attempted[temp] {
            continue;
        }
        attempted[temp] = true;
        match decode(ids[temp]) {
            Some(image) => {
                remap[temp] = Some(images.len());
                images.push(image);
            }
            None => missed += 1,
        }
    }
    // Only ids the baker emits count: a dropped box's texture is neither
    // attempted nor reported.
    let capped = order.iter().filter(|temp| !attempted[**temp]).count();
    (images, remap, missed, capped)
}

/// Whether a point sits inside an oriented box: the offset into the box's
/// local frame, within its half extents on every axis.
fn centre_inside(position: [f32; 3], rotation: [f32; 4], scale: [f32; 3], point: [f32; 3]) -> bool {
    let offset = Vec3::from_array(point) - Vec3::from_array(position);
    let local = Quat::from_array(rotation).inverse() * offset;
    let half = Vec3::from_array(scale).abs() * 0.5;
    local.x.abs() <= half.x && local.y.abs() <= half.y && local.z.abs() <= half.z
}

/// Whether an object's whole extent sits inside an oriented shell box: its
/// centre and every corner of its scale box, in world space. A wall or roof
/// whose end pokes through the shell is visible from outside and must bake;
/// only what the opaque shell hides on every side bakes nothing. A mesh's
/// scale box is used only for the extent of an object being tested.
fn fully_inside(
    shell_position: [f32; 3],
    shell_rotation: [f32; 4],
    shell_scale: [f32; 3],
    position: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
) -> bool {
    let pos = Vec3::from_array(position);
    let rot = Quat::from_array(rotation).normalize();
    let extents = Vec3::from_array(scale).abs() * 0.5;
    if !pos.is_finite() || !rot.is_finite() || !extents.is_finite() {
        return false;
    }
    let corners = BOX_CORNERS.iter().map(|c| pos + rot * (Vec3::from_array(*c) * extents * 2.0));
    corners
        .chain(std::iter::once(pos))
        .all(|p| centre_inside(shell_position, shell_rotation, shell_scale, p.to_array()))
}

/// Drop the interior: objects whose whole extent sits inside a strictly
/// bigger opaque, non-phantom shell bake nothing — its walls hide them — so
/// furniture stops stealing textured cells and image decodes from walls
/// and roofs. Centre alone is not enough: a wall or roof poking through the
/// shell is visible from outside. Returns the survivors (order kept) and the
/// culled count.
/// Only shells of at least `MIN_CONTAINER_VOLUME` contain, so sheds and
/// fences never swallow their neighbours; a shell inside a bigger shell
/// still swallows what is inside it. Degenerate boxes stay out of both
/// sides: the baker drops them anyway.
pub fn cull_interiors(boxes: Vec<BakeBox>, meshes: Vec<BakeMesh>) -> (Vec<BakeBox>, Vec<BakeMesh>, usize) {
    struct Shell {
        position: [f32; 3],
        rotation: [f32; 4],
        scale: [f32; 3],
        volume: f32,
    }
    let mut shells: Vec<Shell> = Vec::new();
    for b in &boxes {
        if b.container && keep_box(b) && box_volume(b) >= MIN_CONTAINER_VOLUME {
            shells.push(Shell {
                position: b.position,
                rotation: b.rotation,
                scale: b.scale,
                volume: box_volume(b),
            });
        }
    }
    // The same conservative rule for meshes: an opaque, non-phantom one can
    // hide its interior. Without these shells the visible objects lose the
    // vertex budget to the thousands of faces the big buildings conceal.
    for m in &meshes {
        if m.container && mesh_volume(m) >= MIN_CONTAINER_VOLUME {
            shells.push(Shell {
                position: m.position,
                rotation: m.rotation,
                scale: m.scale,
                volume: mesh_volume(m),
            });
        }
    }
    // Biggest first: only strictly bigger shells contain, so equal volumes
    // never cull each other, and each survivor is tested against few shells.
    shells.sort_by(|a, b| b.volume.partial_cmp(&a.volume).unwrap_or(std::cmp::Ordering::Equal));
    let swallowed = |position: [f32; 3], rotation: [f32; 4], scale: [f32; 3], volume: f32| {
        shells
            .iter()
            .take_while(|shell| shell.volume > volume)
            .any(|shell| fully_inside(shell.position, shell.rotation, shell.scale, position, rotation, scale))
    };
    let before = boxes.len() + meshes.len();
    let kept_boxes: Vec<BakeBox> = boxes
        .into_iter()
        .filter(|b| !keep_box(b) || !swallowed(b.position, b.rotation, b.scale, box_volume(b)))
        .collect();
    let kept_meshes: Vec<BakeMesh> = meshes
        .into_iter()
        .filter(|m| !swallowed(m.position, m.rotation, m.scale, mesh_volume(m)))
        .collect();
    let culled = before - (kept_boxes.len() + kept_meshes.len());
    (kept_boxes, kept_meshes, culled)
}

/// Append a mesh with topology-aware simplification, retaining complete
/// faces when the soft budget cannot be reached without breaking them.
/// `hard_budget` and the upload vertex limit still bound the whole bake.
fn push_mesh(mesh: &mut BakedMesh, m: &BakeMesh, budget: u32, hard_budget: u32, cells: &[UvRect]) -> u32 {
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
        if added >= hard_budget {
            break;
        }
        let face_tris = face.indices.len() / 3;
        if face_tris == 0 {
            continue;
        }
        // Proportional share of the object budget, at least one triangle.
        let keep = (budget as usize * face_tris / total.max(1)).max(1).min(face_tris);
        if face.positions.iter().flatten().any(|v| !v.is_finite()) || face.indices.iter().any(|&i| usize::from(i) >= face.positions.len()) {
            continue;
        }
        let source: Vec<u32> = face.indices.as_chunks::<3>().0.iter().flatten().map(|&i| u32::from(i)).collect();
        let indices = if keep < face_tris {
            meshopt::simplify_decoder(&source, &face.positions, keep * 3, 0.05, meshopt::SimplifyOptions::empty(), None)
        } else {
            source
        };
        let triangles = indices.len() / 3;
        let smooth = face.normals.len() == face.positions.len() && face.uvs.len() == face.positions.len();
        let vertices = if smooth {
            let mut used = vec![false; face.positions.len()];
            for &index in &indices {
                used[index as usize] = true;
            }
            used.into_iter().filter(|&v| v).count()
        } else {
            indices.len()
        };
        if triangles == 0 || triangles > (hard_budget - added) as usize || vertices > MAX_BAKE_VERTS.saturating_sub(mesh.verts.len()) {
            continue;
        }
        let face_color = m.colors.get(face_no).or(m.colors.last()).copied().unwrap_or(fallback_color);
        let color = [
            to_u8_channel(face_color[0]),
            to_u8_channel(face_color[1]),
            to_u8_channel(face_color[2]),
            to_u8_channel(face_color[3]),
        ];
        let Some(cell) = cells.get(face_no).copied() else { continue };
        let project = |mu: f32, mv: f32| {
            [
                cell.u0 + mu.clamp(0.0, 1.0) * (cell.u1 - cell.u0),
                cell.v0 + mv.clamp(0.0, 1.0) * (cell.v1 - cell.v0),
            ]
        };
        let world_of = |index: u16| pos + rot * (Vec3::from_array(face.positions[index as usize]) * scale);
        if smooth {
            // Smooth: share vertices, rotate the asset normals, remap the
            // asset texture coordinates into the cell.
            let mut remap: Vec<Option<u32>> = vec![None; face.positions.len()];
            for tri in indices.as_chunks::<3>().0 {
                let mut vs = [0u32; 3];
                for (k, index) in tri.iter().enumerate() {
                    let vi = *index as usize;
                    if let Some(v) = remap.get(vi).copied().flatten() {
                        vs[k] = v;
                        continue;
                    }
                    let n = face.normals[vi];
                    let t = face.uvs[vi];
                    let v = mesh.verts.len() as u32;
                    mesh.verts.push(BakedVert {
                        pos: world_of(*index as u16).to_array(),
                        normal: (rot * Vec3::from_array(n)).normalize_or_zero().to_array(),
                        color,
                        uv: project(t[0], t[1]),
                    });
                    remap[vi] = Some(v);
                    vs[k] = v;
                }
                mesh.indices.extend_from_slice(&vs);
                added += 1;
            }
        } else {
            // Flat: fresh vertices per triangle carry its geometric normal
            // and the cell's corners.
            for tri in indices.as_chunks::<3>().0 {
                let (a, b, c) = (world_of(tri[0] as u16), world_of(tri[1] as u16), world_of(tri[2] as u16));
                let normal = (b - a).cross(c - a).normalize_or_zero().to_array();
                let base = mesh.verts.len() as u32;
                for (p, q) in [a, b, c].iter().zip(QUAD_UV.iter()) {
                    mesh.verts.push(BakedVert {
                        pos: p.to_array(),
                        normal,
                        color,
                        uv: project(q[0], q[1]),
                    });
                }
                mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
                added += 1;
            }
        }
    }
    added
}

/// A cell of the atlas in normalized coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UvRect {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
}

/// One paintable face in emission order: meshes biggest first, then boxes.
#[derive(Clone, Copy, Debug)]
struct PaintFace {
    /// Index into the request's images (`None`: solid-colour cell).
    image: Option<usize>,
    tint: [u8; 4],
    /// Largest side's face area in square metres: picks the cell size.
    area: f32,
    /// How the image tiles across the face.
    uv: FaceUv,
}

/// The bucket a texture repeat falls in: 1, 2, 4 or 8 tiles. Quantising
/// keeps cell sharing alive (a unique cell per repeat would blow the cell
/// budget): a wall repeating 3.9 times reads as 4.
fn repeat_bucket(scale: [f32; 2]) -> [u8; 2] {
    let bucket = |s: f32| {
        if !s.is_finite() || s <= 1.25 {
            1
        } else if s <= 3.0 {
            2
        } else if s <= 6.0 {
            4
        } else {
            8
        }
    };
    [bucket(scale[0]), bucket(scale[1])]
}

/// One atlas cell's content: every face with this image and tint samples
/// it, so a repeated window texture is painted once, not per window.
#[derive(Clone, Copy, Debug)]
struct PaintCell {
    /// Index into the request's images (`None`: solid-colour cell).
    image: Option<usize>,
    tint: [u8; 4],
    /// Largest face area in the group in square metres: picks the cell size.
    area: f32,
    /// Times the image tiles across the cell (bucketed): faces sharing an
    /// image and tint but repeating differently need different cells.
    reps: [u8; 2],
    /// The first face's tile shift; faces sharing a cell share it.
    offset: [f32; 2],
}

/// Shelf allocator for the atlas: deterministic for a face order.
struct AtlasPacker {
    side: u16,
    x: u16,
    y: u16,
    row_h: u16,
}

impl AtlasPacker {
    fn place(&mut self, w: u16, h: u16) -> Option<(u16, u16)> {
        if w > self.side || h > self.side {
            return None;
        }
        if self.x + w > self.side {
            self.y += self.row_h;
            self.x = 0;
            self.row_h = 0;
        }
        if self.y + h > self.side {
            return None;
        }
        let at = (self.x, self.y);
        self.x += w;
        self.row_h = self.row_h.max(h);
        Some(at)
    }
}

fn cell_side(area: f32, textured: bool) -> u16 {
    if !textured {
        4
    } else if area >= 16.0 {
        128
    } else if area >= 4.0 {
        64
    } else if area >= 1.0 {
        // Small trim, windows and doors: a 32 px cell reads at impostor
        // distance and quadruples how many of them fit the atlas.
        32
    } else {
        // Foliage bits and tiny trim: a 16 px cell still reads at impostor
        // distance, and the atlas mipmaps blur it like the rest.
        16
    }
}

/// Lay the cells out in the atlas after the terrain splat, biggest first as
/// emitted: the splat's rect, then one rect per cell. `detail` scales a
/// cell's area before its size tier is chosen, so a full sheet is laid out
/// at half or quarter detail rather than dropping cells. `None` when the
/// layout does not fit: nothing is assigned, so the caller can try another
/// plan.
fn try_pack(side: u16, splat: u16, faces: &[PaintCell], detail: f32) -> Option<(UvRect, Vec<UvRect>)> {
    let mut packer = AtlasPacker {
        side,
        x: 0,
        y: 0,
        row_h: 0,
    };
    let (sx, sy) = packer.place(splat, splat)?;
    let splat_rect = UvRect {
        u0: sx as f32 / side as f32,
        v0: sy as f32 / side as f32,
        u1: (sx + splat) as f32 / side as f32,
        v1: (sy + splat) as f32 / side as f32,
    };
    let mut rects = Vec::with_capacity(faces.len());
    for face in faces {
        let cell = cell_side(face.area * detail, face.image.is_some());
        // One texel of margin around every cell, filled by
        // `dilate_cell`: mipmaps blend across borders, and a bare cell
        // edge drags its neighbour's colour into every small cell.
        let (x, y) = packer.place(cell + 2, cell + 2)?;
        rects.push(UvRect {
            u0: (x + 1) as f32 / side as f32,
            v0: (y + 1) as f32 / side as f32,
            u1: (x + 1 + cell) as f32 / side as f32,
            v1: (y + 1 + cell) as f32 / side as f32,
        });
    }
    Some((splat_rect, rects))
}

/// AURORA_IMPOSTOR_ATLAS: writes a bake's atlas as a 24-bit BMP, so a bake
/// that looks wrong can be checked against what the atlas actually holds.
/// Debug only: nothing reads this back, and the file never enters the store.
fn dump_atlas(path: &std::path::Path, side: u16, rgba: &[u8]) {
    let s = side as usize;
    let row = (s * 3).div_ceil(4) * 4;
    let mut out = Vec::with_capacity(54 + row * s);
    let size = (54 + row * s) as u32;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(s as i32).to_le_bytes());
    out.extend_from_slice(&(s as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((row * s) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for y in (0..s).rev() {
        for x in 0..s {
            let o = (y * s + x) * 4;
            let px = rgba.get(o..o + 4).unwrap_or(&[0, 0, 0, 255]);
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        out.resize(out.len() + (row - s * 3), 0);
    }
    if let Err(e) = std::fs::write(path, out) {
        log::warn!("impostor atlas dump to {} failed: {e}", path.display());
    } else {
        log::info!("impostor atlas dumped to {}", path.display());
    }
}

/// Copy a source image into an atlas cell with a diffuse tint, box-filtered.
/// Source rows run bottom-up into the cell: the upload pre-flips V like the
/// colour texture and the legacy shader flips it back, so authored content
/// must arrive flipped to read upright, like the live scene's flipped
/// textures.
fn blit_image(
    src: &[u8],
    sw: u32,
    sh: u32,
    tint: [u8; 4],
    dst: &mut [u8],
    side: u16,
    dx: u16,
    dy: u16,
    dw: u16,
    dh: u16,
    reps: [u8; 2],
    offset: [f32; 2],
) {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    let (dw, dh) = (u32::from(dw), u32::from(dh));
    // A tiled or shifted face samples its source through the tile grid: the
    // pattern must arrive `reps` times across the cell, in the same flipped
    // frame as the box-filtered path, or one tile stretches over the wall.
    let tiled = reps[0] > 1 || reps[1] > 1 || offset[0] != 0.0 || offset[1] != 0.0;
    let (ru, rv) = (f32::from(reps[0].max(1)), f32::from(reps[1].max(1)));
    for y in 0..dh {
        for x in 0..dw {
            let o = ((dy as usize + y as usize) * side as usize + dx as usize + x as usize) * 4;
            if tiled {
                // Nearest texel through the tile: tiling is high frequency
                // and a point sample keeps the pattern crisp instead of
                // averaging four tiles into mush.
                let su = ((x as f32 + 0.5) / dw as f32 * ru + offset[0]).rem_euclid(1.0);
                let sv = (1.0 - (y as f32 + 0.5) / dh as f32) * rv + offset[1];
                let sv = sv.rem_euclid(1.0);
                let sx = ((su * sw as f32) as u32).min(sw - 1);
                let sy = (((1.0 - sv) * sh as f32) as u32).min(sh - 1);
                let p = (sy * sw + sx) as usize * 4;
                let Some(px) = src.get(p..p + 4) else { continue };
                if let Some(cell) = dst.get_mut(o..o + 4) {
                    for k in 0..3 {
                        cell[k] = (px[k] as u32 * tint[k] as u32 / 255) as u8;
                    }
                    cell[3] = (px[3] as u32 * tint[3] as u32 / 255) as u8;
                }
                continue;
            }
            // Flipped vertically (see above): ceil keeps single-texel sources
            // from truncating to an empty range.
            let y0 = (sh * dh - (y + 1) * sh) / dh;
            let y1 = (sh * dh - y * sh).div_ceil(dh);
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw).div_ceil(dw);
            // Alpha-weighted: transparent texels carry stale RGB (usually
            // black), and unweighted averaging drags cutouts dark — a leaf
            // card blitted small bakes black instead of green. Weight the
            // colour by the alpha it rides with, like the coverage it has.
            let mut rgb = [0u32; 3];
            let mut alpha = 0u32;
            let mut n = 0u32;
            for sy in y0.min(sh.saturating_sub(1))..y1.min(sh) {
                for sx in x0.min(sw.saturating_sub(1))..x1.min(sw) {
                    let p = (sy * sw + sx) as usize * 4;
                    if let Some(px) = src.get(p..p + 4) {
                        let a = px[3] as u32;
                        for k in 0..3 {
                            rgb[k] += px[k] as u32 * a;
                        }
                        alpha += a;
                        n += 1;
                    }
                }
            }
            if let Some(cell) = dst.get_mut(o..o + 4) {
                for k in 0..3 {
                    cell[k] = ((rgb[k] / alpha.max(1)) * tint[k] as u32 / 255) as u8;
                }
                cell[3] = ((alpha / n.max(1)) * tint[3] as u32 / 255) as u8;
            }
        }
    }
}

/// Extend a cell's edge texels one pixel into its reserved margin: mipmaps
/// blend across cell borders at distance, and without the gutter a white
/// cell bleeds into its neighbour and every small cell washes out.
fn dilate_cell(dst: &mut [u8], side: u16, dx: u16, dy: u16, dw: u16, dh: u16) {
    let s = side as usize;
    let (x0, y0) = (dx as usize, dy as usize);
    let (w, h) = (dw as usize, dh as usize);
    if w == 0 || h == 0 || x0 == 0 || y0 == 0 || x0 + w >= s || y0 + h >= s {
        return;
    }
    let copy = |dst: &mut [u8], from: (usize, usize), to: (usize, usize)| {
        let a = (from.1 * s + from.0) * 4;
        let b = (to.1 * s + to.0) * 4;
        if let (Some(src), true) = (dst.get(a..a + 4).map(<[u8]>::to_vec), b + 4 <= dst.len()) {
            dst[b..b + 4].copy_from_slice(&src);
        }
    };
    for x in x0..x0 + w {
        copy(dst, (x, y0), (x, y0 - 1));
        copy(dst, (x, y0 + h - 1), (x, y0 + h));
    }
    for y in y0..y0 + h {
        copy(dst, (x0, y), (x0 - 1, y));
        copy(dst, (x0 + w - 1, y), (x0 + w, y));
    }
    // Corners, from the texels just extended.
    copy(dst, (x0, y0 - 1), (x0 - 1, y0 - 1));
    copy(dst, (x0 + w - 1, y0 - 1), (x0 + w, y0 - 1));
    copy(dst, (x0, y0 + h), (x0 - 1, y0 + h));
    copy(dst, (x0 + w - 1, y0 + h), (x0 + w, y0 + h));
}

/// IMG_ALPHA_GRAD's 256-byte alpha ramp (env.wgsl `TERRAIN_ALPHA_RAMP`,
/// Second Life viewer, LGPL 2.1): 255 down to 0, eased at both ends. Four
/// 8-bit texels per word, first texel in the low byte. Kept word-packed
/// like the shader so the port stays obviously identical.
const TERRAIN_ALPHA_RAMP: [u32; 64] = [
    0xfdfdfeff, 0xfbfbfbfc, 0xf9f9fafa, 0xf6f6f7f7, 0xf3f4f4f5, 0xf0f1f1f2, 0xedeeeeef, 0xeaeaebec, 0xe6e7e7e8, 0xe3e3e4e5, 0xdfe0e1e2,
    0xdbdcdddf, 0xd7d9d9da, 0xd3d5d5d7, 0xcfd0d2d3, 0xcbcccdcf, 0xc7c8c9ca, 0xc2c3c5c6, 0xbebfc0c1, 0xb9babbbd, 0xb5b6b7b9, 0xb0b1b2b4,
    0xabacaeaf, 0xa7a8a9ab, 0xa2a4a4a6, 0x9d9ea0a1, 0x989a9b9c, 0x94959697, 0x8f8f9193, 0x8a8a8c8d, 0x84868788, 0x80818283, 0x7b7b7d7e,
    0x7676787a, 0x70727374, 0x6c6c6f6f, 0x6768696a, 0x62636466, 0x5d5e5f61, 0x585a5b5c, 0x53545657, 0x4f505152, 0x4a4c4d4e, 0x45474849,
    0x41424344, 0x3d3d3f3f, 0x38393a3b, 0x34353537, 0x2f303232, 0x2c2c2e2f, 0x2728292b, 0x23242527, 0x20212223, 0x1d1e1e1f, 0x19191b1c,
    0x15161718, 0x12131415, 0x0f101111, 0x0c0d0d0f, 0x090a0a0b, 0x06070909, 0x04050506, 0x02020303, 0x00010101,
];

fn terrain_ramp_texel(i: u32) -> f32 {
    ((TERRAIN_ALPHA_RAMP[(i >> 2) as usize] >> ((i & 3) * 8)) & 0xff) as f32 / 255.0
}

/// The ramp sampled with linear filtering and clamp addressing, texel
/// centres at `(i + 0.5) / 256` (env.wgsl `terrain_ramp`).
fn terrain_ramp(u: f32) -> f32 {
    let x = (u * 256.0 - 0.5).clamp(0.0, 255.0);
    let i = x as u32;
    let f = x - i as f32;
    terrain_ramp_texel(i) * (1.0 - f) + terrain_ramp_texel((i + 1).min(255)) * f
}

/// Classic terrain layer weights for a composition value in [0, 3]
/// (env.wgsl `terrain_weights`, terrainF.glsl): always sum to 1.
fn terrain_weights(c: f32) -> [f32; 4] {
    let a1 = terrain_ramp(c);
    let a2 = terrain_ramp(c - 2.0);
    let af = terrain_ramp(c - 1.0);
    [af * a1, af * (1.0 - a1), (1.0 - af) * a2, (1.0 - af) * (1.0 - a2)]
}

/// Classic detail textures repeat every 12 m (the live record's `uv_st`,
/// env.wgsl `terrain_color_raw`): region metres over 12, wrapped.
const DETAIL_REPEAT_M: f32 = 12.0;

/// Nearest detail texel at region ground coords, wrapped. A splat texel
/// covers many detail texels and the atlas mipmaps at upload, so no
/// filtering here. Detail tilings are noise-like; orientation against the
/// live view is irrelevant.
fn sample_detail(image: &BakeImage, gx: f32, gy: f32) -> Option<[f32; 3]> {
    let (sw, sh) = (image.size[0] as usize, image.size[1] as usize);
    if sw == 0 || sh == 0 || image.rgba.len() < sw * sh * 4 {
        return None;
    }
    let dx = (gx.rem_euclid(DETAIL_REPEAT_M) / DETAIL_REPEAT_M * sw as f32) as usize % sw;
    let dy = (gy.rem_euclid(DETAIL_REPEAT_M) / DETAIL_REPEAT_M * sh as f32) as usize % sh;
    let px = image.rgba.get((dy * sw + dx) * 4..(dy * sw + dx) * 4 + 4)?;
    Some([px[0] as f32, px[1] as f32, px[2] as f32])
}

/// The terrain splat: the region's detail textures blended by the classic
/// composition weights where cached, procedural composition colours where
/// not. Texel (col, row) holds the ground at `(col, 1 - row)` in normalized
/// region space: like the blitted cells, the splat is authored flipped,
/// because the upload path pre-flips V like the colour texture and the
/// legacy shader flips it back. A terrain vertex then samples the splat
/// texel of its own ground.
fn paint_splat(
    rgba: &mut [u8],
    side: u16,
    splat: u16,
    hm: &Heightmap,
    comp: &Composition,
    water: f32,
    size: (u32, u32),
    ground: &[Option<usize>; 4],
    images: &[BakeImage],
) {
    for row in 0..splat {
        for col in 0..splat {
            let gx = (col as f32 + 0.5) / splat as f32 * size.0 as f32;
            let gy = (1.0 - (row as f32 + 0.5) / splat as f32) * size.1 as f32;
            let h = hm.sample(gx, gy);
            let weights = terrain_weights(comp.value(hm, gx, gy, h).clamp(0.0, 3.0));
            let mut rgb = [0.0f32; 3];
            for (i, w) in weights.iter().enumerate() {
                let layer = ground[i]
                    .and_then(|g| images.get(g))
                    .and_then(|image| sample_detail(image, gx, gy))
                    .unwrap_or(BAND_COLORS[i].map(|c| c * 255.0));
                for k in 0..3 {
                    rgb[k] += w * layer[k];
                }
            }
            if h < water {
                let t = ((water - h) / 4.0).clamp(0.0, 0.8);
                for k in 0..3 {
                    rgb[k] += (WATER_COLOR[k] * 255.0 - rgb[k]) * t;
                }
            }
            let o = (row as usize * side as usize + col as usize) * 4;
            if let Some(px) = rgba.get_mut(o..o + 4) {
                px.copy_from_slice(&[
                    rgb[0].clamp(0.0, 255.0) as u8,
                    rgb[1].clamp(0.0, 255.0) as u8,
                    rgb[2].clamp(0.0, 255.0) as u8,
                    255,
                ]);
            }
        }
    }
}

/// Reduce a region to its impostor mesh, or `None` when the request itself
/// is unusable (no size, heights that do not fill it, a bad water level).
/// The mesh never holds more than `params.max_tris` triangles: objects keep
/// up to half the budget — boxes first (exact cost, always fits, so the
/// architecture always bakes), then decimated meshes biggest first with
/// whatever remains — and the terrain step doubles until the rest fits.
/// The packed atlas always accompanies the mesh (payload v3); version 2
/// files still decode colour-only.
pub fn bake(req: &BakeRequest, params: BakeParams) -> Option<(BakedRegion, BakeStats)> {
    if req.size.0 == 0 || req.size.1 == 0 {
        return None;
    }
    if req.heights.len() != (req.size.0 * req.size.1) as usize
        || !req.water_height.is_finite()
        || req.heights.iter().any(|h| !h.is_finite())
    {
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
    let mut boxes: Vec<BakeBox> = req.boxes.iter().copied().filter(keep_box).collect();
    // Under the terrain bakes nothing: the opaque ground hides it, and its
    // faces would steal textured cells and image decodes from what shows.
    let buried_before = boxes.len();
    boxes.retain(|b| !buried(b, &hm));
    let buried_culled = buried_before - boxes.len();
    boxes.sort_by(|a, b| box_volume(b).partial_cmp(&box_volume(a)).unwrap_or(std::cmp::Ordering::Equal));
    let boxes_dropped = boxes.len().saturating_sub(params.max_objects);
    boxes.truncate(params.max_objects);
    let mut meshes: Vec<&BakeMesh> = req.meshes.iter().collect();
    meshes.sort_by(|a, b| mesh_area(b).partial_cmp(&mesh_area(a)).unwrap_or(std::cmp::Ordering::Equal));
    // Sub-metre meshes bake nothing: at impostor range they are sub-pixel,
    // and their decimated shards read as litter on the ground. The largest
    // extent decides, so thin-but-wide pieces (road connectors) stay.
    let decor_before = meshes.len();
    meshes.retain(|m| m.budget.is_some() || Vec3::from_array(m.scale).abs().max_element() >= MIN_MESH_EXTENT_M);
    let decor_dropped = decor_before - meshes.len();
    // A mesh needs enough triangles to read as its own shape. The emission
    // loop below keeps whole meshes while the object budget can pay that
    // minimum, so nothing is baked as a handful of shreds: this only
    // remembers how many there were to report.
    let mesh_room = meshes.len();
    // Faces in emission order (meshes biggest first, then boxes): textured
    // cells for the first faces with cached pixels, solid cells after.
    let mut faces: Vec<PaintFace> = Vec::new();
    for m in &meshes {
        let s = Vec3::from_array(m.scale).abs();
        for (face_no, face) in m.faces.iter().enumerate() {
            // The face's world-space extent, not the object scale: a tree
            // is metres tall on a sub-metre uniform scale, and a scaled-down
            // unit model wears a mansion's footprint. Rotation preserves
            // area, so the unrotated extents measure the cell it needs.
            let mut lo = Vec3::splat(f32::MAX);
            let mut hi = Vec3::splat(f32::MIN);
            for p in &face.positions {
                let v = Vec3::from_array(*p);
                lo = lo.min(v);
                hi = hi.max(v);
            }
            let e = (hi - lo).max(Vec3::ZERO) * s;
            let area = (e.x * e.y).max(e.y * e.z).max(e.z * e.x);
            let tint = m.colors.get(face_no).or(m.colors.last()).copied().unwrap_or([1.0; 4]);
            let uv = m.uvs.get(face_no).copied().unwrap_or_default();
            faces.push(PaintFace {
                image: m.images.get(face_no).copied().flatten(),
                tint: [
                    to_u8_channel(tint[0]),
                    to_u8_channel(tint[1]),
                    to_u8_channel(tint[2]),
                    to_u8_channel(tint[3]),
                ],
                area,
                uv,
            });
        }
    }
    for b in &boxes {
        let s = Vec3::from_array(b.scale).abs();
        let area = (s.x * s.y).max(s.y * s.z).max(s.z * s.x);
        for side in 0..6 {
            // Debug switch: boxes yellow, so a picture separates the shapes
            // that are prims from those that are meshes.
            let tint = if boxes_yellow() {
                [255, 220, 0, 255]
            } else {
                [
                    to_u8_channel(b.colors[side][0]),
                    to_u8_channel(b.colors[side][1]),
                    to_u8_channel(b.colors[side][2]),
                    to_u8_channel(b.colors[side][3]),
                ]
            };
            faces.push(PaintFace {
                image: b.textures[side],
                tint,
                area,
                uv: b.uvs[side],
            });
        }
    }
    // Faces sharing an image, tint and repeat share one atlas cell, and the
    // budget is spent largest face first: emission order alone demoted
    // whatever came last, which is how every tree of a species lost its
    // shared map and baked white.
    let mut cells: Vec<PaintCell> = Vec::new();
    let mut cell_of: Vec<usize> = vec![0; faces.len()];
    let mut demoted = 0usize;
    {
        let mut by_area: Vec<usize> = (0..faces.len()).collect();
        by_area.sort_by(|a, b| faces[*b].area.partial_cmp(&faces[*a].area).unwrap_or(std::cmp::Ordering::Equal));
        let mut index: std::collections::HashMap<(Option<usize>, [u8; 4], [u8; 2]), usize> = std::collections::HashMap::new();
        let mut textured = 0;
        for &at in &by_area {
            let face = &mut faces[at];
            let reps = repeat_bucket(face.uv.scale);
            if face.image.is_some() {
                let key = (face.image, face.tint, reps);
                if let Some(&found) = index.get(&key) {
                    cells[found].area = cells[found].area.max(face.area);
                    cell_of[at] = found;
                    continue;
                }
                if textured >= params.max_textured_cells {
                    face.image = None;
                    demoted += 1;
                } else {
                    textured += 1;
                    index.insert(key, cells.len());
                    cells.push(PaintCell {
                        image: face.image,
                        tint: face.tint,
                        area: face.area,
                        reps,
                        offset: face.uv.offset,
                    });
                    cell_of[at] = cells.len() - 1;
                    continue;
                }
            }
            // A face with no texture at all: solid tint. The debug switch
            // paints these magenta, so one picture tells a face nothing
            // textured from one whitened later.
            let tint = if blank_magenta() { BLANK_MAGENTA } else { face.tint };
            let key = (None, tint, reps);
            if let Some(&found) = index.get(&key) {
                cell_of[at] = found;
            } else {
                index.insert(key, cells.len());
                cells.push(PaintCell {
                    image: None,
                    tint,
                    area: 0.0,
                    reps,
                    offset: face.uv.offset,
                });
                cell_of[at] = cells.len() - 1;
            }
        }
    }
    let mut stats = BakeStats {
        faces: faces.len(),
        textured: faces.iter().filter(|f| f.image.is_some()).count(),
        images: req.images.len(),
        missed: req.images_missed,
        capped: req.images_capped,
        demoted,
        culled_interiors: req.interiors_culled,
        buried_culled,
        mesh_fallbacks: req.mesh_box_fallbacks,
        meshes: req.meshes.len(),
        mesh_candidates: req.mesh_candidates,
        verts: 0,
        meshes_kept: 0,
        boxes_kept: 0,
        boxes_total: 0,
        blank_skipped: req.blank_skipped,
        materials_missed: req.materials_missed,
        decor_dropped,
        mesh_over_budget: 0,
        boxes_dropped,
        // Timed by the worker below.
        bake_ms: 0,
    };
    // The sheet the cells need: the smallest plan that holds the terrain
    // splat and every cell with its margin. Cell sizes fall by tier (a
    // halved side is a quarter of the area) before a cell is given up, and
    // the sheet doubles to 2048 only when full detail does not fit a 1024:
    // payload v4 stores the sheet as BC7, so 2048 costs about 4 MB, where a
    // demoted cell costs the whole impostor. The old packer demoted the
    // cells of a busy region silently — a city's five hundred cells fill a
    // 1024 sheet forty times over, so nearly every face baked a flat white
    // slab while the stats still reported it textured.
    const PLANS: [(u16, f32); 5] = [(1024, 1.0), (2048, 1.0), (1024, 0.25), (2048, 0.25), (2048, 0.0625)];
    let (side, splat, splat_rect, rects) = loop {
        let mut found = None;
        for &(want_side, detail) in &PLANS {
            let side = want_side.max(params.atlas_side);
            let splat = (side / 2).max(1);
            if let Some((splat_rect, rects)) = try_pack(side, splat, &cells, detail) {
                found = Some((side, splat, splat_rect, rects));
                break;
            }
        }
        if let Some(found) = found {
            break found;
        }
        // Even the coarsest plan is full: give up the smallest textured
        // cell and lay out again. Solid cells always fit, so this ends.
        let Some(demoted_at) = cells.iter().rposition(|c| c.image.is_some()) else {
            log::warn!("impostor bake: the atlas cannot hold its solid cells");
            return None;
        };
        cells[demoted_at].image = None;
        let lost = cell_of.iter().filter(|&&cell| cell == demoted_at).count();
        stats.demoted += lost;
        log::info!("impostor bake: atlas full, {lost} faces of the smallest cell bake solid");
    };
    debug_assert_eq!(rects.len(), cells.len());
    // What the picture will actually show: a face whose cell lost its image
    // (packing, or the cell budget above) bakes the cell's flat tint.
    stats.textured = cell_of.iter().filter(|&&cell| cells[cell].image.is_some()).count();
    let face_cells: Vec<UvRect> = cell_of.iter().map(|&cell| rects[cell]).collect();
    let object_budget = params.max_tris / 2;
    // Share the mesh budget by the area each covers, with a floor that
    // scales with how many meshes there are: a fixed 800-tri floor let the
    // first few dozen buildings eat the whole object budget, so thousands of
    // meshes (road connectors among them) baked with zero triangles and the
    // region looked empty. Every mesh now gets at least a crude share, and
    // the big ones take an area share on top.
    let total_mesh_area: f32 = meshes.iter().map(|m| mesh_area(m)).sum();
    let max_floor = params.mesh_tris_per_object.max(MIN_MESH_KEEP_TRIS as u32) as usize;
    let floor_tris = (object_budget as usize / meshes.len().max(1)).clamp(MIN_MESH_KEEP_TRIS, max_floor);
    let mesh_share = |m: &BakeMesh| -> u32 {
        let faces: usize = m.faces.iter().map(|f| f.indices.len() / 3).sum();
        if total_mesh_area <= 0.0 {
            return faces.min(params.mesh_tris_per_object as usize) as u32;
        }
        let share = (object_budget as f32 * mesh_area(m) / total_mesh_area) as usize;
        faces.min(floor_tris.max(share)) as u32
    };
    let mut kept_tris = 0u32;
    stats.boxes_total = boxes.len();
    let mut step = params.terrain_step.max(1);
    let (mesh, atlas) = loop {
        let mut mesh = bake_terrain(&hm, &comp, req.water_height, step);
        // Into the splat block, V flipped: the upload pre-flips V like the
        // colour texture and the shader flips it back, and the splat is
        // authored flipped, so the vertex samples its own ground.
        for v in &mut mesh.verts {
            v.uv[0] = splat_rect.u0 + v.uv[0] * (splat_rect.u1 - splat_rect.u0);
            v.uv[1] = splat_rect.v0 + (1.0 - v.uv[1]) * (splat_rect.v1 - splat_rect.v0);
        }
        // Boxes first: a box costs exactly 24 verts and 12 tris, so the
        // whole vector always fits the caps by construction (at most
        // `max_objects` of them), and the architecture they carry — walls,
        // trim, prim builds — always bakes. Meshes cost what they cost and
        // fill whatever remains, biggest first.
        let mesh_face_count: usize = meshes.iter().map(|m| m.faces.len()).sum();
        let mut box_face = mesh_face_count;
        let mut meshes_kept = 0usize;
        let mut boxes_kept = 0usize;
        for b in &boxes {
            if mesh.verts.len() >= MAX_BAKE_VERTS {
                break;
            }
            if kept_tris + 12 > object_budget {
                break;
            }
            let end = (box_face + 6).min(face_cells.len());
            if end - box_face == 6
                && let Ok(cells) = face_cells[box_face..end].try_into()
            {
                push_box(&mut mesh, b, cells);
                kept_tris += 12;
                boxes_kept += 1;
            }
            box_face = end;
        }
        let mut face = 0;
        for m in &meshes {
            // The uploader draws with 16-bit indices: stop before the cliff,
            // biggest first so the survivors are the landmarks. One object
            // can overshoot by its own budget (a flat mesh spends three
            // verts a tri), and the margin below still holds it.
            if mesh.verts.len() >= MAX_BAKE_VERTS {
                break;
            }
            let left = object_budget.saturating_sub(kept_tris);
            if left < MIN_MESH_KEEP_TRIS as u32 {
                break;
            }
            let end = (face + m.faces.len()).min(face_cells.len());
            let faces: u32 = m.faces.iter().map(|f| f.indices.len() as u32 / 3).sum();
            let cap = m.budget.unwrap_or(params.mesh_tris_per_object);
            // Keep a whole LOD when it fits; otherwise simplify towards its
            // share without tearing triangles out of the surface.
            let per = if faces <= cap { faces } else { mesh_share(m) }.min(left);
            let added = push_mesh(&mut mesh, m, per, left, &face_cells[face..end]);
            kept_tris += added;
            // Count only meshes that put geometry in: a mesh allotted no
            // triangles is invisible, and counting it hid how much of the
            // region the budget dropped.
            if added > 0 {
                meshes_kept += 1;
            }
            face = end;
        }
        stats.meshes_kept = meshes_kept;
        stats.boxes_kept = boxes_kept;
        stats.verts = mesh.verts.len();
        stats.mesh_over_budget = mesh_room.saturating_sub(meshes_kept);
        if mesh.triangles() <= params.max_tris || step >= req.size.0.max(req.size.1).max(1) {
            let mut rgba = vec![0u8; side as usize * side as usize * 4];
            paint_splat(
                &mut rgba,
                side,
                splat,
                &hm,
                &comp,
                req.water_height,
                req.size,
                &req.ground,
                &req.images,
            );
            for (paint, rect) in cells.iter().zip(rects.iter()) {
                let dx = (rect.u0 * side as f32).round() as u16;
                let dy = (rect.v0 * side as f32).round() as u16;
                let dw = ((rect.u1 - rect.u0) * side as f32).round().max(1.0) as u16;
                let dh = ((rect.v1 - rect.v0) * side as f32).round().max(1.0) as u16;
                match paint.image.and_then(|i| req.images.get(i)) {
                    Some(image) => blit_image(
                        &image.rgba,
                        image.size[0],
                        image.size[1],
                        paint.tint,
                        &mut rgba,
                        side,
                        dx,
                        dy,
                        dw,
                        dh,
                        paint.reps,
                        paint.offset,
                    ),
                    None => {
                        for y in 0..dh {
                            for x in 0..dw {
                                let o = ((dy as usize + y as usize) * side as usize + dx as usize + x as usize) * 4;
                                if let Some(px) = rgba.get_mut(o..o + 4) {
                                    px.copy_from_slice(&paint.tint);
                                }
                            }
                        }
                    }
                }
                dilate_cell(&mut rgba, side, dx, dy, dw, dh);
            }
            break (mesh, BakedAtlas { side, rgba });
        }
        step *= 2;
    };
    if let Some(path) = std::env::var_os("AURORA_IMPOSTOR_ATLAS") {
        let named = std::path::Path::new(&path).with_file_name(format!("atlas-{}-{}-{}.bmp", req.handle & 0xffff, side, cells.len()));
        dump_atlas(&named, atlas.side, &atlas.rgba);
        // The biggest cells decide what the impostor looks like: log their
        // average colour against the texture they came from, so "everything
        // is white" can be read as white sources or as a draw fault.
        {
            let s = atlas.side as usize;
            let mut order: Vec<usize> = (0..cells.len()).collect();
            order.sort_by(|a, b| cells[*b].area.partial_cmp(&cells[*a].area).unwrap_or(std::cmp::Ordering::Equal));
            for &i in order.iter().take(12) {
                let rect = rects[i];
                let (x0, y0) = ((rect.u0 * s as f32) as usize, (rect.v0 * s as f32) as usize);
                let (x1, y1) = ((rect.u1 * s as f32) as usize, (rect.v1 * s as f32) as usize);
                let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
                for y in y0..y1.min(s) {
                    for x in x0..x1.min(s) {
                        let o = (y * s + x) * 4;
                        if let Some(px) = atlas.rgba.get(o..o + 4) {
                            r += px[0] as u64;
                            g += px[1] as u64;
                            b += px[2] as u64;
                            n += 1;
                        }
                    }
                }
                let n = n.max(1);
                log::info!(
                    "impostor atlas: cell {i} area {:.1} m2 {}x{} px avg rgb({}, {}, {})",
                    cells[i].area,
                    x1.saturating_sub(x0),
                    y1.saturating_sub(y0),
                    r / n,
                    g / n,
                    b / n
                );
            }
        }
        log::info!(
            "impostor atlas: side {side}, {} cells, {} textured faces, {} images",
            cells.len(),
            stats.textured,
            stats.images
        );
    }
    let mut mesh = mesh;
    mesh.atlas = Some(atlas);
    let triangles = mesh.triangles();
    let payload = encode_mesh(&mesh);
    // Never seal a file the loader would refuse: a corrupt vertex that
    // slipped the snapshots would freeze the region imageless until the next
    // interval. The worker bakes again next time instead.
    let sealed = decode_mesh(&payload)?;
    if std::env::var_os("AURORA_IMPOSTOR_ATLAS").is_some()
        && let Some(atlas) = sealed.atlas.as_ref()
    {
        log::info!("impostor atlas decoded: side {} matches the painted atlas", atlas.side);
    }
    if mesh.verts.len() > u16::MAX as usize {
        return None;
    }
    Some((
        BakedRegion::new(req.region_id, req.handle, req.grid_hash, req.size, triangles, payload),
        stats,
    ))
}

/// Bake on a worker and seal the result into the store: the caller hands over
/// owned snapshots and gets the baked region back. The worker logs the same
/// bake line the sweep once logged in its poll, so scene, sweep and tour
/// bakes all report textured ratios even when the caller detaches.
pub fn spawn_bake_and_save(
    store: PathBuf,
    req: BakeRequest,
    params: BakeParams,
) -> std::thread::JoinHandle<std::io::Result<(BakedRegion, BakeStats)>> {
    std::thread::Builder::new()
        .name("region-bake".to_owned())
        .spawn(move || {
            let started = std::time::Instant::now();
            let handle = req.handle;
            let Some((region, mut stats)) = bake(&req, params) else {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unusable bake request"));
            };
            stats.bake_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            log::info!(
                "region bake: baked {handle:#x}: {} triangles ({} verts), {}/{} faces textured ({} images, {} missed, {} capped, {} demoted, {} mats missed, {} blank, {} decor dropped, {} over budget, {}/{} shapeless meshes, {}/{} meshes kept, {}/{} boxes kept, {} culled, {} buried, {} boxes dropped, {} ms, {} KB)",
                region.triangles,
                stats.verts,
                stats.textured,
                stats.faces,
                stats.images,
                stats.missed,
                stats.capped,
                stats.demoted,
                stats.materials_missed,
                stats.blank_skipped,
                stats.decor_dropped,
                stats.mesh_over_budget,
                stats.mesh_fallbacks,
                stats.mesh_candidates,
                stats.meshes_kept,
                stats.meshes,
                stats.boxes_kept,
                stats.boxes_total,
                stats.culled_interiors,
                stats.buried_culled,
                stats.boxes_dropped,
                stats.bake_ms,
                region.payload.len() / 1024,
            );
            // What the file spends its bytes on. The atlas is the whole
            // picture: a byte a texel as BC7, four as raw RGBA, which is why
            // a busy sheet that refused BC7 weighed 17 MB for 2.5 MB of
            // geometry.
            let verts = stats.verts * 16;
            let indices = region.triangles as usize * 3 * 2;
            let atlas = region.payload.len().saturating_sub(33 + verts + indices + 2);
            log::info!(
                "region bake: file {} KB = verts {} KB + indices {} KB + atlas {} KB ({})",
                region.payload.len() / 1024,
                verts / 1024,
                indices / 1024,
                atlas / 1024,
                if region.payload.first() == Some(&4) { "BC7" } else { "raw RGBA" }
            );
            save(&store, &region)?;
            Ok((region, stats))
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
            images: Vec::new(),
            ground: [None; 4],
            images_missed: 0,
            images_capped: 0,
            interiors_culled: 0,
            buried_culled: 0,
            mesh_box_fallbacks: 0,
            mesh_candidates: 0,
            materials_missed: 0,
            blank_skipped: 0,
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
        // The last sample sits at 255 m but the region is 256 m wide: the
        // grid stretches over the whole of it, or two impostors leave a
        // metre of sky between them.
        assert_eq!(mesh.verts[65 * 65 - 1].pos[0], 256.0);

        let odd = flat_heights(100, 21.0);
        let mesh = bake_terrain(&odd, &test_comp(), 20.0, 32);
        // 0, 32, 64, 96 pinned with 99: the strip is kept, stretched to 100.
        assert_eq!(mesh.verts.len(), 5 * 5 + 16);
        assert!((mesh.verts[5 * 5 - 1].pos[0] - 100.0).abs() < 1e-4);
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

        assert!(snapshot_object(&store, plain, &hm, params.ground_band, None, &mut |_| None).is_some());
        for (idx, why) in [
            (avatar, "an avatar"),
            (worn, "a worn attachment"),
            (moving, "a moving object"),
            (flexi, "a flexi"),
            (skybox, "a skybox above the band"),
            (flat, "a degenerate size"),
        ] {
            assert_eq!(
                snapshot_object(&store, idx, &hm, params.ground_band, None, &mut |_| None),
                None,
                "{why}"
            );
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

        let shot = snapshot_object(&store, child, &hm, params.ground_band, None, &mut |_| None).expect("the child bakes");
        // a quarter turn about Z sends +X to +Y.
        assert!((shot.position[0] - 100.0).abs() < 1e-4, "{:?}", shot.position);
        assert!((shot.position[1] - 105.0).abs() < 1e-4, "{:?}", shot.position);

        let mut orphan = test_update(203);
        orphan.parent_id = 999;
        let orphan = store.upsert(7, orphan);
        assert_eq!(
            snapshot_object(&store, orphan, &hm, params.ground_band, None, &mut |_| None),
            None,
            "no misplaced box"
        );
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

        let shot = snapshot_object(&store, idx, &hm, params.ground_band, None, &mut |_| None).expect("the prim bakes");
        // TextureEntry face 0 is the prim's TOP: the Legacy Viewer numbers a
        // box top, four sides, bottom — not our +X-first side order.
        assert_eq!(shot.colors[4], [1.0, 0.0, 0.0, 1.0], "the top keeps TE face 0's colour");
        assert!(
            shot.colors[..4].iter().chain(&shot.colors[5..]).all(|c| *c == [1.0; 4]),
            "other faces keep theirs"
        );
        let mut mesh = BakedMesh::default();
        push_box(&mut mesh, &shot, &[full_cell(); 6]);
        assert_eq!(mesh.verts.len(), 24);
        assert_eq!(mesh.indices.len(), 36);
        // Box faces are emitted +X, -X, +Y, -Y, +Z, -Z: the top is the fifth.
        assert!(mesh.verts[16..20].iter().all(|v| v.color == [255, 0, 0, 255]), "the top bakes red");
        assert!(
            mesh.verts[..16]
                .iter()
                .chain(&mesh.verts[20..])
                .all(|v| v.color == [255, 255, 255, 255]),
            "the sides and bottom bake white"
        );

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
                uvs: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
                indices: vec![0, 1, 2, 0, 2, 3],
            },
            FixtureFace {
                positions: vec![[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]],
                normals: None,
                uvs: None,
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
            images: Vec::new(),
            uvs: Vec::new(),
            container: false,
            budget: None,
        }
    }

    #[test]
    fn meshes_keep_coherent_faces_and_transform_to_world() {
        // A soft budget cannot shred the quad: the hard budget has room for
        // its complete face and the separate flat triangle.
        let faces = fixture_faces();
        let mut mesh = BakedMesh::default();
        let m = BakeMesh {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [2.0, 2.0, 2.0],
            colors: vec![[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]],
            faces,
            images: Vec::new(),
            uvs: Vec::new(),
            container: false,
            budget: None,
        };
        let added = push_mesh(&mut mesh, &m, 2, 3, &vec![full_cell(); m.faces.len()]);
        assert_eq!(added, 3);
        assert_eq!(mesh.verts.len(), 4 + 3);
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        assert!(mesh.verts.iter().take(4).all(|v| v.color == red));
        assert!(mesh.verts.iter().skip(4).all(|v| v.color == green));
        // Fixture (4, 0, 0) lands at (18, 10, 22): scaled, then placed.
        assert!(mesh.verts.iter().any(|v| v.pos == [18.0, 10.0, 22.0]));
        // Asset normals ride along where present.
        assert!(mesh.verts.iter().take(4).all(|v| (v.normal[2] - 1.0).abs() < 0.01));
        // The flat triangle's geometric normal faces up.
        assert!(mesh.verts.iter().skip(4).all(|v| (v.normal[2] - 1.0).abs() < 1e-5));
    }

    #[test]
    fn smooth_faces_share_vertices_flat_ones_do_not() {
        let mut mesh = BakedMesh::default();
        let m = test_mesh(1.0, vec![[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]]);
        let added = push_mesh(&mut mesh, &m, 150, 150, &vec![full_cell(); m.faces.len()]);
        assert_eq!(added, 3);
        // The smooth quad shares its middle edge (4 verts, not 6).
        assert_eq!(mesh.verts.len(), 4 + 3);
        assert_eq!(mesh.indices.len(), 9);
        assert!(mesh.indices.iter().all(|&i| (i as usize) < mesh.verts.len()));
    }

    #[test]
    fn simplified_grid_keeps_its_surface() {
        let mut face = aurora_assets::mesh::MeshFace::default();
        for y in 0..=8 {
            for x in 0..=8 {
                face.positions.push([x as f32, y as f32, 0.0]);
                face.normals.push([0.0, 0.0, 1.0]);
                face.uvs.push([x as f32 / 8.0, y as f32 / 8.0]);
            }
        }
        for y in 0..8u16 {
            for x in 0..8u16 {
                let a = y * 9 + x;
                face.indices.extend_from_slice(&[a, a + 1, a + 9, a + 1, a + 10, a + 9]);
            }
        }
        let mut object = test_mesh(1.0, vec![[1.0; 4]]);
        object.faces = vec![face];
        let mut mesh = BakedMesh::default();
        let triangles = push_mesh(&mut mesh, &object, 32, 128, &[full_cell()]);
        let area: f32 = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|tri| {
                let [a, b, c] = tri.map(|i| Vec3::from_array(mesh.verts[i as usize].pos));
                (b - a).cross(c - a).length() * 0.5
            })
            .sum();
        assert!(triangles < 128, "the dense face was simplified");
        assert!((area - 64.0).abs() < 0.01, "no holes in the plane: {area}");
    }

    #[test]
    fn boxes_come_before_meshes_in_half_the_budget() {
        // 24 terrain triangles (8 grid + 16 skirt) at step 32, like the box
        // budget test: a budget of 200 leaves 100 for objects, so the 12-tri
        // box bakes whole and the 3-tri mesh keeps all of its own — boxes
        // first, and no mesh is baked below the minimum that still reads as
        // a shape (`MIN_MESH_KEEP_TRIS`), which a 20-tri object budget would
        // not reach.
        let biggest = test_mesh(8.0, vec![[1.0, 0.0, 1.0, 1.0], [1.0, 0.0, 1.0, 1.0]]);
        let mut req = test_request(64, 21.0, vec![test_box(1.0, [1.0, 0.0, 0.0, 1.0])]);
        req.meshes = vec![biggest];
        let params = BakeParams {
            terrain_step: 32,
            max_tris: 200,
            ground_band: 100.0,
            max_objects: 64,
            mesh_tris_per_object: 150,
            max_mesh_snapshots: 2048,
            max_textured_cells: 64,
            atlas_side: 1024,
        };
        let (region, _) = bake(&req, params).expect("a bake");
        assert_eq!(region.triangles, 24 + 12 + 3, "terrain plus the whole box and mesh");
        let mesh = decode_mesh(&region.payload).expect("the payload still decodes");
        assert!(mesh.verts.iter().any(|v| v.color == [255, 0, 255, 255]), "the mesh stays");
        assert!(mesh.verts.iter().any(|v| v.color == [255, 0, 0, 255]), "room for the box too");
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
            uvs: None,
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

        let shot = snapshot_mesh(&store, idx, &hm, params.ground_band, &dir, &mut |_| None, MESH_LOD_DEFAULT as usize)
            .expect("the cached mesh snapshots");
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
            max_mesh_snapshots: 2048,
            max_textured_cells: 64,
            atlas_side: 1024,
        };
        let (region, _) = bake(&req, params).expect("a bake");
        assert_eq!(region.triangles, 24 + 1, "terrain plus the mesh triangle");
        let id: &[u8] = mesh_id.as_bytes();
        assert!(region.payload.windows(id.len()).all(|w| w != id), "no asset id in the payload");

        // A missing file falls back to nothing here (the request builder
        // takes the box instead); a nil id never touches the disk.
        let missing = store.upsert(7, mesh_update(402, Uuid::new_v4()));
        assert_eq!(
            snapshot_mesh(
                &store,
                missing,
                &hm,
                params.ground_band,
                &dir,
                &mut |_| None,
                MESH_LOD_DEFAULT as usize
            ),
            None
        );
        let nil = store.upsert(7, mesh_update(403, Uuid::nil()));
        assert_eq!(
            snapshot_mesh(&store, nil, &hm, params.ground_band, &dir, &mut |_| None, MESH_LOD_DEFAULT as usize),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_submesh_keeps_the_next_faces_material_index() {
        use aurora_assets::mesh::{FixtureFace, fixture_low_lod};
        let positions = vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]];
        let face = |indices| FixtureFace {
            positions: positions.clone(),
            normals: None,
            uvs: None,
            indices,
        };
        let asset = fixture_low_lod(&[face(Vec::new()), face(vec![0, 1, 2])]);
        let id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-face-{id}"));
        let path = crate::cache::path(&dir, "mesh", &id, "mesh");
        std::fs::create_dir_all(path.parent().expect("fixture folder")).expect("fixture folder");
        crate::cache::write(&path, &asset).expect("fixture cache");
        let mut entry = TextureEntry::default();
        entry.faces[0].color = [1.0, 0.0, 0.0, 1.0];
        entry.faces[1].color = [0.0, 1.0, 0.0, 1.0];
        let mut update = mesh_update(404, id);
        update.texture_entry = Some(Arc::new(entry));
        let mut store = ObjectStore::default();
        let idx = store.upsert(7, update);
        let shot = snapshot_mesh(&store, idx, &flat_heights(256, 21.0), 100.0, &dir, &mut |_| None, 1).expect("snapshot");
        assert_eq!(shot.colors, vec![[0.0, 1.0, 0.0, 1.0]]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_requested_mesh_lod_is_baked_with_live_fallback() {
        use aurora_assets::mesh::{FixtureFace, fixture_low_lod, parse_mesh_header, section_bytes};
        use aurora_llsd::{llsd_map, to_binary};
        // Low: one triangle; medium: two. The snapshot takes the requested
        // LOD, falling back like the live viewer when the asset lacks it.
        let one = FixtureFace {
            positions: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            normals: None,
            uvs: None,
            indices: vec![0, 1, 2],
        };
        let two = FixtureFace {
            positions: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]],
            normals: None,
            uvs: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let section_of = |asset: &[u8]| {
            let header = parse_mesh_header(asset).expect("a fixture header");
            let (start, len) = header.lods[1].expect("the low section");
            section_bytes(asset, (start, len)).expect("the section").to_vec()
        };
        let (low, med) = (section_of(&fixture_low_lod(&[one])), section_of(&fixture_low_lod(&[two])));
        let header = to_binary(&llsd_map! {
            "version" => 1,
            "creator" => Uuid::nil(),
            "low_lod" => llsd_map!{ "offset" => 0, "size" => low.len() as i32 },
            "medium_lod" => llsd_map!{ "offset" => low.len() as i32, "size" => med.len() as i32 },
        });
        let mut asset = header;
        asset.extend_from_slice(&low);
        asset.extend_from_slice(&med);
        let mesh_id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-lod-{mesh_id}"));
        let path = crate::cache::path(&dir, "mesh", &mesh_id, "mesh");
        std::fs::create_dir_all(path.parent().expect("a mesh folder")).expect("a mesh folder");
        std::fs::write(&path, &asset).expect("the fixture file");
        let mut store = ObjectStore::default();
        let hm = flat_heights(256, 21.0);
        let mut tris = |lod: usize| {
            let idx = store.upsert(7, mesh_update(401, mesh_id));
            let shot = snapshot_mesh(&store, idx, &hm, 100.0, &dir, &mut |_| None, lod).expect("a snapshot");
            assert_eq!(shot.faces.len(), 1);
            shot.faces[0].indices.len() / 3
        };
        assert_eq!(tris(2), 2, "medium on request");
        assert_eq!(tris(1), 1, "low on request");
        // Lowest is missing: the next higher one, like the live viewer.
        assert_eq!(tris(0), 1, "lowest falls back to low");
        // High is missing: the next lower one.
        assert_eq!(tris(3), 2, "high falls back to medium");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn higher_lods_keep_more_triangles_per_object() {
        // The keep budget grows with the decoded LOD: a fixed budget would
        // keep every Nth triangle of a dense high LOD, a shard soup.
        assert_eq!(mesh_tris_for_lod(150, 0), 150, "lowest keeps the base");
        assert_eq!(mesh_tris_for_lod(150, 1), 150, "low keeps the base");
        assert_eq!(mesh_tris_for_lod(150, 2), 600, "medium quadruples");
        assert_eq!(mesh_tris_for_lod(150, 3), 2400, "high quadruples again");
        assert_eq!(mesh_tris_for_lod(40, 3), 640, "the far base scales too");
        assert_eq!(max_mesh_decode_tris(0), 2048, "lowest decodes the base");
        assert_eq!(max_mesh_decode_tris(1), 2048, "low decodes the base");
        assert_eq!(max_mesh_decode_tris(2), 8192, "medium decodes more");
        assert_eq!(max_mesh_decode_tris(3), 8192, "high stays bounded");
    }

    #[test]
    fn oversized_lod_uses_a_complete_coarser_level() {
        use aurora_assets::mesh::{FixtureFace, fixture_low_lod, parse_mesh_header, section_bytes};
        use aurora_llsd::{llsd_map, to_binary};
        let face = |indices| FixtureFace {
            positions: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            normals: None,
            uvs: None,
            indices,
        };
        let section = |indices| {
            let asset = fixture_low_lod(&[face(indices)]);
            let header = parse_mesh_header(&asset).expect("header");
            section_bytes(&asset, header.lods[1].expect("low level")).expect("section").to_vec()
        };
        let low = section(vec![0, 1, 2]);
        let high = section([0, 1, 2].repeat(8193));
        let mut asset = to_binary(&llsd_map! {
            "version" => 1,
            "creator" => Uuid::nil(),
            "low_lod" => llsd_map! { "offset" => 0, "size" => low.len() as i32 },
            "medium_lod" => llsd_map! { "offset" => low.len() as i32, "size" => high.len() as i32 },
        });
        asset.extend_from_slice(&low);
        asset.extend_from_slice(&high);
        let id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-lod-cap-{id}"));
        let path = crate::cache::path(&dir, "mesh", &id, "mesh");
        std::fs::create_dir_all(path.parent().expect("fixture folder")).expect("fixture folder");
        crate::cache::write(&path, &asset).expect("fixture cache");
        let mut store = ObjectStore::default();
        let idx = store.upsert(7, mesh_update(405, id));
        let shot = snapshot_mesh(&store, idx, &flat_heights(256, 21.0), 100.0, &dir, &mut |_| None, 2).expect("coarse snapshot");
        assert_eq!(shot.faces[0].indices.len(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn small_faces_take_smaller_cells() {
        assert_eq!(cell_side(0.25, true), 16, "foliage bits");
        assert_eq!(cell_side(2.0, true), 32, "small trim");
        assert_eq!(cell_side(5.0, true), 64, "walls");
        assert_eq!(cell_side(20.0, true), 128, "roofs");
        assert_eq!(cell_side(20.0, false), 4, "solid faces stay tiny");
    }

    fn tree_update(local_id: u32) -> ObjectUpdate {
        let mut update = test_update(local_id);
        update.pcode = LL_PCODE_LEGACY_TREE;
        update.tree_species = Some(0);
        update
    }

    #[test]
    fn legacy_trees_snapshot_their_species_mesh() {
        // A legacy tree bakes its procedural species mesh at the live
        // placement — never a box — wearing the species texture so the
        // mask list cuts out its leaves.
        let mut store = ObjectStore::default();
        let idx = store.upsert(7, tree_update(401));
        let hm = flat_heights(256, 21.0);
        let shot = snapshot_tree(&store, idx, &hm, 100.0, &mut |_| Some(0)).expect("a tree snapshot");
        assert_eq!(shot.faces.len(), 1, "one bark-and-leaf face");
        let tris: usize = shot.faces.iter().map(|f| f.indices.len() / 3).sum();
        assert!(tris > 10, "a whole tree, not a billboard: {tris} triangles");
        assert_eq!(shot.images, vec![Some(0)], "the species texture");
        assert_eq!(shot.colors, vec![[1.0; 4]], "white: the texture carries the green");
        assert_eq!(shot.budget, Some(TREE_TRIS_PER_OBJECT));
        // Uniform live scale, quarter-turned, planted 0.1 m under.
        let s = aurora_prim::tree::tree_model_scale(Vec3::new(2.0, 3.0, 4.0));
        assert_eq!(shot.scale, [s, s, s]);
        assert_eq!(
            shot.rotation,
            (Quat::IDENTITY * Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)).to_array()
        );
        assert_eq!(shot.position, [10.0, 20.0, 21.9]);
        // Boxes never take trees: the box path stays empty for them.
        assert!(snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).is_none());
        // ... and the tree snapshot refuses anything but a legacy tree.
        let prim = store.upsert(7, test_update(402));
        assert!(snapshot_tree(&store, prim, &hm, 100.0, &mut |_| None).is_none());
    }

    #[test]
    fn faces_prefer_the_cached_pbr_base_colour() {
        // A PBR face bakes its material's base colour texture, not the blank
        // legacy one; an uncached material falls back to the legacy map.
        use aurora_assets::PbrMaterial;
        let base = Uuid::new_v4();
        let mat_id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-mat-{mat_id}"));
        let mat = PbrMaterial {
            base_color_texture: Some(base),
            base_color_factor: [0.5, 1.0, 1.0, 1.0],
            ..Default::default()
        };
        let bytes = mat.encode_asset().expect("a material encodes");
        let path = crate::cache::path(&dir, "mat", &mat_id, "mat");
        std::fs::create_dir_all(path.parent().expect("a mat folder")).expect("a mat folder");
        std::fs::write(&path, &bytes).expect("the fixture file");
        let mut store = ObjectStore::default();
        let mut update = test_update(401);
        update.extra.render_materials = vec![(0, mat_id)];
        let idx = store.upsert(7, update);
        let hm = flat_heights(256, 21.0);
        let mut seen = Vec::new();
        let shot = snapshot_object(&store, idx, &hm, 100.0, Some(dir.as_path()), &mut |id| {
            seen.push(id);
            Some(seen.len() - 1)
        })
        .expect("the prim bakes");
        let base_at = seen.iter().position(|id| *id == base).expect("the base colour resolves");
        // A prim's single material covers the whole object, its top included
        // (TE face 0 is the top: our +Z side), so no face bakes blank.
        let top = shot.textures[4].expect("the top wears a map");
        assert_eq!(seen[top], base, "the top samples the base colour, not a side's map");
        assert!(shot.textures.iter().all(|t| t.is_some()), "one material covers every side");
        assert!(shot.textures.contains(&Some(base_at)), "the base colour map is used");
        assert_eq!(shot.colors[4], [0.5, 1.0, 1.0, 1.0], "the factor folds into the tint");
        // Without the material file the legacy map serves.
        let legacy = store.upsert(7, test_update(402));
        let shot = snapshot_object(&store, legacy, &hm, 100.0, Some(dir.as_path()), &mut |_| None).expect("the legacy prim bakes");
        assert!(shot.textures.iter().all(|t| t.is_none()), "nothing cached, nothing textured");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mesh_faces_prefer_the_cached_pbr_base_colour() {
        use aurora_assets::PbrMaterial;
        let mesh_id = Uuid::new_v4();
        let base = Uuid::new_v4();
        let mat_id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-meshmat-{mat_id}"));
        write_mesh_fixture(&dir, &mesh_id);
        let mat = PbrMaterial {
            base_color_texture: Some(base),
            ..Default::default()
        };
        let path = crate::cache::path(&dir, "mat", &mat_id, "mat");
        std::fs::create_dir_all(path.parent().expect("a mat folder")).expect("a mat folder");
        std::fs::write(&path, mat.encode_asset().expect("a material encodes")).expect("the fixture file");
        let mut store = ObjectStore::default();
        let mut update = mesh_update(401, mesh_id);
        update.extra.render_materials = vec![(0, mat_id)];
        let idx = store.upsert(7, update);
        let hm = flat_heights(256, 21.0);
        let mut seen = Vec::new();
        let shot = snapshot_mesh(
            &store,
            idx,
            &hm,
            100.0,
            &dir,
            &mut |id| {
                seen.push(id);
                Some(seen.len() - 1)
            },
            MESH_LOD_DEFAULT as usize,
        )
        .expect("the mesh bakes");
        assert_eq!(seen, vec![base], "the base colour resolves, not the legacy texture");
        assert_eq!(shot.images, vec![Some(0)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mesh_budget_override_beats_the_shared_one() {
        // Trees size their own budget: a dense generated LOD keeps its
        // override while the shared budget would shred it to one triangle.
        let mut m = test_mesh(2.0, vec![[1.0, 0.0, 1.0, 1.0]]);
        m.budget = Some(100);
        let mut req = test_request(64, 21.0, Vec::new());
        req.meshes = vec![m];
        let params = BakeParams {
            terrain_step: 32,
            max_tris: 10_000,
            ground_band: 100.0,
            max_objects: 64,
            mesh_tris_per_object: 1,
            max_mesh_snapshots: 2048,
            max_textured_cells: 64,
            atlas_side: 64,
        };
        let (region, stats) = bake(&req, params).expect("a bake");
        assert_eq!(region.triangles, 24 + 3, "terrain plus the whole fixture mesh");
        assert_eq!(stats.mesh_fallbacks, 0, "meshes are not fallback boxes");
        assert_eq!((stats.meshes, stats.mesh_candidates), (1, 0));
        assert_eq!(stats.boxes_dropped, 0, "nothing truncated");
        assert_eq!(stats.bake_ms, 0, "the worker stamps the time, not bake()");
    }

    #[test]
    fn box_faces_point_outward() {
        let shot = BakeBox {
            position: [0.0, 0.0, 30.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [2.0, 4.0, 6.0],
            colors: [[1.0; 4]; 6],
            textures: [None; 6],
            uvs: [FaceUv::default(); 6],
            container: false,
        };
        let mut mesh = BakedMesh::default();
        push_box(&mut mesh, &shot, &[full_cell(); 6]);
        for tri in mesh.indices.as_chunks::<3>().0 {
            let a = Vec3::from_array(mesh.verts[tri[0] as usize].pos);
            let b = Vec3::from_array(mesh.verts[tri[1] as usize].pos);
            let c = Vec3::from_array(mesh.verts[tri[2] as usize].pos);
            let geometric = (b - a).cross(c - a).normalize_or_zero();
            let stored = Vec3::from_array(mesh.verts[tri[0] as usize].normal);
            assert!(geometric.dot(stored) > 0.99, "outward: {geometric} vs {stored}");
        }
    }

    fn full_cell() -> UvRect {
        UvRect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
        }
    }

    fn test_box(scale: f32, color: [f32; 4]) -> BakeBox {
        BakeBox {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [scale, scale, scale],
            colors: [color; 6],
            textures: [None; 6],
            uvs: [FaceUv::default(); 6],
            container: false,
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
            max_mesh_snapshots: 2048,
            max_textured_cells: 64,
            atlas_side: 1024,
        };
        let (region, _) = bake(&req, params).expect("a bake");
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
        let (region, _) = bake(&req, params).expect("a bake");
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
        // non-finite ground never seals: it would poison the payload bounds
        // and the file would refuse to decode
        let mut req = test_request(16, 21.0, Vec::new());
        req.heights[0] = f32::NAN;
        assert_eq!(bake(&req, params), None, "no NaN ground");
    }

    #[test]
    fn a_corrupt_mesh_asset_never_yields_a_rotten_snapshot() {
        use aurora_assets::mesh::{FixtureFace, fixture_low_lod};
        let mesh_id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-rotten-{mesh_id}"));
        // One vertex off the rails: whatever the decoder makes of it, the
        // snapshot the baker emits holds only finite positions, so a corrupt
        // asset can never poison the payload bounds and seal an undecodable
        // file. The builder bakes the object's box for the rest.
        let asset = fixture_low_lod(&[FixtureFace {
            positions: vec![[0.0, 0.0, 0.0], [f32::NAN, 0.0, 0.0], [0.0, 2.0, 0.0]],
            normals: None,
            uvs: None,
            indices: vec![0, 1, 2],
        }]);
        let path = crate::cache::path(&dir, "mesh", &mesh_id, "mesh");
        std::fs::create_dir_all(path.parent().expect("a mesh folder")).expect("a mesh folder");
        std::fs::write(&path, &asset).expect("the fixture file");
        let mut store = ObjectStore::default();
        let idx = store.upsert(7, mesh_update(401, mesh_id));
        let hm = flat_heights(256, 21.0);
        if let Some(shot) = snapshot_mesh(&store, idx, &hm, 100.0, &dir, &mut |_| None, MESH_LOD_DEFAULT as usize) {
            assert!(
                shot.faces
                    .iter()
                    .flat_map(|f| &f.positions)
                    .all(|p| p.iter().all(|c| c.is_finite())),
                "finite vertices only"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vertex_excess_truncates_before_the_u16_upload_cliff() {
        // 3,000 boxes would spend 72,000 vertices, past what the uploader
        // draws with 16-bit indices: emission stops biggest-first instead of
        // sealing a file that draws nothing.
        let boxes: Vec<BakeBox> = (0..3000)
            .map(|i| BakeBox {
                position: [((i % 64) as f32) * 4.0, (((i / 64) % 64) as f32) * 4.0, 22.0],
                rotation: Quat::IDENTITY.to_array(),
                scale: [2.0, 2.0, 2.0],
                colors: [[1.0; 4]; 6],
                textures: [None; 6],
                uvs: [FaceUv::default(); 6],
                container: false,
            })
            .collect();
        let req = test_request(256, 21.0, boxes);
        let params = BakeParams {
            max_tris: 1_000_000,
            max_objects: 10_000,
            ..BakeParams::default()
        };
        let (region, _) = bake(&req, params).expect("a bake");
        let mesh = decode_mesh(&region.payload).expect("the payload still decodes");
        assert!(mesh.verts.len() <= u16::MAX as usize, "drawable: {}", mesh.verts.len());
        assert!(mesh.verts.len() < 72_000, "truncated, not cliffed: {}", mesh.verts.len());
    }

    /// A decoded mesh against the mesh it came from: positions within a
    /// quantization step, normals within a degree, colours exact, and the
    /// atlas close — it rides as BC7, which is lossy inside a block.
    fn assert_close(mesh: &BakedMesh, back: &BakedMesh) {
        assert_eq!(back.indices, mesh.indices);
        assert_eq!(back.verts.len(), mesh.verts.len());
        assert_eq!(back.triangles(), mesh.triangles());
        match (&mesh.atlas, &back.atlas) {
            (Some(a), Some(b)) => {
                assert_eq!(a.side, b.side, "atlas side");
                assert_eq!(a.rgba.len(), b.rgba.len(), "atlas size");
            }
            (None, None) => {}
            _ => panic!("atlas presence differs"),
        }
        for (a, b) in mesh.verts.iter().zip(&back.verts) {
            let extent = a.pos.iter().zip(b.pos).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            assert!(extent <= 256.0 / 65535.0 + 1e-3, "quantized position: {a:?} vs {b:?}");
            let dot = (a.normal[0] * b.normal[0] + a.normal[1] * b.normal[1] + a.normal[2] * b.normal[2]).clamp(-1.0, 1.0);
            assert!(dot > 0.9995, "packed normal: {:?} vs {:?}", a.normal, b.normal);
            assert_eq!(b.color, a.color);
            let uv_extent = (a.uv[0] - b.uv[0]).abs().max((a.uv[1] - b.uv[1]).abs());
            assert!(uv_extent <= 1.0 / 65535.0 + 1e-4, "quantized uv: {a:?} vs {b:?}");
        }
    }

    /// An atlas like the baker's own: a transparent background with opaque
    /// cells in it. The impostor is alpha-tested at 0.33, so if BC7 turns
    /// those cells see-through the geometry draws holes and reads as empty.
    #[test]
    fn cells_stay_opaque_on_a_transparent_atlas() {
        let side = 128u16;
        let s = side as usize;
        let mut rgba = vec![0u8; s * s * 4];
        // Two 32 x 32 opaque cells, the rest transparent background.
        for (ox, oy, rgb) in [(0usize, 0usize, [200u8, 40, 40]), (32, 0, [40, 160, 60])] {
            for y in oy..oy + 32 {
                for x in ox..ox + 32 {
                    let o = (y * s + x) * 4;
                    rgba[o..o + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
            }
        }
        let mesh = BakedMesh {
            verts: vec![BakedVert {
                pos: [0.0, 0.0, 21.0],
                normal: [0.0, 0.0, 1.0],
                color: [255; 4],
                uv: [0.0, 0.0],
            }],
            indices: Vec::new(),
            atlas: Some(BakedAtlas { side, rgba }),
        };
        let back = decode_mesh(&encode_mesh(&mesh)).expect("decodes");
        let atlas = back.atlas.expect("an atlas");
        let alpha_at = |x: usize, y: usize| atlas.rgba[(y * s + x) * 4 + 3];
        assert!(alpha_at(16, 16) > 200, "first cell stays opaque: {}", alpha_at(16, 16));
        assert!(alpha_at(48, 16) > 200, "second cell stays opaque: {}", alpha_at(48, 16));
        assert!(alpha_at(100, 100) < 60, "the background stays clear: {}", alpha_at(100, 100));
    }

    /// (LL's 0.33 cutoff), so a mangled alpha channel would punch holes in
    /// every wall. A fully opaque atlas must come back opaque.
    #[test]
    fn the_atlas_keeps_its_alpha_through_bc7() {
        let side = 64u16;
        let rgba: Vec<u8> = (0..side as usize * side as usize)
            .flat_map(|i| {
                let v = (i % 256) as u8;
                [v, 255 - v, 128, 255]
            })
            .collect();
        let mesh = BakedMesh {
            verts: vec![BakedVert {
                pos: [0.0, 0.0, 21.0],
                normal: [0.0, 0.0, 1.0],
                color: [255; 4],
                uv: [0.0, 0.0],
            }],
            indices: Vec::new(),
            atlas: Some(BakedAtlas { side, rgba }),
        };
        let payload = encode_mesh_raw(&mesh);
        assert_eq!(payload[0], 4, "BC7 atlas");
        let back = decode_mesh(&payload).expect("decodes");
        let atlas = back.atlas.expect("an atlas");
        let alphas: Vec<u8> = atlas.rgba.iter().skip(3).step_by(4).copied().collect();
        assert!(
            alphas.iter().all(|a| *a > 200),
            "opaque stays opaque: min {} of {}",
            alphas.iter().min().unwrap_or(&0),
            alphas.len()
        );
    }

    #[test]
    fn compressed_payload_round_trips_and_refuses_bad_sizes() {
        let req = test_request(32, 21.0, vec![test_box(3.0, [0.0, 1.0, 0.0, 1.0])]);
        let (region, _) = bake(&req, BakeParams::default()).expect("a bake");
        let mesh = decode_mesh(&region.payload).expect("compressed bake decodes");
        let raw = encode_mesh_raw(&mesh);
        let compressed = encode_mesh(&mesh);
        assert_eq!(compressed[0], 5);
        assert!(compressed.len() < raw.len());
        assert_close(&decode_mesh(&compressed).expect("round trip"), &mesh);
        let mut oversized = compressed.clone();
        oversized[1..5].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_mesh(&oversized).is_none());
        let mut truncated = compressed;
        truncated.truncate(truncated.len() / 2);
        assert!(decode_mesh(&truncated).is_none());
    }

    #[test]
    fn the_payload_round_trips_and_refuses_foreign_bytes() {
        let req = test_request(32, 21.0, vec![test_box(3.0, [0.0, 1.0, 0.0, 1.0])]);
        let (region, _) = bake(&req, BakeParams::default()).expect("a bake");
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        assert!(mesh.atlas.is_some(), "fresh bakes carry an atlas");
        let side = mesh.atlas.as_ref().expect("an atlas").side as usize;
        // 16 bytes a vertex, then the BC7 atlas (a byte a texel) after the
        // indices: the version 4 layout a fresh bake writes.
        let raw = encode_mesh_raw(&mesh);
        assert_eq!(raw[0], 4, "fresh bakes carry a BC7 atlas");
        assert_eq!(raw.len(), 33 + mesh.verts.len() * 16 + mesh.indices.len() * 4 + 2 + side * side);
        // quantized, so compared with tolerance, not byte equality
        assert_close(&decode_mesh(&encode_mesh(&mesh)).expect("re-encodes"), &mesh);

        // Version 2 still decodes colour-only: old files keep drawing while
        // the next interval rebakes them textured.
        let mut untextured = mesh.clone();
        untextured.atlas = None;
        let old = encode_mesh(&untextured);
        assert_eq!(old[0], 2);
        let back = decode_mesh(&old).expect("v2 still decodes");
        assert_eq!(back.atlas, None);
        assert!(back.verts.iter().all(|v| v.uv == [0.0, 0.0]));

        let empty = BakedMesh::default();
        assert_eq!(decode_mesh(&encode_mesh(&empty)), Some(empty));

        let mut wrong = raw.clone();
        wrong[0] = 6;
        assert_eq!(decode_mesh(&wrong), None, "a newer layout");
        let mut ancient = raw.clone();
        ancient[0] = PAYLOAD_VERSION - 2;
        assert_eq!(decode_mesh(&ancient), None, "the float layout bakes again");
        let mut short = raw.clone();
        short.pop();
        assert_eq!(decode_mesh(&short), None, "truncated");
        let mut bad_index = raw;
        // the counts sit after the version and the bounds, the indices
        // after the header and every vertex (16 bytes each in v3)
        let verts = u32::from_le_bytes(bad_index[25..29].try_into().expect("a count")) as usize;
        let at = 33 + verts * 16;
        bad_index[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_mesh(&bad_index), None, "an index past the verts");
    }

    fn paint_cell(textured: bool) -> PaintCell {
        PaintCell {
            image: textured.then_some(0),
            tint: [255, 255, 255, 255],
            area: if textured { 100.0 } else { 1.0 },
            reps: [1, 1],
            offset: [0.0, 0.0],
        }
    }

    #[test]
    fn the_packer_tiles_without_overlap_or_overflow() {
        let side = 1024;
        let splat = 256;
        // Eight 128-texel cells plus four solid ones around the splat block:
        // every rect inside, none overlapping.
        let mut faces = vec![paint_cell(true); 4];
        faces.extend(vec![paint_cell(false); 4]);
        faces.extend(vec![paint_cell(true); 4]);
        let (splat_rect, rects) = try_pack(side, splat, &faces, 1.0).expect("the cells fit");
        assert_eq!((splat_rect.u1 - splat_rect.u0) * side as f32, splat as f32);
        assert_eq!(rects.len(), faces.len());
        let px = |r: &UvRect| {
            (
                (r.u0 * side as f32).round() as u16,
                (r.v0 * side as f32).round() as u16,
                (r.u1 * side as f32).round() as u16,
                (r.v1 * side as f32).round() as u16,
            )
        };
        for r in &rects {
            let (x0, y0, x1, y1) = px(r);
            assert!(x1 <= side && y1 <= side, "in range: {r:?}");
            // Solid 4x4 cells except the textured 128s.
            assert!(
                (x1 - x0 == 4 && y1 - y0 == 4) || (x1 - x0 == 128 && y1 - y0 == 128),
                "cell size: {r:?}"
            );
        }
        for (i, a) in rects.iter().enumerate() {
            for b in rects.iter().skip(i + 1) {
                let overlap = a.u0 < b.u1 && b.u0 < a.u1 && a.v0 < b.v1 && b.v0 < a.v1;
                assert!(!overlap, "no overlap: {a:?} vs {b:?}");
            }
        }
        // Deterministic: same faces, same rects.
        assert_eq!(try_pack(side, splat, &faces, 1.0).expect("the cells fit"), (splat_rect, rects));
    }

    /// Every cell reserves one texel of margin outside its rect, so its edge
    /// texels can be copied into it: mipmaps blend across cell borders and a
    /// bare edge drags a neighbour's colour into every small cell.
    #[test]
    fn every_cell_reserves_a_texel_of_margin() {
        let side = 1024;
        let faces = vec![paint_cell(true); 2];
        let (_, rects) = try_pack(side, 512, &faces, 1.0).expect("the cells fit");
        let px = |r: &UvRect| {
            (
                (r.u0 * side as f32).round() as u16,
                (r.v0 * side as f32).round() as u16,
                (r.u1 * side as f32).round() as u16,
                (r.v1 * side as f32).round() as u16,
            )
        };
        for r in &rects {
            let (x0, y0, _, _) = px(r);
            // The first row and column hold the margin, never content.
            assert!(x0 >= 1 && y0 >= 1, "margin on both axes: {r:?}");
        }
        // Two 128 px cells side by side leave exactly the margin between:
        // 1 + 128 + 1 + 1 = the next cell's content starts two texels later.
        let (x0, _, x1, _) = px(&rects[0]);
        let (nx0, _, _, _) = px(&rects[1]);
        assert_eq!(x1 - x0, 128, "content width");
        assert_eq!(nx0 - x1, 2, "one margin each side: {rects:?}");
    }

    /// A face repeating its texture tiles the image across the cell: a wall
    /// with a 2 x 2 repeat must not bake one stretched copy.
    #[test]
    fn a_repeated_face_tiles_its_image_across_the_cell() {
        // A two-texel source: red then blue.
        let src = [255u8, 0, 0, 255, 0, 0, 255, 255];
        let side = 8u16;
        let red_at = |px: &[u8], x: usize| px[x * 4] > 128;
        // Two tiles across an 8 px cell: each tile is 4 px, so red red blue
        // blue twice. Without the repeat the same source stretches: four
        // red then four blue.
        let mut tiled = vec![0u8; side as usize * 4 * 4];
        blit_image(&src, 2, 1, [255; 4], &mut tiled, side, 0, 0, 8, 1, [2, 1], [0.0, 0.0]);
        let got: Vec<bool> = (0..8).map(|x| red_at(&tiled, x)).collect();
        assert_eq!(got, [true, true, false, false, true, true, false, false], "{tiled:?}");
        let mut once = vec![0u8; side as usize * 4 * 4];
        blit_image(&src, 2, 1, [255; 4], &mut once, side, 0, 0, 8, 1, [1, 1], [0.0, 0.0]);
        let got: Vec<bool> = (0..8).map(|x| red_at(&once, x)).collect();
        assert_eq!(got, [true, true, true, true, false, false, false, false], "{once:?}");
    }

    #[test]
    fn small_textured_faces_take_32_texel_cells() {
        let side = 512;
        let splat = 256;
        let faces = vec![
            PaintCell {
                image: Some(0),
                tint: [255, 255, 255, 255],
                area: 100.0,
                reps: [1, 1],
                offset: [0.0, 0.0],
            },
            PaintCell {
                image: Some(1),
                tint: [255, 255, 255, 255],
                area: 9.0,
                reps: [1, 1],
                offset: [0.0, 0.0],
            },
            PaintCell {
                image: Some(2),
                tint: [255, 255, 255, 255],
                area: 1.0,
                reps: [1, 1],
                offset: [0.0, 0.0],
            },
            PaintCell {
                image: None,
                tint: [255, 255, 255, 255],
                area: 1.0,
                reps: [1, 1],
                offset: [0.0, 0.0],
            },
        ];
        let (_, rects) = try_pack(side, splat, &faces, 1.0).expect("the cells fit");
        assert_eq!(rects.len(), 4);
        let width = |r: &UvRect| ((r.u1 - r.u0) * side as f32).round() as u16;
        assert_eq!(width(&rects[0]), 128, "a wall");
        assert_eq!(width(&rects[1]), 64, "a door");
        assert_eq!(width(&rects[2]), 32, "window trim");
        assert_eq!(width(&rects[3]), 4, "solid stays tiny");
    }

    /// A sheet full of cells with transparent gaps is exactly the shape the
    /// harm check refuses: the blocks along every cell's border mix a colour
    /// with the empty background, and a whole-region sheet has a quarter of
    /// them. The encode must still happen — four times the file otherwise —
    /// and BC7 stays a byte a texel.
    #[test]
    fn a_busy_atlas_still_compresses() {
        let side = 512usize;
        let mut rgba = vec![0u8; side * side * 4];
        // Cells of 40 px with a 4 px transparent gap between them: the
        // border blocks of every cell mix its colour with the gap.
        for cy in 0..11 {
            for cx in 0..11 {
                let (x0, y0) = (cx * 44 + 2, cy * 44 + 2);
                for y in y0..y0 + 40 {
                    for x in x0..x0 + 40 {
                        let o = (y * side + x) * 4;
                        rgba[o..o + 4].copy_from_slice(&[90, 70, 50, 255]);
                    }
                }
            }
        }
        let chain =
            aurora_render::bc7::encode_chain_forced(&[(side as u32, side as u32, rgba)], true).expect("a sheet of cells compresses");
        let (w, h, data) = &chain[0];
        assert_eq!((*w, *h), (side as u32, side as u32));
        assert_eq!(data.len(), side * side, "a byte a texel, not four");
    }

    /// Two impostors side by side must meet. The samples sit at whole metres
    /// 0 .. size-1, but a region is `size` metres wide, so a mesh that stopped
    /// at `size - 1` left a one-metre crack along every seam.
    #[test]
    fn the_terrain_reaches_the_region_edge() {
        let hm = Heightmap {
            size_x: 16,
            size_y: 16,
            heights: vec![21.0; 256],
            patch_received: vec![true; 1],
            patches_x: 1,
        };
        let comp = Composition {
            start_height: [10.0; 4],
            height_range: [60.0; 4],
            origin_x: 256000.0,
            origin_y: 256000.0,
        };
        let mesh = bake_terrain(&hm, &comp, -60.0, 1);
        let xs: Vec<f32> = mesh.verts.iter().map(|v| v.pos[0]).collect();
        let ys: Vec<f32> = mesh.verts.iter().map(|v| v.pos[1]).collect();
        assert_eq!(xs.iter().cloned().fold(f32::MAX, f32::min), 0.0);
        assert_eq!(ys.iter().cloned().fold(f32::MAX, f32::min), 0.0);
        assert!(
            (xs.iter().cloned().fold(f32::MIN, f32::max) - 16.0).abs() < 1e-3,
            "the far edge is the region's edge"
        );
        assert!((ys.iter().cloned().fold(f32::MIN, f32::max) - 16.0).abs() < 1e-3);
    }

    /// A city has more textured faces than a 1024 sheet holds at full
    /// detail. The sheet's side used to be chosen by cell count alone, so
    /// packing silently demoted the cells that did not fit to their flat
    /// tint: nearly every face of a busy region baked a white slab while the
    /// stats still counted it textured. The sheet now grows (or its cells
    /// shrink) until every cell lands.
    #[test]
    fn a_full_sheet_grows_instead_of_baking_faces_white() {
        let size = 16;
        let mut boxes = Vec::new();
        let mut images = Vec::new();
        // 300 prims, each with its own 64 m2 top: 300 128 px cells at full
        // detail, far more than a 1024 sheet holds beside the splat.
        for i in 0..300usize {
            images.push(BakeImage {
                size: [1, 1],
                rgba: vec![255, 0, 0, 255],
            });
            boxes.push(BakeBox {
                position: [4.0 + (i % 12) as f32, 4.0 + (i / 12) as f32, 22.0],
                rotation: Quat::IDENTITY.to_array(),
                scale: [8.0, 8.0, 8.0],
                colors: [[1.0; 4]; 6],
                textures: [Some(i); 6],
                uvs: [FaceUv::default(); 6],
                container: false,
            });
        }
        let req = BakeRequest {
            region_id: Uuid::new_v4(),
            handle: 0x0100_0000_0002_0000,
            grid_hash: grid_hash("https://grid.example/"),
            size: (size, size),
            heights: vec![10.0; (size * size) as usize],
            comp_start: [10.0; 4],
            comp_range: [60.0; 4],
            origin: (256000.0, 256000.0),
            water_height: -60.0,
            boxes,
            meshes: Vec::new(),
            images,
            ground: [None; 4],
            images_missed: 0,
            images_capped: 0,
            interiors_culled: 0,
            buried_culled: 0,
            mesh_box_fallbacks: 0,
            mesh_candidates: 0,
            materials_missed: 0,
            blank_skipped: 0,
        };
        let params = BakeParams {
            terrain_step: 8,
            max_tris: 200_000,
            ..BakeParams::default()
        };
        let (region, stats) = bake(&req, params).expect("a bake");
        assert_eq!(stats.demoted, 0, "no face gave up its texture to the sheet");
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        let atlas = mesh.atlas.expect("an atlas");
        assert_eq!(atlas.side, 2048, "the sheet grew past a 1024");
        let s = atlas.side as usize;
        let texel = |v: &BakedVert| {
            let x = (v.uv[0] * s as f32).round() as usize;
            let y = (v.uv[1] * s as f32).round() as usize;
            let o = (y.min(s - 1) * s + x.min(s - 1)) * 4;
            &atlas.rgba[o..o + 4]
        };
        // Every box vertex samples its own red cell: a white slab would be
        // the face's tint, and 24 of 300 boxes' worth of red is what a
        // sheet that demoted the tail kept.
        let red = mesh
            .verts
            .iter()
            .filter(|v| {
                let px = texel(v);
                px[0] > 200 && px[1] < 60 && px[2] < 60
            })
            .count();
        assert!(red >= 300 * 24, "every box keeps its texture, got {red} red vertices");
    }

    /// The bake keeps no more than an atlas cell can use: a region's maps at
    /// full size were gigabytes of pixels copied into one request, which is
    /// what ran the viewer out of memory after a bake. Box-filtering down to
    /// the cap averages the blocks, alpha included.
    #[test]
    fn a_bake_texture_is_fitted_to_what_a_cell_can_use() {
        // 4 x 4: left half red, right half blue.
        let mut rgba = Vec::new();
        for _ in 0..4 {
            for x in 0..4 {
                rgba.extend_from_slice(if x < 2 { &[255, 0, 0, 255] } else { &[0, 0, 255, 128] });
            }
        }
        let fitted = BakeImage { size: [4, 4], rgba }.fitted(2);
        assert_eq!(fitted.size, [2, 2], "halved on its longest side");
        assert_eq!(fitted.rgba.len(), 2 * 2 * 4);
        let px = |x: usize, y: usize| fitted.rgba[(y * 2 + x) * 4..(y * 2 + x) * 4 + 4].to_vec();
        assert_eq!(px(0, 0), [255, 0, 0, 255], "the red half stays red");
        assert_eq!(px(1, 0), [0, 0, 255, 128], "the blue half keeps its alpha");
        // Already small enough: the same pixels, untouched.
        let small = BakeImage {
            size: [2, 2],
            rgba: vec![7; 16],
        };
        assert_eq!(small.clone().fitted(256), small);
        // A non-square map keeps its shape.
        let wide = BakeImage {
            size: [8, 2],
            rgba: vec![9; 8 * 2 * 4],
        };
        assert_eq!(wide.fitted(4).size, [4, 1]);
    }

    #[test]
    fn textured_cells_are_shared_and_past_the_budget_bake_solid() {
        // Red-blue checker, white tint: the cell keeps the texels as they are.
        #[rustfmt::skip]
        let image = BakeImage { size: [2, 2], rgba: vec![
            255, 0, 0, 255,   0, 0, 255, 255,
              0, 0, 255, 255, 255, 0, 0, 255,
        ] };
        let blue = BakeImage {
            size: [1, 1],
            rgba: vec![0, 0, 255, 255],
        };
        let mut req = test_request(16, 21.0, Vec::new());
        req.images = vec![image, blue];
        req.images_missed = 3;
        req.images_capped = 5;
        req.interiors_culled = 7;
        // The first two boxes share image and tint: one cell for all twelve
        // faces. The third box's content misses the one-cell budget and its
        // faces fall back to the solid cell of their green tint.
        let white = |position: [f32; 3]| BakeBox {
            position,
            rotation: Quat::IDENTITY.to_array(),
            scale: [2.0, 2.0, 2.0],
            colors: [[1.0, 1.0, 1.0, 1.0]; 6],
            textures: [Some(0); 6],
            uvs: [FaceUv::default(); 6],
            container: false,
        };
        req.boxes = vec![
            white([4.0, 4.0, 22.0]),
            white([12.0, 12.0, 22.0]),
            BakeBox {
                position: [8.0, 8.0, 22.0],
                rotation: Quat::IDENTITY.to_array(),
                scale: [2.0, 2.0, 2.0],
                colors: [[0.0, 1.0, 0.0, 1.0]; 6],
                textures: [Some(1); 6],
                uvs: [FaceUv::default(); 6],
                container: false,
            },
        ];
        let params = BakeParams {
            max_textured_cells: 1,
            atlas_side: 512,
            ..BakeParams::default()
        };
        let (region, stats) = bake(&req, params).expect("a bake");
        assert_eq!(stats.faces, 18, "six faces per box");
        assert_eq!(stats.textured, 12, "the budget caps unique cells, not faces");
        assert_eq!(stats.demoted, 6, "the green box's faces lose their cells");
        assert_eq!(stats.images, 2, "two images resolved");
        assert_eq!(stats.missed, 3, "the request's miss count flows through");
        assert_eq!(stats.capped, 5, "the request's capped count flows through");
        assert_eq!(stats.culled_interiors, 7, "the request's culled count flows through");
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        let atlas = mesh.atlas.expect("an atlas");
        assert_eq!(atlas.side, 1024);
        // One box face is 4 verts / 2 tris, after the terrain: each face's
        // verts share one cell.
        let base = mesh.verts.len() - 3 * 6 * 4;
        let face_uvs = |face: usize| {
            mesh.verts[base + face * 4..base + face * 4 + 4]
                .iter()
                .map(|v| v.uv)
                .collect::<Vec<_>>()
        };
        let textured = face_uvs(0);
        let du = textured
            .iter()
            .map(|uv| uv[0])
            .fold([f32::INFINITY, f32::NEG_INFINITY], |[a, b], x| [a.min(x), b.max(x)]);
        // Cell widths survive u16 uv quantization (1/65535).
        assert!(
            (du[1] - du[0] - 64.0 / f32::from(atlas.side)).abs() < 1e-3,
            "one 64-texel cell: {textured:?}"
        );
        // The second box's faces sample that same shared cell.
        assert_eq!(face_uvs(6), textured, "shared image and tint share the cell");
        let solid = face_uvs(12);
        let su = solid
            .iter()
            .map(|uv| uv[0])
            .fold([f32::INFINITY, f32::NEG_INFINITY], |[a, b], x| [a.min(x), b.max(x)]);
        assert!(
            (su[1] - su[0] - 4.0 / f32::from(atlas.side)).abs() < 1e-3,
            "one 4-texel cell: {solid:?}"
        );
        assert_ne!(
            (textured[0][0] * f32::from(atlas.side)) as u16,
            (solid[0][0] * f32::from(atlas.side)) as u16,
            "separate cells"
        );
        // The textured cell holds the resampled checker (tint is white);
        // the solid cell holds the green tint. Net identity from emission
        // through the pre-flip and the shader flip: sample the uv directly.
        // The atlas rides as BC7, so a texel is close rather than exact.
        let near = |got: &[u8], want: [u8; 4], what: &str| {
            assert!(
                got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 24),
                "{what}: {got:?} vs {want:?}"
            );
        };
        let texel = |uv: [f32; 2]| {
            let side = usize::from(atlas.side);
            let x = (uv[0] * side as f32).round() as usize;
            let y = (uv[1] * side as f32).round() as usize;
            let o = (y.min(side - 1) * side + x.min(side - 1)) * 4;
            atlas.rgba[o..o + 4].to_vec()
        };
        let at = |cell: &[[f32; 2]], a: f32, b: f32| {
            let (u0, v0) = (cell[0][0], cell[0][1]);
            let (u1, v1) = (cell[2][0], cell[2][1]);
            texel([u0 + (u1 - u0) * a, v0 + (v1 - v0) * b])
        };
        near(&at(&textured, 0.25, 0.25), [0, 0, 255, 255], "checker blue");
        near(&at(&textured, 0.75, 0.25), [255, 0, 0, 255], "checker red");
        near(&at(&solid, 0.5, 0.5), [0, 255, 0, 255], "solid green");
    }

    fn order_box(scale: f32, texture: Option<usize>) -> BakeBox {
        BakeBox {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [scale, scale, scale],
            colors: [[1.0; 4]; 6],
            textures: [texture; 6],
            uvs: [FaceUv::default(); 6],
            container: false,
        }
    }

    fn order_mesh(scale: f32, images: Vec<Option<usize>>) -> BakeMesh {
        BakeMesh {
            position: [10.0, 10.0, 22.0],
            rotation: Quat::IDENTITY.to_array(),
            scale: [scale, scale, scale],
            colors: Vec::new(),
            faces: Vec::new(),
            images,
            uvs: Vec::new(),
            container: false,
            budget: None,
        }
    }

    #[test]
    fn biggest_faces_decode_first() {
        // Temporary indices in store order; the mesh faces emit before the
        // box faces whatever the snapshots saw first, and a dropped box
        // spends no decode.
        let meshes = vec![order_mesh(2.0, vec![Some(0)]), order_mesh(16.0, vec![Some(2), Some(2)])];
        let boxes = vec![
            order_box(1.0, Some(3)),
            order_box(8.0, Some(1)),
            order_box(0.0, Some(4)),
            order_box(4.0, None),
        ];
        assert_eq!(image_decode_order(&boxes, &meshes), vec![2, 0, 1, 3]);
    }

    #[test]
    fn resolve_images_backfills_failures_and_counts_the_cap() {
        let ids: Vec<Uuid> = (0..4).map(|_| Uuid::new_v4()).collect();
        let order = vec![2, 0, 1, 3];
        let pixel = |n: u8| BakeImage {
            size: [1, 1],
            rgba: vec![n, n, n, 255],
        };
        // The first id in emission order fails: the next is tried, and the
        // cap stops the tail, which bakes solid.
        let decode = |id: Uuid| (id != ids[0]).then(|| pixel(7));
        let (images, remap, missed, capped) = resolve_images(&ids, &order, 2, &decode);
        assert_eq!(images.len(), 2, "failures do not spend the cap");
        assert_eq!(remap, vec![None, Some(1), Some(0), None]);
        assert_eq!(missed, 1, "the failed lookup");
        assert_eq!(capped, 1, "the id past the cap");
        // Without a cap every id is attempted: one miss, nothing capped.
        let (images, remap, missed, capped) = resolve_images(&ids, &order, 10, &decode);
        assert_eq!(images.len(), 3);
        assert_eq!(remap, vec![None, Some(1), Some(0), Some(2)]);
        assert_eq!((missed, capped), (1, 0));
    }

    fn shell_at(position: [f32; 3], scale: [f32; 3]) -> BakeBox {
        BakeBox {
            position,
            rotation: Quat::IDENTITY.to_array(),
            scale,
            colors: [[1.0; 4]; 6],
            textures: [None; 6],
            uvs: [FaceUv::default(); 6],
            container: true,
        }
    }

    fn clutter_at(position: [f32; 3], scale: [f32; 3]) -> BakeBox {
        BakeBox {
            position,
            rotation: Quat::IDENTITY.to_array(),
            scale,
            colors: [[1.0; 4]; 6],
            textures: [None; 6],
            uvs: [FaceUv::default(); 6],
            container: false,
        }
    }

    #[test]
    fn interiors_culled_and_shells_survive() {
        let house = shell_at([0.0, 0.0, 22.0], [10.0, 10.0, 10.0]);
        let sofa = clutter_at([1.0, 0.0, 22.0], [2.0, 2.0, 2.0]);
        let outside = clutter_at([50.0, 0.0, 22.0], [2.0, 2.0, 2.0]);
        let (boxes, meshes, culled) = cull_interiors(vec![house, sofa, outside], Vec::new());
        assert_eq!(culled, 1, "the sofa inside the house");
        assert!(meshes.is_empty());
        assert_eq!(boxes.len(), 2, "the shell and the outsider survive");
        assert!(boxes.iter().any(|b| b.position == [50.0, 0.0, 22.0]), "the outsider stays");
    }

    #[test]
    fn glass_phantom_and_tiny_shells_contain_nothing() {
        let sofa = clutter_at([0.0, 0.0, 22.0], [2.0, 2.0, 2.0]);
        // A glasshouse is marked no shell at snapshot: its transparency
        // shows the interior.
        let mut glasshouse = shell_at([0.0, 0.0, 22.0], [10.0, 10.0, 10.0]);
        glasshouse.container = false;
        let (boxes, _, culled) = cull_interiors(vec![glasshouse, sofa], Vec::new());
        assert_eq!((culled, boxes.len()), (0, 2), "glass contains nothing");
        // A shed is too small to count, whatever it is marked.
        let shed = shell_at([0.0, 0.0, 22.0], [3.0, 3.0, 2.0]);
        let crate_in_shed = clutter_at([0.5, 0.0, 22.0], [1.0, 1.0, 1.0]);
        let (boxes, _, culled) = cull_interiors(vec![shed, crate_in_shed], Vec::new());
        assert_eq!((culled, boxes.len()), (0, 2), "sheds contain nothing");
        // Equal volumes never cull each other, however they overlap.
        let left = shell_at([0.0, 0.0, 22.0], [10.0, 10.0, 10.0]);
        let right = shell_at([1.0, 0.0, 22.0], [10.0, 10.0, 10.0]);
        let (boxes, _, culled) = cull_interiors(vec![left, right], Vec::new());
        assert_eq!((culled, boxes.len()), (0, 2), "twins both survive");
    }

    #[test]
    fn rotated_shells_cull_by_oriented_box() {
        // A long hall along Y after a quarter turn about Z: the point on
        // its axis is inside, the same distance along X is outside.
        let mut hall = shell_at([0.0, 0.0, 22.0], [10.0, 4.0, 4.0]);
        hall.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array();
        let along = clutter_at([0.0, 3.0, 22.0], [1.0, 1.0, 1.0]);
        let aside = clutter_at([3.0, 0.0, 22.0], [1.0, 1.0, 1.0]);
        let (boxes, _, culled) = cull_interiors(vec![hall, along, aside], Vec::new());
        assert_eq!(culled, 1, "only the axial clutter goes");
        assert!(boxes.iter().any(|b| b.position == [3.0, 0.0, 22.0]), "the outsider stays");
    }

    #[test]
    fn protruding_objects_survive_their_shell() {
        // A beam longer than the house it crosses: its centre sits inside,
        // but its ends show outside, so it must bake. A cushion fully
        // inside still goes.
        let house = shell_at([0.0, 0.0, 22.0], [10.0, 10.0, 10.0]);
        let beam = clutter_at([0.0, 0.0, 22.0], [14.0, 1.0, 1.0]);
        let cushion = clutter_at([1.0, 0.0, 22.0], [2.0, 2.0, 2.0]);
        let (boxes, _, culled) = cull_interiors(vec![house, beam, cushion], Vec::new());
        assert_eq!(culled, 1, "only the cushion goes");
        assert!(boxes.iter().any(|b| b.scale == [14.0, 1.0, 1.0]), "the beam stays");
    }

    #[test]
    fn mesh_bounds_never_hide_objects_inside_an_open_mesh() {
        let mut open_mesh = order_mesh(20.0, Vec::new());
        open_mesh.position = [0.0, 0.0, 22.0];
        let visible = clutter_at([1.0, 0.0, 22.0], [2.0, 2.0, 2.0]);
        let (boxes, meshes, culled) = cull_interiors(vec![visible], vec![open_mesh]);
        assert_eq!(culled, 0, "mesh bounds do not prove enclosure");
        assert_eq!(boxes.len(), 1);
        assert_eq!(meshes.len(), 1);
    }

    #[test]
    fn buried_boxes_leave_the_bake_while_foundations_stay() {
        let hm = flat_heights(64, 21.0);
        // A cellar fully under flat ground: its top below the heightfield.
        let cellar = clutter_at([10.0, 10.0, 18.0], [4.0, 4.0, 4.0]);
        assert!(buried(&cellar, &hm), "top at 20 under ground at 21");
        // A foundation whose top clears the ground keeps baking.
        let foundation = clutter_at([20.0, 10.0, 19.5], [4.0, 4.0, 4.0]);
        assert!(!buried(&foundation, &hm), "top at 21.5 above ground");
        // A grazing top stays: coplanar faces would flicker, not hide.
        let grazing = clutter_at([30.0, 10.0, 19.0], [4.0, 4.0, 4.0]);
        assert!(!buried(&grazing, &hm), "top at 21 within the margin");
        // A tilted box with one end out keeps baking.
        let mut tilted = clutter_at([40.0, 10.0, 20.0], [8.0, 2.0, 2.0]);
        tilted.rotation = Quat::from_rotation_y(0.3).to_array();
        assert!(!buried(&tilted, &hm), "the raised end shows");
        // Unstreamed ground keeps the box: zero-fill is not burial.
        let mut patchy = flat_heights(64, 21.0);
        patchy.patch_received.iter_mut().for_each(|r| *r = false);
        assert!(!buried(&cellar, &patchy), "no patch, no burial");
        // And the bake counts what it drops.
        let req = test_request(64, 21.0, vec![cellar, foundation]);
        let (region, stats) = bake(&req, BakeParams::default()).expect("a bake");
        assert_eq!(stats.buried_culled, 1, "only the cellar goes");
        decode_mesh(&region.payload).expect("the payload still decodes");
    }

    #[test]
    fn snapshots_mark_shells() {
        let mut faces = TextureEntry::default();
        for face in &mut faces.faces {
            face.texture = aurora_prim::te::BLANK_TEXTURE;
        }
        faces.faces[0].color = [1.0, 0.0, 0.0, 1.0];
        let mut store = ObjectStore::default();
        let mut update = test_update(302);
        update.texture_entry = Some(Arc::new(faces.clone()));
        let idx = store.upsert(7, update);
        let hm = flat_heights(256, 21.0);
        let shot = snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).expect("the prim bakes");
        assert!(shot.container, "a solid blank box hides its interior");
        let mut textured = faces.clone();
        textured.faces[0].texture = Uuid::new_v4();
        let mut update = test_update(305);
        update.texture_entry = Some(Arc::new(textured));
        let idx = store.upsert(7, update);
        let shot = snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).expect("the textured prim bakes");
        assert!(!shot.container, "an unknown texture may have transparent holes");
        let mut update = test_update(307);
        update.texture_entry = Some(Arc::new(faces.clone()));
        update.extra.render_materials = vec![(0, Uuid::new_v4())];
        let idx = store.upsert(7, update);
        let shot = snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).expect("the material prim bakes");
        assert!(!shot.container, "an unresolved material may have transparent holes");
        let mut update = test_update(306);
        update.volume.profile.hollow = 0.5;
        update.texture_entry = Some(Arc::new(faces.clone()));
        let idx = store.upsert(7, update);
        let shot = snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).expect("the hollow prim bakes");
        assert!(!shot.container, "a hollow shape does not fill its bounds");
        // Glass shows the interior: a translucent face contains nothing.
        let mut glass = faces.clone();
        glass.faces[0].color[3] = 0.5;
        let mut update = test_update(303);
        update.texture_entry = Some(Arc::new(glass));
        let idx = store.upsert(7, update);
        let shot = snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).expect("the glass bakes");
        assert!(!shot.container, "translucent faces contain nothing");
        // Phantom walls are not really there.
        let mut update = test_update(304);
        update.texture_entry = Some(Arc::new(faces));
        update.update_flags = PRIM_PHANTOM;
        let idx = store.upsert(7, update);
        let shot = snapshot_object(&store, idx, &hm, 100.0, None, &mut |_| None).expect("the phantom bakes");
        assert!(!shot.container, "phantom prims contain nothing");
    }

    #[test]
    fn terrain_layer_weights_sum_to_one() {
        for c in [0.0, 0.25, 0.5, 1.0, 1.5, 2.0, 2.75, 3.0] {
            let w = terrain_weights(c);
            assert!(w.iter().all(|&x| (0.0..=1.0).contains(&x)), "bounds at {c}: {w:?}");
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5, "partition at {c}: {w:?}");
        }
        // The ramp ends park the composition on its outer layers.
        assert!(terrain_weights(0.0)[0] > 0.99, "band 0 at zero");
        assert!(terrain_weights(3.0)[3] > 0.99, "band 3 at three");
    }

    #[test]
    fn the_splat_samples_cached_detail_textures() {
        // Flat ground pinned to composition 3 (zero range, heights far
        // above the start so the noise stays positive): the splat is the
        // layer-3 detail texel where cached, the procedural band colour
        // where not.
        let size = 16;
        let dry = |ground: [Option<usize>; 4], images: Vec<BakeImage>| BakeRequest {
            region_id: Uuid::new_v4(),
            handle: 0x0100_0000_0002_0000,
            grid_hash: grid_hash("https://grid.example/"),
            size: (size, size),
            heights: vec![200.0; (size * size) as usize],
            comp_start: [10.0; 4],
            comp_range: [0.0; 4],
            origin: (256000.0, 256000.0),
            water_height: -60.0,
            boxes: Vec::new(),
            meshes: Vec::new(),
            images,
            ground,
            images_missed: 0,
            images_capped: 0,
            interiors_culled: 0,
            buried_culled: 0,
            mesh_box_fallbacks: 0,
            mesh_candidates: 0,
            materials_missed: 0,
            blank_skipped: 0,
        };
        let params = BakeParams {
            atlas_side: 64,
            terrain_step: 4,
            max_tris: 10_000,
            ..BakeParams::default()
        };
        let splat_px = |region: &BakedRegion| {
            let mesh = decode_mesh(&region.payload).expect("the payload decodes");
            let atlas = mesh.atlas.expect("an atlas");
            // An interior vertex: edge uvs land on the splat block's border.
            let v = mesh
                .verts
                .iter()
                .find(|v| (v.pos[0] - 4.0).abs() < 0.5 && (v.pos[1] - 4.0).abs() < 0.5)
                .expect("an interior vertex");
            let x = (v.uv[0] * 64.0).round() as usize;
            let y = (v.uv[1] * 64.0).round() as usize;
            let o = (y.min(63) * 64 + x.min(63)) * 4;
            atlas.rgba[o..o + 4].to_vec()
        };
        let red = BakeImage {
            size: [1, 1],
            rgba: vec![255, 0, 0, 255],
        };
        let (region, _) = bake(&dry([None, None, None, Some(0)], vec![red]), params).expect("a bake");
        let px = splat_px(&region);
        assert!(px[0] > 200 && px[1] < 100 && px[2] < 100, "the detail texel: {px:?}");
        // No cached detail: the procedural band colour (greyish band 3).
        let (region, _) = bake(&dry([None; 4], Vec::new()), params).expect("a bake");
        let px = splat_px(&region);
        assert!(px[0] > 80 && px[0] < 150 && px[2] > 80, "the fallback band: {px:?}");
    }

    #[test]
    fn the_splat_matches_the_ground_it_covers() {
        // A north-south waterline with a zero composition range (band 0
        // everywhere, so the colours are deterministic): north drowns
        // blue-green, south stays ground brown. A flipped splat or flipped
        // sampling would swap them.
        let size = 16;
        let heights: Vec<f32> = (0..size * size).map(|i| if i / size < size / 2 { -50.0 } else { -70.0 }).collect();
        let req = BakeRequest {
            region_id: Uuid::new_v4(),
            handle: 0x0100_0000_0002_0000,
            grid_hash: grid_hash("https://grid.example/"),
            size: (size, size),
            heights,
            comp_start: [10.0; 4],
            comp_range: [0.0; 4],
            origin: (256000.0, 256000.0),
            water_height: -60.0,
            boxes: Vec::new(),
            meshes: Vec::new(),
            images: Vec::new(),
            ground: [None; 4],
            images_missed: 0,
            images_capped: 0,
            interiors_culled: 0,
            buried_culled: 0,
            mesh_box_fallbacks: 0,
            mesh_candidates: 0,
            materials_missed: 0,
            blank_skipped: 0,
        };
        let params = BakeParams {
            atlas_side: 64,
            terrain_step: 4,
            max_tris: 10_000,
            ..BakeParams::default()
        };
        let (region, _) = bake(&req, params).expect("a bake");
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        let atlas = mesh.atlas.expect("an atlas");
        assert_eq!(atlas.side, 1024);
        // The upload samples the vertex's uv directly (its pre-flip and the
        // shader's flip cancel): the texel of the vertex's own ground.
        let texel = |v: &BakedVert| {
            let side = usize::from(atlas.side);
            let x = (v.uv[0] * side as f32).round() as usize;
            let y = (v.uv[1] * side as f32).round() as usize;
            let o = (y.min(side - 1) * side + x.min(side - 1)) * 4;
            atlas.rgba[o..o + 4].to_vec()
        };
        let is_water = |px: &[u8]| px[2] > px[0];
        // Interior rows clear of the waterline and the border (y=0 samples
        // past the splat block): orientation shows.
        for v in mesh
            .verts
            .iter()
            .filter(|v| (v.pos[1] - 4.0).abs() < 0.5 || (v.pos[1] - 12.0).abs() < 0.5)
        {
            let wet_ground = v.pos[1] > 8.0;
            assert_eq!(is_water(&texel(v)), wet_ground, "texel of {:?}", v.pos);
            assert_eq!(is_water(&v.color), wet_ground, "vertex of {:?}", v.pos);
        }
    }

    #[test]
    fn textured_payloads_hold_no_asset_id() {
        let mesh_id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("aurora-impostor-texid-{mesh_id}"));
        write_mesh_fixture(&dir, &mesh_id);
        let mut store = ObjectStore::default();
        let idx = store.upsert(7, mesh_update(501, mesh_id));
        let hm = flat_heights(256, 21.0);
        // Whatever face texture ids the object carries resolve to image 0;
        // the request keeps pixels only.
        let mut seen = Vec::new();
        let shot = snapshot_mesh(
            &store,
            idx,
            &hm,
            100.0,
            &dir,
            &mut |id| {
                seen.push(id);
                Some(0)
            },
            MESH_LOD_DEFAULT as usize,
        )
        .expect("the cached mesh snapshots");
        assert!(!seen.is_empty(), "the face texture is resolved");
        let _ = std::fs::remove_dir_all(&dir);
        let mut req = test_request(64, 21.0, Vec::new());
        req.images = vec![BakeImage {
            size: [1, 1],
            rgba: vec![9, 9, 9, 255],
        }];
        req.meshes = vec![shot];
        let (region, _) = bake(&req, BakeParams::default()).expect("a bake");
        for id in seen.iter().chain(std::iter::once(&mesh_id)) {
            let bytes: &[u8] = id.as_bytes();
            assert!(
                region.payload.windows(bytes.len()).all(|w| w != bytes),
                "no asset id in the payload"
            );
        }
    }

    #[test]
    fn detail_follows_distance() {
        assert_eq!(lod_params(0.0), BakeParams::default());
        assert_eq!(lod_params(LOD_FULL_DISTANCE_M), BakeParams::default());
        let far = lod_params(LOD_FULL_DISTANCE_M + 1.0);
        assert_eq!(far.terrain_step, 8);
        assert_eq!(far.max_tris, FAR_MAX_TRIS);
        assert!(
            FAR_MAX_TRIS < BakeParams::default().max_tris,
            "the tour's coarse-file line needs a far tier below the full one"
        );
        assert_eq!(far.max_objects, 128);
        assert_eq!(far.ground_band, BakeParams::default().ground_band);
        assert_eq!(
            BakeParams::default().max_textured_cells,
            4096,
            "a city references more maps than 2048 cells hold"
        );
        assert_eq!(far.max_textured_cells, 512);
        // the same ground bakes smaller far away
        let req = test_request(64, 21.0, vec![test_box(4.0, [1.0, 0.0, 0.0, 1.0])]);
        let near = bake(&req, BakeParams::default()).expect("a bake").0.triangles;
        let coarse = bake(&req, far).expect("a bake").0.triangles;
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
                uv: [0.0, 0.0],
            }],
            indices: vec![],
            atlas: None,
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
        let (region, stats) = spawn_bake_and_save(dir.clone(), req, BakeParams::default())
            .join()
            .expect("the worker")
            .expect("the bake");
        assert_eq!(stats.faces, 6, "one box bakes six faces");
        assert_eq!(load(&dir, key), Some(region));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_manager_lists_and_deletes_cached_regions() {
        let dir = std::env::temp_dir().join(format!("aurora-region-list-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("a temporary store");
        assert!(list(&dir).is_empty(), "nothing cached yet");
        let region = BakedRegion::new(
            Uuid::new_v4(),
            0x0100_0000_0002_0000,
            grid_hash("https://grid.example/"),
            (256, 256),
            42,
            vec![1, 2, 3],
        );
        save(&dir, &region).expect("seal the snapshot");
        std::fs::write(dir.join(FOLDER).join("damaged.ric"), b"not a sealed file").expect("a damaged file");
        std::fs::write(dir.join(FOLDER).join("note.txt"), b"not a cache file").expect("another extension");
        let listed = list(&dir);
        assert_eq!(listed.len(), 1, "only the sealed region lists");
        assert_eq!(listed[0].region_id, region.region_id);
        assert_eq!(listed[0].handle, region.handle);
        assert_eq!(listed[0].grid_hash, region.grid_hash);
        assert_eq!(listed[0].size, region.size);
        assert_eq!(listed[0].triangles, 42);
        assert!(listed[0].bytes > 0);
        assert_eq!(listed[0].captured_ms, region.captured_ms);
        remove(&listed[0].file).expect("delete the file");
        assert!(list(&dir).is_empty(), "deleted files never list");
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
        let lod = MESH_LOD_DEFAULT as usize;
        assert!(
            world
                .impostor_bake_request(handle, 100.0, &|_| None, lod, BakeParams::default().max_mesh_snapshots, true, false)
                .is_some(),
            "demo ground bakes"
        );
        world.grid_name.clear();
        assert_eq!(
            world.impostor_bake_request(handle, 100.0, &|_| None, lod, BakeParams::default().max_mesh_snapshots, true, false),
            None,
            "no cache identity"
        );
        let fresh = super::super::World::new(Arc::new(AvatarLibrary::load()));
        assert_eq!(
            fresh.impostor_bake_request(handle, 100.0, &|_| None, lod, BakeParams::default().max_mesh_snapshots, true, false),
            None,
            "no region"
        );
    }

    #[test]
    fn a_baked_region_loads_back_by_its_drop_key() {
        let (mut world, handle, info) = demo_world();
        // The demo's heightmap arrives without patches: give it ground.
        if let Some(region) = world.regions.get_mut(&handle) {
            region.heightmap.heights.fill(21.0);
        }
        let req = world
            .impostor_bake_request(
                handle,
                100.0,
                &|_| None,
                MESH_LOD_DEFAULT as usize,
                BakeParams::default().max_mesh_snapshots,
                true,
                false,
            )
            .expect("demo ground bakes");
        let (region, _) = bake(&req, BakeParams::default()).expect("a bake");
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
