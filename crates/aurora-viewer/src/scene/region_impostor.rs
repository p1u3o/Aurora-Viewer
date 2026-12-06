//! Decorative impostors of disconnected neighbouring regions
//! (`world::region_impostors`): the baked ground and ground-level boxes of a
//! region whose simulator went away, drawn in its place until the handshake
//! comes back.
//!
//! The mesh is region-local (the record carries the region's offset, as the
//! terrain chunks do), lit like any matte face so that it takes the sun, the
//! haze and the night with it, and opaque apart from an alpha cutout (masked
//! like a legacy face at 0.33, so cutout foliage keeps its holes): it casts
//! no shadow, shows in no reflection, probe or water pass, and is never
//! picked (the picking tables only know objects). Its colours ride a small
//! texture, one texel per vertex, because the mesh arena carries no vertex
//! colours.

use super::CullView;
use crate::world::World;
use crate::world::region_impostors::{BakeParams, BakedMesh, decode, decode_mesh};
use aurora_net::RegionHandle;
use aurora_render::types::flags;
use aurora_render::{DrawCmd, DrawRecord, MeshAlloc, MipLevel, Renderer, Vertex, build_mips};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};
use uuid::Uuid;

/// How often a connected region is baked again: ground and objects move on
/// the grid, and a stale impostor would show what is no longer there.
const BAKE_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// How far a cached impostor is drawn at release. The draw distance has no
/// say in it: an impostor is what shows a region once that distance no
/// longer streams it, so it stands out to the sweep's kilometre and a half,
/// and the cache is what bounds the list.
pub const DEFAULT_RANGE_M: f32 = 1536.0;
/// Closest the impostor range knob goes: inside it a region still streams
/// itself.
pub const MIN_RANGE_M: f32 = 256.0;
/// Furthest it goes: horizon density against the fog, for the test of it.
pub const MAX_RANGE_M: f32 = 20_000.0;

/// Whether an impostor of this centre and radius is drawn from `eye`: the
/// cache's own range, whatever the draw distance is.
fn in_range(center: Vec3, eye: Vec3, radius: f32, range: f32) -> bool {
    (center - eye).length() - radius <= range
}
/// How long a missing or damaged file is left alone before it is tried
/// again: the sweep of the next task writes it while the region is down.
const RETRY_INTERVAL: Duration = Duration::from_secs(30);
/// How often the store is listed for bakes to draw. A header a file, and it
/// is what finds the neighbourhood's impostors after a relog.
const CACHED_LIST_INTERVAL: Duration = Duration::from_secs(20);
/// How often one cached impostor may be loaded: a file read, a BC7 decode of
/// the atlas and a mesh upload, so not one per frame each.
const CACHED_LOAD_INTERVAL: Duration = Duration::from_millis(250);

/// How long a due bake waits for its region's textures, in syncs: at 60 fps
/// this holds a region back for about 30 seconds, after which it bakes with
/// whatever arrived (a map that 403s must not block it for ever).
const TEXTURE_WAIT_LIMIT: u32 = 1800;

/// Whether a baked impostor leaves the GPU: its region streams again (live
/// replaces baked, so a reconnected region would otherwise draw its old bake
/// over itself) or it went away for good (in neither map). A region that is
/// only dropped keeps its impostor.
fn should_evict_gpu(in_regions: bool, in_dropped: bool) -> bool {
    in_regions || !in_dropped
}

/// Whether a cached-only impostor is done: its region never streamed and
/// never dropped in this session, so the cache's own range is what keeps it
/// or lets it go (with a little slack, so one standing on the edge does not
/// blink in and out with every step).
fn cached_expired(center: Vec3, eye: Vec3, radius: f32, range: f32) -> bool {
    !in_range(center, eye, radius, range * 1.15)
}

/// Whether the scene's opportunistic bake of this region waits: only the
/// first bake, and only while textures still stream in. A cold cache bakes
/// faces solid white; the sweep and the tour bake on demand and never wait.
fn wait_for_textures(first_bake: bool, textures_idle: bool) -> bool {
    first_bake && !textures_idle
}

/// Owned pixels for one texture id, decoded on the calling thread: the bake
/// request's resolver. First the resident pixels; failing that the disk
/// store, which keeps every texture this viewer ever fetched as BC7 or
/// JPEG 2000 — the bakes of a region no camera has shown need those, since
/// nothing had them in memory. `None` (uncached, undecodable) bakes the face
/// solid.
pub fn bake_pixels(textures: &super::textures::TextureStreamer, id: &Uuid) -> Option<crate::world::region_impostors::BakeImage> {
    let source = textures.preview_source(id);
    let image = source.clone().image(*id).or_else(|| source.whole_image(*id))?;
    Some(
        crate::world::region_impostors::BakeImage {
            size: image.size,
            rgba: image.rgba.to_vec(),
        }
        // No cell is finer than 128 texels: keeping the decoder's full size
        // copied gigabytes of pixels into one bake.
        .fitted(crate::world::region_impostors::MAX_BAKE_TEXTURE_SIDE),
    )
}
/// The colour texture stays small: one texel per vertex, mipmapped.
const MAX_TEXTURE_SIDE: u32 = 512;

struct ImpostorGpu {
    alloc: MeshAlloc,
    tex: u32,
    record: u32,
    offset: Option<Vec3>,
    center: Vec3,
    radius: f32,
    /// Drawn from the store alone: a region this session never connected to
    /// and never saw drop. It stays while it is in range instead of going
    /// with the next sync.
    cached: bool,
    bottom: f32,
    height: f32,
    arrival: Arrival,
}

#[derive(Clone, Copy, Debug)]
enum Arrival {
    Pending,
    Hologram(Instant, u32),
    Sweep(Instant, u32),
    Done,
}

/// Use the same grid and sweep as other arriving world geometry. A cached
/// region starts only once it can actually be seen outside a loading screen.
fn arrival_value(phase: &mut Arrival, enabled: bool, visible: bool, now: Instant, ms: u32, bottom: f32, height: f32) -> [u32; 4] {
    use super::rez::{record_value, sweep_for};
    use aurora_render::rez_mode;

    if !enabled {
        *phase = Arrival::Done;
    }
    match *phase {
        Arrival::Pending if visible => *phase = Arrival::Hologram(now, ms),
        Arrival::Hologram(start, _) if now.saturating_duration_since(start) >= Duration::from_millis(300) => {
            *phase = Arrival::Sweep(now, ms);
        }
        Arrival::Sweep(start, _) if now.saturating_duration_since(start) >= sweep_for(height) + Duration::from_millis(60) => {
            *phase = Arrival::Done;
        }
        _ => {}
    }
    match *phase {
        Arrival::Hologram(_, start) => record_value(rez_mode::HOLOGRAM, start, Duration::ZERO, bottom, height),
        Arrival::Sweep(_, start) => record_value(rez_mode::SWEEP, start, sweep_for(height), bottom, height),
        Arrival::Pending | Arrival::Done => [0; 4],
    }
}

/// Handle for the one-off preview impostor: never a real region (grid
/// coordinates always fit their halves), never drawn from the store, freed
/// on close or replace.
pub const PREVIEW_HANDLE: RegionHandle = u64::MAX;
/// How far east of the agent a runtime preview floats: past any connected
/// region, in empty space, with the camera jumped to it.
pub const PREVIEW_GAP_M: f32 = 2048.0;

/// Where a runtime preview floats for this agent position: east past any
/// connected region, so the bake draws against empty space. Pure, so the
/// demo and the window share it and the tests pin it.
pub fn preview_site(agent: Vec3) -> Vec3 {
    agent + Vec3::new(PREVIEW_GAP_M, 0.0, 0.0)
}

pub struct RegionImpostors {
    gpu: HashMap<RegionHandle, ImpostorGpu>,
    last_bake: HashMap<RegionHandle, Instant>,
    skipped: HashMap<RegionHandle, Instant>,
    /// How many syncs a due region has been held back waiting for its
    /// textures: a map that never arrives must not stop the bake for ever.
    texture_waits: HashMap<RegionHandle, u32>,
    /// The store's bakes, listed every [`CACHED_LIST_INTERVAL`]: with nothing
    /// dropped yet (a fresh login), this is what says which regions can be
    /// drawn from their file.
    cached: Vec<crate::world::region_impostors::CachedEntry>,
    cached_listed_at: Option<Instant>,
    /// When the last cached impostor went up, so the store is not decoded
    /// into the GPU one file per frame.
    cached_loaded_at: Option<Instant>,
    /// Handles whose file would not load, left alone like a dropped region.
    cached_failed: HashMap<RegionHandle, Instant>,
    preview: Option<ImpostorGpu>,
    range: f32,
    mesh_lod: u32,
    cull_interiors: bool,
}

impl Default for RegionImpostors {
    fn default() -> Self {
        Self {
            gpu: HashMap::new(),
            last_bake: HashMap::new(),
            skipped: HashMap::new(),
            texture_waits: HashMap::new(),
            cached: Vec::new(),
            cached_listed_at: None,
            cached_loaded_at: None,
            cached_failed: HashMap::new(),
            preview: None,
            range: DEFAULT_RANGE_M,
            mesh_lod: crate::world::region_impostors::MESH_LOD_DEFAULT,
            cull_interiors: true,
        }
    }
}

/// The mesh as the renderer takes it: converted vertices and 16-bit
/// indices, or `None` when there is nothing to draw or it does not fit the
/// arena's index range. The V is pre-flipped: the legacy diffuse path reads
/// `ll_uv` (`1 - v`, as Second Life textures are stored upside down).
pub fn convert_mesh(mesh: &BakedMesh, side: u32) -> Option<(Vec<Vertex>, Vec<u16>)> {
    convert_mesh_with(mesh, side, false)
}

/// The textured mesh: the atlas UVs straight from the payload, V pre-flipped
/// like the colour path (the baker authored the atlas flipped, so the
/// sampled texel is the face's own).
pub fn convert_mesh_textured(mesh: &BakedMesh) -> Option<(Vec<Vertex>, Vec<u16>)> {
    convert_mesh_with(mesh, 0, true)
}

fn convert_mesh_with(mesh: &BakedMesh, side: u32, textured: bool) -> Option<(Vec<Vertex>, Vec<u16>)> {
    if mesh.verts.is_empty() || mesh.indices.is_empty() || mesh.verts.len() > u16::MAX as usize {
        return None;
    }
    let side = side.max(1) as f32;
    let vertices = mesh
        .verts
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let n = Vec3::from_array(v.normal).normalize_or_zero();
            let uv = if textured {
                [v.uv[0], 1.0 - v.uv[1]]
            } else {
                [
                    ((i as u32 % side as u32) as f32 + 0.5) / side,
                    1.0 - ((i as u32 / side as u32) as f32 + 0.5) / side,
                ]
            };
            Vertex::new(v.pos, n.to_array(), uv)
        })
        .collect::<Vec<_>>();
    let indices = mesh.indices.iter().map(|&i| i as u16).collect::<Vec<_>>();
    Some((vertices, indices))
}

/// The side of the colour texture for `n` vertices: the smallest square
/// that holds them all, so the last vertex always has its texel.
pub fn texture_side(n: usize) -> u32 {
    let root = n.isqrt();
    (root + usize::from(root * root < n)).max(1) as u32
}

/// The colours as a texture, one texel per vertex in the same order: the
/// shader reads texel `i` for vertex `i`.
pub fn color_texture(mesh: &BakedMesh) -> Option<(u32, Vec<u8>)> {
    if mesh.verts.is_empty() {
        return None;
    }
    let side = texture_side(mesh.verts.len());
    if side > MAX_TEXTURE_SIDE {
        return None;
    }
    let mut rgba = vec![0u8; (side * side) as usize * 4];
    for (i, v) in mesh.verts.iter().enumerate() {
        rgba[i * 4..i * 4 + 4].copy_from_slice(&v.color);
    }
    Some((side, rgba))
}

/// The mesh's sphere, region-local like the terrain chunks'.
pub fn mesh_bounds(mesh: &BakedMesh) -> Option<(Vec3, f32)> {
    if mesh.verts.is_empty() {
        return None;
    }
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    for v in &mesh.verts {
        let p = Vec3::from_array(v.pos);
        min = min.min(p);
        max = max.max(p);
    }
    let center = (min + max) * 0.5;
    let radius = mesh
        .verts
        .iter()
        .map(|v| (Vec3::from_array(v.pos) - center).length())
        .fold(0.0f32, f32::max);
    (center.is_finite() && radius.is_finite()).then_some((center, radius))
}

fn mip_levels(side: u32) -> u32 {
    let mut levels = 1;
    let mut s = side;
    while s > 1 {
        s = (s / 2).max(1);
        levels += 1;
    }
    levels
}

/// Alpha cutoff for the impostor's mask test: without a material LL uses
/// 0.33 for PASS_ALPHA_MASK (llvovolume.cpp), so cutout foliage keeps its
/// holes while solid geometry is untouched.
const MASK_CUTOFF: f32 = 0.33;

fn make_record(tex: u32, offset: Vec3, handle: RegionHandle) -> DrawRecord {
    DrawRecord {
        model: Mat4::from_translation(offset).to_cols_array_2d(),
        base_color: [1.0; 4],
        tex: [
            tex,
            aurora_render::textures::FLAT_NORMAL,
            aurora_render::textures::WHITE,
            aurora_render::textures::WHITE,
        ],
        // Alpha-tested like a masked legacy face: cutout foliage (leaf
        // planes with transparent texels) draws its holes instead of its
        // quads. Solid faces carry full alpha and are unaffected.
        //
        // Deliberately not `LEGACY_MAT`: that flag is what the live scene
        // sets for a face that has an LL material, and the shader then reads
        // the material's specular map and colour (`m.legacy_spec`, with
        // `mr_s` = WHITE and the record's default white specular colour)
        // and adds a broad white highlight over the baked texture, which
        // washed every impostor face out to near white. A bake carries no
        // material: its faces draw like a plain texture-entry face.
        flags: [flags::ALPHA_MASK, 0, 0, 0],
        params: [0.0, 0.0, 0.0, MASK_CUTOFF],
        identity: [
            aurora_render::oit_tie(*b"auroraregionimp!", (handle ^ (handle >> 32)) as u32),
            0,
            0,
            0,
        ],
        ..Default::default()
    }
}

impl RegionImpostors {
    fn free_gpu(renderer: &mut Renderer, impostor: ImpostorGpu) {
        renderer.free_mesh(impostor.alloc);
        renderer.free_texture(impostor.tex);
        renderer.records.free(impostor.record);
    }

    fn upload(renderer: &mut Renderer, handle: RegionHandle, mesh: &BakedMesh, offset: Vec3, cached: bool) -> Option<ImpostorGpu> {
        // The atlas rides along when the payload has one (v3); colour-only
        // files (v2) keep the one-texel-per-vertex texture.
        let (vertices, indices, tex_side, rgba) = match &mesh.atlas {
            Some(atlas) => {
                let (vertices, indices) = convert_mesh_textured(mesh)?;
                (vertices, indices, atlas.side as u32, atlas.rgba.clone())
            }
            None => {
                let side = texture_side(mesh.verts.len());
                let (vertices, indices) = convert_mesh(mesh, side)?;
                let (tex_side, rgba) = color_texture(mesh)?;
                (vertices, indices, tex_side, rgba)
            }
        };
        let (center, radius) = mesh_bounds(mesh)?;
        let bottom = mesh.verts.iter().map(|v| v.pos[2]).fold(f32::INFINITY, f32::min);
        let top = mesh.verts.iter().map(|v| v.pos[2]).fold(f32::NEG_INFINITY, f32::max);
        let mips = build_mips(tex_side, tex_side, rgba, mip_levels(tex_side));
        let levels = mips
            .iter()
            .map(|(w, h, d)| MipLevel {
                width: *w,
                height: *h,
                data: d,
            })
            .collect::<Vec<_>>();
        let tex = renderer.create_texture(&levels)?;
        let alloc = match renderer.upload_mesh(&vertices, &indices) {
            Some(alloc) => alloc,
            None => {
                renderer.free_texture(tex);
                return None;
            }
        };
        let record = renderer.records.alloc(make_record(tex, offset, handle));
        Some(ImpostorGpu {
            alloc,
            tex,
            record,
            offset: Some(offset),
            center,
            radius,
            cached,
            bottom,
            height: (top - bottom).max(0.05),
            arrival: Arrival::Pending,
        })
    }

    pub fn update_arrivals(&mut self, renderer: &mut Renderer, view: &CullView, enabled: bool, covered: bool, now: Instant) {
        let ms = renderer.anim_clock().ms(now);
        for impostor in self.gpu.values_mut() {
            let Some(offset) = impostor.offset else { continue };
            let center = impostor.center + offset;
            let visible =
                !covered && in_range(center, view.eye, impostor.radius, self.range) && view.sphere_visible(center, impostor.radius);
            let value = arrival_value(
                &mut impostor.arrival,
                enabled,
                visible,
                now,
                ms,
                impostor.bottom + offset.z,
                impostor.height,
            );
            renderer.records.set_rez(impostor.record, value);
        }
    }

    /// Show a sealed cache file's mesh at `offset`: the demo file preview
    /// and the Cached Regions preview share it. The envelope's identity
    /// (region, grid, capture) is deliberately not checked: this is local
    /// inspection of a file the user picked, never the automatic draw, and
    /// nothing is written or shared. Replaces any previous preview.
    /// Returns the mesh centre (region-local) and radius for framing, or
    /// `None` when the bytes do not decode or the GPU refuses them.
    pub fn preview_payload(&mut self, renderer: &mut Renderer, envelope: &[u8], offset: Vec3) -> Option<(Vec3, f32)> {
        let region = decode(envelope)?;
        let mesh = decode_mesh(&region.payload)?;
        let impostor = Self::upload(renderer, PREVIEW_HANDLE, &mesh, offset, false)?;
        let framed = (impostor.center, impostor.radius);
        if let Some(old) = self.preview.replace(impostor) {
            Self::free_gpu(renderer, old);
        }
        Some(framed)
    }

    /// The horizon test knob, from the debug settings (Developer only,
    /// never saved): clamped here so every reader sees a usable range.
    pub fn set_range(&mut self, range: f32) {
        self.range = range.clamp(MIN_RANGE_M, MAX_RANGE_M);
    }

    /// The mesh LOD test knob, from the debug settings (Developer only,
    /// never saved): 0 lowest … 3 high. Clamped here so the baker never
    /// sees a LOD the asset cannot name.
    pub fn set_mesh_lod(&mut self, lod: u32) {
        self.mesh_lod = lod.min(crate::world::region_impostors::MESH_LOD_MAX);
    }

    /// The interior-cull test knob, from the debug settings (Developer only,
    /// never saved): off for one bake shows whether missing buildings were
    /// culled interiors or never baked at all.
    pub fn set_cull_interiors(&mut self, cull: bool) {
        self.cull_interiors = cull;
    }

    /// Whether a preview is up (demo file or window).
    pub fn previewing(&self) -> bool {
        self.preview.is_some()
    }

    /// Take down the preview, if any.
    pub fn clear_preview(&mut self, renderer: &mut Renderer) {
        if let Some(old) = self.preview.take() {
            Self::free_gpu(renderer, old);
        }
    }

    /// Bake the connected regions that are due, load the dropped ones, and
    /// forget what went away for good. A bake runs on the baker's worker;
    /// only one region is sent per sync.
    pub fn sync(
        &mut self,
        renderer: &mut Renderer,
        world: &mut World,
        textures: &dyn Fn(Uuid) -> Option<crate::world::region_impostors::BakeImage>,
        textures_ready: &dyn Fn(Uuid) -> bool,
        textures_idle: bool,
    ) {
        // Live regions evict too, not just forgotten ones: the handshake
        // puts a reconnected region back in `regions` while its bake is
        // still on the GPU, and it would draw over the streaming region.
        // A cached-only impostor (a region this session never streamed and
        // never saw drop) is not "forgotten": it stays while the cache's own
        // range holds it, and only then goes.
        let eye = world.agent.position;
        let stale: Vec<RegionHandle> = self
            .gpu
            .iter()
            .filter(|(handle, impostor)| {
                let live = world.regions.contains_key(*handle);
                let dropped = world.dropped_regions.contains_key(*handle);
                if impostor.cached && !live && !dropped {
                    let center = impostor.center + impostor.offset.unwrap_or(Vec3::ZERO);
                    return cached_expired(center, eye, impostor.radius, self.range);
                }
                should_evict_gpu(live, dropped)
            })
            .map(|(handle, _)| *handle)
            .collect();
        for handle in stale {
            if let Some(impostor) = self.gpu.remove(&handle) {
                Self::free_gpu(renderer, impostor);
            }
        }
        self.last_bake.retain(|handle, _| world.regions.contains_key(handle));
        self.skipped.retain(|handle, _| world.dropped_regions.contains_key(handle));
        for (handle, impostor) in &mut self.gpu {
            let offset = world.region_offset(*handle);
            if offset != impostor.offset {
                impostor.offset = offset;
                if let Some(offset) = offset {
                    renderer.records.set(impostor.record, make_record(impostor.tex, offset, *handle));
                }
            }
        }
        let Some(store) = world.cache_dir.clone() else { return };
        if world.grid_name.is_empty() {
            return;
        }
        let grid_hash = crate::world::region_impostors::grid_hash(&world.grid_name);
        let now = Instant::now();
        let due = world
            .regions
            .keys()
            .filter(|h| self.last_bake.get(*h).is_none_or(|at| now.duration_since(*at) >= BAKE_INTERVAL))
            .filter(|h| world.impostor_bake_ready(**h))
            .copied()
            .next();
        // The first bake of a region waits for its textures, and every bake
        // waits until the region's own maps are decoded: a face whose map is
        // not decoded yet bakes solid, and busy regions are exactly the ones
        // whose maps are still streaming. Waiting stops eventually so a map
        // that never arrives (a 403, a lost asset) cannot hold the region
        // back for ever. Skipping leaves the region due, and the
        // dropped-region load below still runs.
        let mut skip = due.is_some_and(|handle| wait_for_textures(!self.last_bake.contains_key(&handle), textures_idle));
        if !skip && let Some(handle) = due {
            let (ready, total) = world.impostor_textures_ready(handle, textures_ready);
            if total > 0 && ready * 10 < total * 9 {
                let waits = self.texture_waits.entry(handle).or_insert(0);
                if *waits < TEXTURE_WAIT_LIMIT {
                    *waits += 1;
                    skip = true;
                }
            } else {
                self.texture_waits.remove(&handle);
            }
        }
        if let Some(handle) = due
            && !skip
        {
            // Detail follows distance: the sweep reaches regions the agent
            // may never walk to, and they bake coarse.
            let params = world
                .regions
                .get(&handle)
                .and_then(|r| {
                    let offset = world.region_offset(handle)?;
                    let center = offset + Vec3::new(r.heightmap.size_x as f32 / 2.0, r.heightmap.size_y as f32 / 2.0, 0.0);
                    Some((center - world.agent.position).length())
                })
                .map_or(BakeParams::default(), crate::world::region_impostors::lod_params);
            if let Some(req) = world.impostor_bake_request(
                handle,
                params.ground_band,
                textures,
                self.mesh_lod as usize,
                params.max_mesh_snapshots,
                self.cull_interiors,
                false,
            ) {
                // Detached: the worker seals the file on its own; the next
                // sync draws it once the region drops.
                let _bake = crate::world::region_impostors::spawn_bake_and_save(store.clone(), req, params);
            }
            self.last_bake.insert(handle, now);
        }
        for (&handle, dropped) in &world.dropped_regions {
            if self.gpu.contains_key(&handle) {
                continue;
            }
            if self.skipped.get(&handle).is_some_and(|at| now.duration_since(*at) < RETRY_INTERVAL) {
                continue;
            }
            let Some(offset) = world.region_offset(handle) else { continue };
            let key = crate::world::region_impostors::cache_key(dropped.region_id, handle, grid_hash);
            let Some(loaded) = crate::world::region_impostors::load(&store, key) else {
                // Rate-limited by the retry below: a drop with no file yet
                // means the bake has not landed (or was swept away).
                log::warn!("region impostor: no baked file for dropped region {handle:#x}");
                self.skipped.insert(handle, now);
                continue;
            };
            // A file from another id, handle, grid or size is not this
            // region: never draw a neighbour in the wrong place.
            if !loaded.is_for(dropped.region_id, handle, grid_hash, dropped.size) {
                log::warn!("region impostor: cached region {handle:#x} is not the dropped one");
                self.skipped.insert(handle, now);
                continue;
            }
            let Some(mesh) = decode_mesh(&loaded.payload) else {
                log::warn!("region impostor: baked file of region {handle:#x} does not decode");
                self.skipped.insert(handle, now);
                continue;
            };
            match Self::upload(renderer, handle, &mesh, offset, false) {
                Some(impostor) => {
                    let age = loaded.age_at(SystemTime::now()).map(|d| d.as_secs()).unwrap_or(u64::MAX);
                    log::info!("region impostor: showing {handle:#x} ({} triangles, {age} s old)", loaded.triangles);
                    self.gpu.insert(handle, impostor);
                }
                None => {
                    log::warn!("region impostor: cannot upload the baked mesh of region {handle:#x}");
                    self.skipped.insert(handle, now);
                }
            }
        }
        // After a relog nothing has dropped: the regions around the agent are
        // either streaming (they draw themselves) or beyond the draw distance
        // with a bake from an earlier session. The store is what shows those,
        // so it is listed on a timer and the nearest bake in range loaded,
        // one at a time: the files are there, and they used to be ignored
        // until the region dropped in this session.
        if self
            .cached_listed_at
            .is_none_or(|at| now.duration_since(at) >= CACHED_LIST_INTERVAL)
        {
            self.cached = crate::world::region_impostors::list(&store);
            self.cached_listed_at = Some(now);
            self.cached_failed.retain(|_, at| now.duration_since(*at) < RETRY_INTERVAL);
        }
        if self
            .cached_loaded_at
            .is_none_or(|at| now.duration_since(at) >= CACHED_LOAD_INTERVAL)
        {
            let mut nearest: Option<(f32, RegionHandle, Uuid, (u32, u32))> = None;
            for entry in &self.cached {
                let handle = entry.handle;
                if entry.grid_hash != grid_hash
                    || self.gpu.contains_key(&handle)
                    || world.regions.contains_key(&handle)
                    || world.dropped_regions.contains_key(&handle)
                    || self
                        .cached_failed
                        .get(&handle)
                        .is_some_and(|at| now.duration_since(*at) < RETRY_INTERVAL)
                {
                    continue;
                }
                let Some(offset) = world.region_offset(handle) else { continue };
                let middle = offset + Vec3::new(entry.size.0 as f32 / 2.0, entry.size.1 as f32 / 2.0, 0.0);
                let radius = (entry.size.0.max(entry.size.1) as f32) * std::f32::consts::SQRT_2 * 0.5;
                if !in_range(middle, eye, radius, self.range) {
                    continue;
                }
                let away = (middle - eye).length();
                if nearest.is_none_or(|(best, ..)| away < best) {
                    nearest = Some((away, handle, entry.region_id, entry.size));
                }
            }
            if let Some((_, handle, region_id, size)) = nearest {
                self.cached_loaded_at = Some(now);
                let key = crate::world::region_impostors::cache_key(region_id, handle, grid_hash);
                let loaded =
                    crate::world::region_impostors::load(&store, key).filter(|loaded| loaded.is_for(region_id, handle, grid_hash, size));
                let offset = world.region_offset(handle);
                match (loaded.and_then(|loaded| decode_mesh(&loaded.payload).map(|m| (loaded, m))), offset) {
                    (Some((loaded, mesh)), Some(offset)) => match Self::upload(renderer, handle, &mesh, offset, true) {
                        Some(impostor) => {
                            log::info!(
                                "region impostor: showing the cached bake of {handle:#x} ({} triangles)",
                                loaded.triangles
                            );
                            self.gpu.insert(handle, impostor);
                        }
                        None => {
                            self.cached_failed.insert(handle, now);
                        }
                    },
                    _ => {
                        self.cached_failed.insert(handle, now);
                    }
                }
            }
        }
    }

    /// The impostors in view, after the terrain: into the caller's mask
    /// list, so the record's alpha test applies. Nothing else takes them
    /// (no shadow, reflection, probe or pick list).
    ///
    /// Their distance has nothing to do with the draw distance: a region's
    /// impostor is what shows it once that distance no longer streams it, so
    /// the cache is the bound, out to the debug range (the sweep reaches a kilometre,
    /// and the far plane is infinite).
    pub fn append_visible(&self, view: &CullView, eye: Vec3, out: &mut Vec<DrawCmd>) {
        for impostor in self.gpu.values().chain(self.preview.as_ref()) {
            let Some(offset) = impostor.offset else { continue };
            let center = impostor.center + offset;
            if !in_range(center, eye, impostor.radius, self.range) {
                continue;
            }
            if !view.sphere_visible(center, impostor.radius) {
                continue;
            }
            out.push(
                DrawCmd {
                    index_count: impostor.alloc.index_count,
                    first_index: impostor.alloc.index_offset,
                    base_vertex: impostor.alloc.vertex_offset as i32,
                    record: impostor.record,
                    bounds: [0.0; 4],
                }
                .with_bounds(center, impostor.radius),
            );
        }
    }

    pub fn clear(&mut self, renderer: &mut Renderer) {
        for (_, impostor) in self.gpu.drain() {
            Self::free_gpu(renderer, impostor);
        }
        self.last_bake.clear();
        self.skipped.clear();
        self.cached.clear();
        self.cached_listed_at = None;
        self.cached_failed.clear();
        self.clear_preview(renderer);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn arrival_waits_for_visibility_and_respects_disabled_effects() {
        use super::{Arrival, arrival_value};
        use aurora_render::rez_mode;
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut phase = Arrival::Pending;
        assert_eq!(arrival_value(&mut phase, true, false, now, 10, 4.0, 10.0), [0; 4]);
        let grid = arrival_value(&mut phase, true, true, now, 10, 4.0, 10.0);
        assert_eq!(grid[1] & 0xff, rez_mode::HOLOGRAM);
        let sweep = arrival_value(&mut phase, true, true, now + Duration::from_millis(300), 310, 4.0, 10.0);
        assert_eq!(sweep[1] & 0xff, rez_mode::SWEEP);
        assert_eq!(
            arrival_value(&mut phase, true, true, now + Duration::from_secs(2), 2010, 4.0, 10.0),
            [0; 4]
        );
        let mut disabled = Arrival::Pending;
        assert_eq!(arrival_value(&mut disabled, false, true, now, 10, 4.0, 10.0), [0; 4]);
        assert_eq!(arrival_value(&mut disabled, true, true, now, 10, 4.0, 10.0), [0; 4]);
    }
    use super::*;

    #[test]
    fn the_preview_floats_east_of_the_agent() {
        let agent = Vec3::new(100.0, -50.0, 21.0);
        assert_eq!(preview_site(agent), agent + Vec3::new(PREVIEW_GAP_M, 0.0, 0.0));
    }

    /// An impostor stands out past the draw distance: its range is the
    /// cache's own, a kilometre and a half.
    #[test]
    fn impostor_records_are_alpha_tested_but_not_blended() {
        let record = make_record(7, Vec3::ZERO, PREVIEW_HANDLE);
        assert_ne!(record.flags[0] & flags::ALPHA_MASK, 0, "cutout foliage draws its holes");
        assert_eq!(record.flags[0] & flags::ALPHA_BLEND, 0, "still opaque blending");
        assert_eq!(record.params[3], MASK_CUTOFF, "LL's no-material mask cutoff");
    }

    /// A bake has no LL material, and a record that claims one (`LEGACY_MAT`)
    /// makes the shader read the default white specular colour with a white
    /// specular map, adding a broad highlight over the baked texture: every
    /// face washed out to near white, whatever the atlas held.
    #[test]
    fn an_impostor_is_not_a_legacy_material() {
        let record = make_record(7, Vec3::ZERO, PREVIEW_HANDLE);
        assert_eq!(record.flags[0] & flags::LEGACY_MAT, 0, "no material, no material path");
        assert_eq!(record.spec_color, [1.0, 1.0, 1.0, 0.0], "the default it must not read");
        assert_eq!(record.legacy[2], 0.0, "no glossiness");
    }

    #[test]
    fn an_impostor_is_drawn_past_the_draw_distance() {
        let eye = Vec3::ZERO;
        assert!(in_range(Vec3::new(900.0, 0.0, 0.0), eye, 128.0, DEFAULT_RANGE_M));
        assert!(in_range(Vec3::new(1500.0, 0.0, 0.0), eye, 128.0, DEFAULT_RANGE_M));
        assert!(!in_range(Vec3::new(1700.0, 0.0, 0.0), eye, 128.0, DEFAULT_RANGE_M));
        assert!(in_range(Vec3::new(1700.0, 0.0, 0.0), eye, 128.0, MAX_RANGE_M));
        assert!(!in_range(Vec3::new(1500.0, 0.0, 0.0), eye, 128.0, MIN_RANGE_M));
    }

    #[test]
    fn the_range_starts_at_release_and_clamps() {
        let mut impostors = RegionImpostors::default();
        assert_eq!(impostors.range, DEFAULT_RANGE_M);
        impostors.set_range(100.0);
        assert_eq!(impostors.range, MIN_RANGE_M);
        impostors.set_range(30_000.0);
        assert_eq!(impostors.range, MAX_RANGE_M);
        impostors.set_range(512.0);
        assert_eq!(impostors.range, 512.0);
    }

    /// A reconnected region must not keep its bake on the GPU: the handshake
    /// puts it back in `regions` while the impostor is still uploaded, and
    /// the stale sweep used to free only handles in neither map, so the old
    /// bake drew over the streaming region.
    #[test]
    fn a_live_region_evicts_its_impostor_while_a_dropped_one_keeps_it() {
        assert!(should_evict_gpu(true, false), "reconnected region frees its bake");
        assert!(should_evict_gpu(true, true), "live wins while both maps hold it");
        assert!(!should_evict_gpu(false, true), "a dropped region keeps its bake");
        assert!(should_evict_gpu(false, false), "a forgotten region frees its bake");
    }

    /// A bake loaded from the store alone (a fresh login, nothing dropped
    /// yet) is in neither map; the old sweep freed it on the next sync, which
    /// is why the files were there and nothing was drawn. It stays while the
    /// cache's range holds it, with slack at the edge.
    #[test]
    fn a_cached_impostor_stays_in_range_and_goes_out_of_it() {
        let eye = Vec3::ZERO;
        let radius = 181.0; // a 256 m region's half-diagonal
        assert!(!cached_expired(Vec3::new(1200.0, 0.0, 0.0), eye, radius, 1536.0));
        // just past the range: still held by the slack
        assert!(!cached_expired(Vec3::new(1700.0, 0.0, 0.0), eye, radius, 1536.0));
        // well past it: let go
        assert!(cached_expired(Vec3::new(2100.0, 0.0, 0.0), eye, radius, 1536.0));
        // the slack follows the knob
        assert!(cached_expired(Vec3::new(600.0, 0.0, 0.0), eye, radius, 256.0));
    }

    #[test]
    fn only_the_first_bake_waits_for_textures() {
        assert!(wait_for_textures(true, false), "cold first bake waits");
        assert!(!wait_for_textures(true, true), "quiet cache bakes at once");
        assert!(!wait_for_textures(false, false), "refreshes heal anyway");
        assert!(!wait_for_textures(false, true), "a quiet refresh bakes");
    }
    use crate::world::region_impostors::{BakeBox, BakedMesh, BakedVert, encode_mesh};

    fn sample_mesh() -> BakedMesh {
        BakedMesh {
            verts: vec![
                BakedVert {
                    pos: [0.0, 0.0, 21.0],
                    normal: [0.0, 0.0, 1.0],
                    color: [255, 0, 0, 255],
                    uv: [0.0, 0.0],
                },
                BakedVert {
                    pos: [4.0, 0.0, 21.0],
                    normal: [0.0, 0.0, 1.0],
                    color: [0, 255, 0, 255],
                    uv: [0.0, 0.0],
                },
                BakedVert {
                    pos: [0.0, 4.0, 22.0],
                    normal: [0.0, 0.0, 1.0],
                    color: [0, 0, 255, 255],
                    uv: [0.0, 0.0],
                },
            ],
            indices: vec![0, 1, 2],
            atlas: None,
        }
    }

    #[test]
    fn conversion_keeps_every_vertex_and_its_texel() {
        let mesh = sample_mesh();
        let (vertices, indices) = convert_mesh(&mesh, 2).expect("a small mesh converts");
        assert_eq!(vertices.len(), 3);
        assert_eq!(indices, vec![0, 1, 2]);
        assert_eq!(vertices[0].pos, [0.0, 0.0, 21.0]);
        // vertex 1 is the second texel of the first row (V pre-flipped for
        // the legacy diffuse path)
        assert_eq!(vertices[1].uv, [0.75, 0.75]);
        let (side, rgba) = color_texture(&mesh).expect("colours become a texture");
        assert_eq!(side, 2);
        assert_eq!(rgba.len(), 2 * 2 * 4);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);
    }

    #[test]
    fn bake_pixels_resolves_local_images() {
        let mut textures = crate::scene::textures::TextureStreamer::new(std::path::PathBuf::new());
        let id = uuid::Uuid::new_v4();
        assert_eq!(bake_pixels(&textures, &id), None);
        let image = std::sync::Arc::new(aurora_render::preview::Image {
            size: [2, 2],
            rgba: vec![7u8; 16].into(),
        });
        textures.set_local_pixels(id, image);
        let got = bake_pixels(&textures, &id).expect("local pixels");
        assert_eq!(got.size, [2, 2]);
        assert_eq!(got.rgba, vec![7u8; 16]);
    }

    #[test]
    fn textured_conversion_keeps_payload_uvs_pre_flipped() {
        let mut mesh = sample_mesh();
        mesh.verts[0].uv = [0.0, 0.0];
        mesh.verts[1].uv = [0.5, 0.0];
        mesh.verts[2].uv = [0.5, 0.5];
        mesh.atlas = Some(crate::world::region_impostors::BakedAtlas {
            side: 4,
            rgba: vec![0u8; 4 * 4 * 4],
        });
        let (vertices, indices) = convert_mesh_textured(&mesh).expect("a textured mesh converts");
        assert_eq!(indices, vec![0, 1, 2]);
        // V pre-flipped like the colour path (the shader flips it back).
        assert_eq!(vertices[0].uv, [0.0, 1.0]);
        assert_eq!(vertices[1].uv, [0.5, 1.0]);
        assert_eq!(vertices[2].uv, [0.5, 0.5]);
    }

    #[test]
    fn nothing_to_draw_or_too_big_converts_to_nothing() {
        assert!(convert_mesh(&BakedMesh::default(), 1).is_none());
        assert_eq!(color_texture(&BakedMesh::default()), None);
        assert_eq!(mesh_bounds(&BakedMesh::default()), None);
        let mut huge = sample_mesh();
        huge.verts = vec![huge.verts[0]; u16::MAX as usize + 1];
        huge.indices = vec![0, 1, 2];
        assert!(convert_mesh(&huge, 256).is_none(), "past the 16-bit indices");
        let (side, _) = color_texture(&huge).expect("65536 texels fit exactly");
        assert_eq!(side, 256);
        let mut vast = sample_mesh();
        vast.verts = vec![vast.verts[0]; (MAX_TEXTURE_SIDE * MAX_TEXTURE_SIDE + 1) as usize];
        vast.indices = vec![0, 1, 2];
        assert_eq!(color_texture(&vast), None, "past the texture cap");
    }

    #[test]
    fn the_payload_decodes_into_a_drawable_mesh() {
        let req = crate::world::region_impostors::BakeRequest {
            region_id: uuid::Uuid::new_v4(),
            handle: 0x0100_0000_0002_0000,
            grid_hash: crate::world::region_impostors::grid_hash("demo"),
            size: (16, 16),
            heights: vec![21.0; 256],
            comp_start: [10.0; 4],
            comp_range: [60.0; 4],
            origin: (256000.0, 256000.0),
            water_height: 20.0,
            boxes: vec![BakeBox {
                position: [8.0, 8.0, 22.0],
                rotation: glam::Quat::IDENTITY.to_array(),
                scale: [2.0, 2.0, 2.0],
                colors: [[1.0, 0.0, 0.0, 1.0]; 6],
                textures: [None; 6],
                uvs: [crate::world::region_impostors::FaceUv::default(); 6],
                container: false,
            }],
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
        let (region, _) = crate::world::region_impostors::bake(&req, BakeParams::default()).expect("a bake");
        let mesh = decode_mesh(&region.payload).expect("the payload decodes");
        let (vertices, indices) = convert_mesh(&mesh, texture_side(mesh.verts.len())).expect("it converts");
        assert_eq!(vertices.len(), mesh.verts.len());
        assert_eq!(indices.len(), mesh.indices.len());
        let (center, radius) = mesh_bounds(&mesh).expect("it has bounds");
        assert!(center.is_finite() && radius > 0.0);
        for v in &mesh.verts {
            assert!((Vec3::from_array(v.pos) - center).length() <= radius + 1e-3);
        }
        // The atlas rides as BC7, so re-encoding a decoded bake is not byte
        // identical; it must still decode to the same geometry.
        let again = decode_mesh(&encode_mesh(&mesh)).expect("re-encodes");
        assert_eq!(again.indices, mesh.indices, "same triangles");
        assert_eq!(again.verts.len(), mesh.verts.len(), "same vertices");
        assert_eq!(
            again.atlas.as_ref().map(|a| a.side),
            mesh.atlas.as_ref().map(|a| a.side),
            "same atlas side"
        );
    }

    #[test]
    fn mip_levels_reach_one_texel() {
        assert_eq!(mip_levels(1), 1);
        assert_eq!(mip_levels(2), 2);
        assert_eq!(mip_levels(128), 8);
    }
}
