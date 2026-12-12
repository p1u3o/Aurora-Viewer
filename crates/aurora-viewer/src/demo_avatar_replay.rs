//! AURORA_DEMO_AVATAR_REPLAY=<folder>: replay an exported outfit offline.
//!
//! The folder is the human's Aurora DAE export (body, head, tank,
//! jacket, joggers, shoes, rings + their PNG textures). The exports
//! carry static, already-posed geometry with no skin weights, so this
//! scenario synthesizes rigid skin (each vertex bound to its nearest
//! skeleton joint) and wears the result on the demo avatar, one prim
//! per exported prim. It exists to reproduce grid garment
//! poke-through (body through the trousers legs, through the tank)
//! without a grid connection: with `AURORA_GARMENT_DEBUG=1` the
//! garment verdict logs show the same stack the grid build computes.
//!
//! The exporter's files repeat the same Collada id per prim
//! (`unified-map0`), which the strict importer rejects, so the
//! loader renames each geometry's copy before parsing and lets
//! Aurora's own importer place the prims. The files carry no
//! texture references; garments wear flat colours (the body and
//! head their named bakes, split by height). The poke-through this
//! scenario reproduces is geometry, not texturing.
//!
//! The folder defaults to `.scratch/avatar-export` (the worktree's
//! ignored scratch) when the variable is `1` or empty. Syntheses are
//! rigid and nearest-joint, so poses near the bind pose replay
//! faithfully and extreme poses drift; the bind-pose measurements the
//! garment verdicts use are exact either way.
//!
//! A glTF export (`<name>.glb`) of the same garment wins over OBJ and
//! DAE: it carries the mesh's real skin (joint names and weights), so
//! the replay remaps those joints by name onto the demo rig and plays
//! the garment's own weights instead of synthesizing rigid ones. The
//! file is in bind space (skinned prims are placed by their joints),
//! so it needs no alignment shift.

use super::*;
use crate::scene::avatar::AvatarLibrary;
use aurora_assets::import_mesh::{self, Model, Skin, encode};
use glam::Mat4;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The exported files, innermost first (the order only matters for
/// the log; detection judges the geometry itself).
const FILES: [&str; 7] = ["body", "head", "tank", "jacket", "joggers", "shoes", "rings"];
/// First local id of the worn copies.
const LOCAL_BASE: u32 = 9200;
/// Mesh asset ids are made up in this range (demo assets belong to no
/// one, so their ids may be shown).
const MESH_BASE: u128 = 0xD0D0_E000_0000_0000_0000_0000_0000_0000;
/// Named (non-UUID) textures get deterministic ids in this range.
const TEX_BASE: u128 = 0xD0D0_B000_0000_0000_0000_0000_0000_0000;

pub fn enabled() -> bool {
    std::env::var_os("AURORA_DEMO_AVATAR_REPLAY").is_some()
}

fn folder() -> PathBuf {
    match std::env::var("AURORA_DEMO_AVATAR_REPLAY") {
        Ok(v) if !v.is_empty() && v != "1" => PathBuf::from(v),
        _ => PathBuf::from(".scratch/avatar-export"),
    }
}

/// FNV-1a hash of a texture's file name stem, for a stable made-up id.
fn synthetic_uuid(stem: &str) -> Uuid {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in stem.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Uuid::from_u128(TEX_BASE | u128::from(hash))
}

/// Every PNG of the folder in the texture cache, by file name and by
/// stem. UUID-named files keep their id (the DAE materials reference
/// them); named bakes get a synthetic one.
fn install_textures(dir: &Path) -> HashMap<String, Uuid> {
    let mut by_name: HashMap<String, Uuid> = HashMap::new();
    let cache = crate::settings::asset_cache_dir().join("tex");
    if let Err(e) = std::fs::create_dir_all(&cache) {
        log::warn!("demo avatar replay: texture cache: {e}");
        return by_name;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return by_name;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("png") {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_owned();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_owned();
        let id = Uuid::parse_str(&stem).unwrap_or_else(|_| synthetic_uuid(&stem));
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let installed: Result<(), String> = (|| {
            let img = aurora_assets::import_texture::decode(&bytes).map_err(|e| e.to_string())?;
            let encoded = aurora_assets::j2k::encode_texture_j2k(img.width, img.height, img.components, &img.data, true)
                .map_err(|e| e.to_string())?;
            crate::cache::write(cache.join(format!("{id}.j2c")), &encoded).map_err(|e| e.to_string())
        })();
        match installed {
            Ok(()) => {
                by_name.insert(name, id);
                by_name.insert(stem, id);
            }
            Err(e) => log::warn!("demo avatar replay: texture {name}: {e}"),
        }
    }
    by_name
}

/// What a garment looks like in the replay: the body and head wear
/// their named bakes (the body split by height), the rest flat
/// colours that keep the layers apart on screen.
fn garment_look(name: &str, model: &Model, textures: &HashMap<String, Uuid>) -> (Option<Uuid>, [f32; 4]) {
    match name {
        "body" => {
            let mut sum = 0.0f32;
            let mut n = 0u32;
            for v in model.faces.iter().flat_map(|f| &f.vertices) {
                sum += v.position[2];
                n += 1;
            }
            let bake = if n > 0 && sum / n as f32 > 0.1 {
                "upper body.png"
            } else {
                "lower body.png"
            };
            (textures.get(bake).copied(), [1.0, 1.0, 1.0, 1.0])
        }
        "head" => (textures.get("head.png").copied(), [1.0, 1.0, 1.0, 1.0]),
        "tank" => (None, [0.15, 0.6, 0.25, 1.0]),
        "jacket" => (None, [0.12, 0.2, 0.75, 1.0]),
        "joggers" => (None, [0.45, 0.32, 0.18, 1.0]),
        "shoes" => (None, [0.15, 0.1, 0.12, 1.0]),
        "rings" => (None, [0.95, 0.75, 0.25, 1.0]),
        _ => (None, [1.0, 1.0, 1.0, 1.0]),
    }
}

/// Rigid skin for a model without weights: every vertex bound to its
/// nearest skeleton joint origin (anchors excluded: they are not
/// skeleton joints and their rest positions are meaningless here).
fn synthesize_skin(lib: &AvatarLibrary, model: &mut Model) {
    let rig = &lib.rig;
    let joints: Vec<usize> = (0..rig.default_world_inv.len().min(256))
        .filter(|&j| {
            let p = rig.default_world_inv[j].inverse().w_axis.truncate();
            p.is_finite() && p.length() < 10.0
        })
        .collect();
    if joints.is_empty() {
        return;
    }
    let mut used: Vec<usize> = Vec::new();
    let mut slot: HashMap<usize, u16> = HashMap::new();
    for face in &mut model.faces {
        for vertex in &mut face.vertices {
            let p = Vec3::from_array(vertex.position);
            let mut best = joints[0];
            let mut best_d = f32::MAX;
            for &j in &joints {
                let jp = rig.default_world_inv[j].inverse().w_axis.truncate();
                let d = p.distance_squared(jp);
                if d < best_d {
                    best_d = d;
                    best = j;
                }
            }
            let at = *slot.entry(best).or_insert_with(|| {
                used.push(best);
                (used.len() - 1) as u16
            });
            vertex.joints = [at, 0, 0, 0];
            vertex.weights = [1.0, 0.0, 0.0, 0.0];
        }
    }
    model.skin = Some(Skin {
        names: used.iter().map(|&j| rig.canonical_names[j].clone()).collect(),
        inverse_bind: used.iter().map(|&j| rig.default_world_inv[j]).collect(),
        alternate_bind: Vec::new(),
        bind_shape: Mat4::IDENTITY,
        pelvis_offset: 0.0,
    });
}

/// A file's own skin (a glTF export's real weights) remapped onto the
/// demo rig by joint name, with the rig's inverse binds — the same
/// convention as [`synthesize_skin`], so `normalize` treats both alike.
/// A joint name the rig has not keeps its nearest rig joint by bind
/// position.
fn remap_skin_to_rig(lib: &AvatarLibrary, model: &mut Model) {
    let rig = &lib.rig;
    let Some(skin) = model.skin.clone() else { return };
    let joint_pos = |inv: &Mat4| inv.inverse().w_axis.truncate();
    let rig_pos: Vec<Option<Vec3>> = (0..rig.default_world_inv.len().min(256))
        .map(|j| {
            let p = joint_pos(&rig.default_world_inv[j]);
            (p.is_finite() && p.length() < 10.0).then_some(p)
        })
        .collect();
    let by_name: HashMap<&str, usize> = rig
        .canonical_names
        .iter()
        .enumerate()
        .filter_map(|(j, n)| rig_pos.get(j).copied().flatten().map(|_| (n.as_str(), j)))
        .collect();
    let file_joint = |index: usize| -> usize {
        let name = skin.names.get(index).map(String::as_str).unwrap_or("");
        if let Some(&j) = by_name.get(name) {
            return j;
        }
        let p = skin.inverse_bind.get(index).map(&joint_pos).unwrap_or(Vec3::ZERO);
        let mut best = 0usize;
        let mut best_d = f32::MAX;
        for (j, rp) in rig_pos.iter().enumerate() {
            if let Some(rp) = rp {
                let d = p.distance_squared(*rp);
                if d < best_d {
                    best_d = d;
                    best = j;
                }
            }
        }
        best
    };
    let mut used: Vec<usize> = Vec::new();
    let mut slot: HashMap<usize, u16> = HashMap::new();
    let mut remap = vec![0usize; skin.names.len().max(1)];
    for (i, _) in skin.names.iter().enumerate() {
        remap[i] = file_joint(i);
    }
    for face in &mut model.faces {
        for vertex in &mut face.vertices {
            for k in 0..4 {
                if vertex.weights[k] > 0.0 {
                    let src = vertex.joints[k] as usize;
                    let rig_joint = remap.get(src).copied().unwrap_or(0);
                    let at = *slot.entry(rig_joint).or_insert_with(|| {
                        used.push(rig_joint);
                        (used.len() - 1) as u16
                    });
                    vertex.joints[k] = at;
                }
            }
            if vertex.weights.iter().sum::<f32>() <= 0.0 {
                vertex.joints = [0, 0, 0, 0];
                vertex.weights = [1.0, 0.0, 0.0, 0.0];
                let at = *slot.entry(0).or_insert_with(|| {
                    used.push(0);
                    (used.len() - 1) as u16
                });
                vertex.joints[0] = at;
            }
        }
    }
    if used.is_empty() {
        used.push(0);
    }
    model.skin = Some(Skin {
        names: used.iter().map(|&j| rig.canonical_names[j].clone()).collect(),
        inverse_bind: used.iter().map(|&j| rig.default_world_inv[j]).collect(),
        alternate_bind: Vec::new(),
        bind_shape: Mat4::IDENTITY,
        pelvis_offset: skin.pelvis_offset,
    });
}

/// One exported model as a worn prim: its mesh in the scene cache and
/// the copy that wears it. `parent` is the wearer for a linkset root
/// and the previous prim afterwards.
#[allow(clippy::too_many_arguments)]
fn worn_prim(
    scene: &mut crate::scene::Scene,
    local: u32,
    mesh_id: Uuid,
    mut model: Model,
    lib: &AvatarLibrary,
    texture: Option<Uuid>,
    color: [f32; 4],
    parent: u32,
    root: bool,
) -> Result<ObjectUpdate, aurora_assets::AssetError> {
    // the file's own weights when it carries them (a glTF export),
    // rigid synthesized ones otherwise
    if model.skin.is_some() {
        remap_skin_to_rig(lib, &mut model);
    } else {
        synthesize_skin(lib, &mut model);
    }
    model.normalize()?;
    let size = model.size;
    let mut entry = (*te([0.0, 0.0, 0.0, 0.0], 0, false, 0.0)).clone();
    for face in entry.faces.iter_mut() {
        face.color = color;
        if let Some(tex) = texture {
            face.texture = tex;
        }
    }
    let data = encode::asset(
        &[None, None, None, Some(model)],
        None,
        &import_mesh::process::Physics::default(),
        encode::Options {
            skin: true,
            ..Default::default()
        },
    )?;
    let header = aurora_assets::parse_mesh_header(&data)?;
    let skin = header
        .skin
        .and_then(|range| aurora_assets::mesh::section_bytes(&data, range))
        .map(aurora_assets::decode_skin)
        .transpose()?
        .map(Arc::new);
    scene.meshes.insert_local(mesh_id, Arc::new(data), header, skin);
    let sculpt = SculptParams {
        texture: mesh_id,
        sculpt_type: LL_SCULPT_TYPE_MESH,
    };
    let mut o = prim(
        local,
        Vec3::ZERO,
        Quat::IDENTITY,
        size,
        aurora_prim::VolumeParams {
            sculpt: Some(sculpt),
            ..Default::default()
        },
        Arc::new(entry),
        ExtraParams {
            sculpt: Some(sculpt),
            ..Default::default()
        },
        "",
    );
    o.parent_id = parent;
    if root {
        o.state = 0x10; // chest, as in demo_garment_poke
    }
    Ok(o)
}
/// The exporter's one UV map name repeats in every geometry
/// (`unified-map0`, "Single UV map" for tools that join prims
/// afterwards); the importer rejects duplicate ids, so each
/// geometry past the first gets its copy renamed, references
/// included. Nothing else in the file changes.
fn dedupe_map0(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut k = 0usize;
    loop {
        let Some(at) = rest.find("<geometry id=\"") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        let block = &rest[at..];
        let Some(end) = block.find("</geometry>") else {
            out.push_str(block);
            break;
        };
        let (blk, after) = block.split_at(end + "</geometry>".len());
        if k == 0 {
            out.push_str(blk);
        } else {
            out.push_str(
                &blk.replace("id=\"unified-map0-array\"", &format!("id=\"unified-map0-array-{k}\""))
                    .replace("id=\"unified-map0\"", &format!("id=\"unified-map0-{k}\""))
                    .replace("#unified-map0-array\"", &format!("#unified-map0-array-{k}\""))
                    .replace("#unified-map0\"", &format!("#unified-map0-{k}\"")),
            );
        }
        k += 1;
        rest = after;
    }
    out
}

/// The exporter writes placeholder geometries with no faces
/// (empty prims), which the importer refuses outright, and a node
/// instancing each. Drop both so the rest parses.
fn strip_empty_prims(text: &str) -> String {
    let mut empty: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("<geometry id=\"") {
        let block = &rest[at..];
        let Some(end) = block.find("</geometry>") else { break };
        let blk = &block[..end];
        if !blk.contains("<polylist")
            && let Some(id) = blk.split('"').nth(1)
        {
            empty.push(id.to_owned());
        }
        rest = &block[end + "</geometry>".len()..];
    }
    let mut out = text.to_owned();
    for id in &empty {
        if let Some(at) = out.find(&format!("<geometry id=\"{id}\""))
            && let Some(end) = out[at..].find("</geometry>")
        {
            out.replace_range(at..at + end + "</geometry>".len(), "");
        }
        if let Some(at) = out.find(&format!("url=\"#{id}\"")) {
            let start = out[..at].rfind("<node ").unwrap_or(at);
            if let Some(end) = out[start..].find("</node>") {
                out.replace_range(start..start + end + "</node>".len(), "");
            }
        }
    }
    out
}

/// One prim of an OBJ export: the exporter bakes each prim's
/// transform into its positions and writes them Y-up
/// (`(x, z, -y)`; inverted here). Faces are `f v/vt/vn` with
/// file-global indices; vertices dedupe per face group.
fn parse_obj(text: &str) -> Vec<Model> {
    use aurora_assets::import_mesh::{Face, Vertex};
    let invert = |v: [f32; 3]| Vec3::new(v[0], -v[2], v[1]);
    let mut models: Vec<Model> = Vec::new();
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    // Global index bases of the prim being read.
    let mut base = (0usize, 0usize, 0usize);
    let mut prim_positions: Vec<[f32; 3]> = Vec::new();
    let mut prim_normals: Vec<[f32; 3]> = Vec::new();
    let mut prim_uvs: Vec<[f32; 2]> = Vec::new();
    let mut groups: Vec<(Vec<u32>, Vec<Vertex>)> = Vec::new();
    let mut group_key: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut group: Option<usize> = None;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("o") => {
                if group.is_some() || !prim_positions.is_empty() {
                    models.push(Model {
                        name: "replay prim".into(),
                        submodel: 0,
                        faces: groups
                            .drain(..)
                            .filter(|(indices, _)| !indices.is_empty())
                            .map(|(indices, vertices)| Face {
                                vertices,
                                indices,
                                material: 0,
                            })
                            .collect(),
                        skin: None,
                        center: Vec3::ZERO,
                        size: Vec3::ONE,
                    });
                }
                base = (positions.len(), normals.len(), uvs.len());
                prim_positions.clear();
                prim_normals.clear();
                prim_uvs.clear();
                group_key.clear();
                group = None;
            }
            Some("v") => {
                let v: Option<[f32; 3]> = fields.next().zip(fields.next()).and_then(|(a, b)| {
                    fields.next().and_then(|c| {
                        let (a, b, c) = (a.parse().ok()?, b.parse().ok()?, c.parse().ok()?);
                        Some([a, b, c])
                    })
                });
                if let Some(v) = v {
                    positions.push(v);
                    prim_positions.push(v);
                }
            }
            Some("vn") => {
                let v: Option<[f32; 3]> = fields.next().zip(fields.next()).and_then(|(a, b)| {
                    fields.next().and_then(|c| {
                        let (a, b, c) = (a.parse().ok()?, b.parse().ok()?, c.parse().ok()?);
                        Some([a, b, c])
                    })
                });
                if let Some(v) = v {
                    normals.push(v);
                    prim_normals.push(v);
                }
            }
            Some("vt") => {
                if let (Some(a), Some(b)) = (fields.next(), fields.next())
                    && let (Ok(a), Ok(b)) = (a.parse(), b.parse())
                {
                    uvs.push([a, b]);
                    prim_uvs.push([a, b]);
                }
            }
            Some("usemtl") => {
                groups.push((Vec::new(), Vec::new()));
                group_key.clear();
                group = Some(groups.len() - 1);
            }
            Some("f") => {
                let Some(g) = group else { continue };
                let corners: Vec<&str> = fields.collect();
                if corners.len() < 3 {
                    continue;
                }
                let mut tri: Vec<u32> = Vec::with_capacity(3);
                let mut ok = true;
                for corner in &corners[..3] {
                    let parts: Vec<&str> = corner.split('/').collect();
                    let parse_at = |s: Option<&&str>, b: usize| -> Option<i64> {
                        let idx: i64 = s?.parse().ok()?;
                        idx.checked_sub(1).map(|i| i - b as i64)
                    };
                    let (Some(v), n, t) = (
                        parse_at(parts.first(), base.0),
                        parse_at(parts.get(1), base.1),
                        parse_at(parts.get(2), base.2),
                    ) else {
                        ok = false;
                        break;
                    };
                    let key = (v, t.unwrap_or(v), n.unwrap_or(v));
                    if let Some(&slot) = group_key.get(&key) {
                        tri.push(slot);
                        continue;
                    }
                    let Some(&p) = prim_positions.get(v as usize) else {
                        ok = false;
                        break;
                    };
                    let nrm = prim_normals
                        .get(key.2 as usize)
                        .map(|n| invert(*n).normalize_or_zero())
                        .unwrap_or(Vec3::Z);
                    let uv = prim_uvs.get(key.1 as usize).copied().unwrap_or([0.0, 0.0]);
                    let slot = groups[g].1.len() as u32;
                    groups[g].1.push(Vertex {
                        position: invert(p).to_array(),
                        normal: nrm.to_array(),
                        uv,
                        joints: [0, 0, 0, 0],
                        weights: [0.0, 0.0, 0.0, 0.0],
                    });
                    group_key.insert(key, slot);
                    tri.push(slot);
                }
                if ok {
                    groups[g].0.extend(tri);
                }
            }
            _ => {}
        }
    }
    if !prim_positions.is_empty() {
        models.push(Model {
            name: "replay prim".into(),
            submodel: 0,
            faces: groups
                .into_iter()
                .filter(|(indices, _)| !indices.is_empty())
                .map(|(indices, vertices)| Face {
                    vertices,
                    indices,
                    material: 0,
                })
                .collect(),
            skin: None,
            center: Vec3::ZERO,
            size: Vec3::ONE,
        });
    }
    models.retain(|m| !m.faces.is_empty());
    models
}

/// One exported garment file parsed by Aurora's own importer
/// (which places each prim by its node matrix), models in
/// linkset space.
fn parse_garment(bytes: &[u8], skeleton: &aurora_assets::Skeleton) -> Result<Vec<Model>, aurora_assets::AssetError> {
    let text = dedupe_map0(&strip_empty_prims(&String::from_utf8_lossy(bytes)));
    let parsed = import_mesh::collada::parse_with_options(text.as_bytes(), skeleton, false, 8192)?;
    Ok(parsed.models)
}
/// A glTF export parsed by Aurora's own importer: models in bind
/// space (each instance's transform applied), each with the file's
/// skin — joint names and weights as exported. External resources
/// (a `.gltf` with sidecar images) load from the same folder.
fn parse_glb(bytes: &[u8], dir: &Path, skeleton: &aurora_assets::Skeleton) -> Result<Vec<Model>, aurora_assets::AssetError> {
    let dir = dir.to_path_buf();
    let doc = aurora_assets::import_gltf::Document::parse(bytes, |uri| {
        let name = Path::new(uri).file_name().and_then(|n| n.to_str()).unwrap_or(uri);
        std::fs::read(dir.join(name)).map_err(|e| aurora_assets::AssetError::invalid(format!("glTF {uri}: {e}")))
    })?;
    let scene = import_mesh::gltf::parse(&doc, skeleton)?;
    for warning in &scene.warnings {
        log::warn!("demo avatar replay: glTF: {warning}");
    }
    let mut models = Vec::new();
    for inst in &scene.instances {
        let Some(mut model) = scene.models.get(inst.model).cloned() else {
            continue;
        };
        for face in &mut model.faces {
            for vertex in &mut face.vertices {
                vertex.position = inst.transform.transform_point3(Vec3::from_array(vertex.position)).to_array();
                vertex.normal = inst
                    .transform
                    .transform_vector3(Vec3::from_array(vertex.normal))
                    .normalize_or_zero()
                    .to_array();
            }
        }
        models.push(model);
    }
    Ok(models)
}

/// Each export is centred on its root prim's render position
/// (its attachment point on the worn avatar), so the files do
/// not share an origin with the rig, let alone each other.
/// Align one garment by translation: try every attachment point
/// as the file's origin, keep the one putting its vertices
/// closest to the demo body's surface (median nearest-point
/// distance over the body's own vertices, capped), then refine
/// by a few centimetre steps. Returns the translation and the
/// winning score (m^2, capped).
fn align_translation(name: &str, lib: &AvatarLibrary, models: &[Model]) -> (Vec3, f32) {
    // Body surface points in a hash grid (4 cm cells).
    let mut grid: HashMap<(i32, i32, i32), Vec<Vec3>> = HashMap::new();
    let cell = |p: Vec3| ((p.x / 0.04) as i32, (p.y / 0.04) as i32, (p.z / 0.04) as i32);
    let body: Vec<Vec3> = lib
        .parts
        .iter()
        .flat_map(|part| &part.vertices)
        .map(|v| Vec3::from_array(v.pos))
        .collect();
    let stride = (body.len() / 12000).max(1);
    for &p in body.iter().step_by(stride) {
        grid.entry(cell(p)).or_default().push(p);
    }
    let nearest = |p: Vec3| -> f32 {
        let c = cell(p);
        let mut d = 0.0225f32;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(points) = grid.get(&(c.0 + dx, c.1 + dy, c.2 + dz)) {
                        for &q in points {
                            d = d.min(p.distance_squared(q));
                        }
                    }
                }
            }
        }
        d
    };
    let total: usize = models.iter().flat_map(|m| &m.faces).map(|f| f.vertices.len()).sum();
    let stride = (total / 800).max(1);
    let sample: Vec<Vec3> = models
        .iter()
        .flat_map(|m| &m.faces)
        .flat_map(|f| &f.vertices)
        .step_by(stride)
        .map(|v| Vec3::from_array(v.position))
        .collect();
    let score = |t: Vec3| -> f32 {
        let mut dists: Vec<f32> = sample.iter().map(|&v| nearest(v + t)).collect();
        dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        dists.get(dists.len() / 2).copied().unwrap_or(0.0225)
    };
    let mut candidates: Vec<Vec3> = lib.attach_points.values().map(|a| a.skel_position).collect();
    candidates.push(lib.pelvis);
    // Surface distance alone cannot tell where along the body a
    // garment belongs (a metre of trousers hugs the torso almost as
    // well as the legs), so the candidates stay in the garment's own
    // region: its root prim hung from an attachment point there.
    let in_region = |p: Vec3| match name {
        "joggers" => (0.65..1.15).contains(&p.z),
        "tank" | "jacket" => (1.05..1.65).contains(&p.z),
        "shoes" => p.z < 0.35,
        "rings" => p.y.abs() > 0.25,
        "head" => p.z > 1.45,
        _ => true,
    };
    let unfiltered = candidates.len();
    candidates.retain(|&p| in_region(p));
    if candidates.is_empty() {
        candidates = lib.attach_points.values().map(|a| a.skel_position).collect();
        candidates.push(lib.pelvis);
        log::warn!("demo avatar replay: {name}: no attachment point in its region ({unfiltered} tried), unfiltered");
    }
    let mut best = (candidates.first().copied().unwrap_or(Vec3::ZERO), f32::MAX);
    for &t in &candidates {
        let s = score(t);
        if s < best.1 {
            best = (t, s);
        }
    }
    for step in [0.04f32, 0.02, 0.01] {
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            for sign in [1.0f32, -1.0] {
                let t = best.0 + axis * step * sign;
                let s = score(t);
                if s < best.1 {
                    best = (t, s);
                }
            }
        }
    }
    best
}

/// The exported outfit, a little after the arrival (as in
/// demo_garment_poke): parse every file, then wear each model's
/// prims as one chained linkset per file.
pub fn tick(world: &mut crate::world::World, scene: &mut crate::scene::Scene, frame: u64) {
    if frame != 120 || !enabled() {
        return;
    }
    let dir = folder();
    let textures = install_textures(&dir);
    let lib = &world.avatar_lib;
    let Some(wearer) = world
        .objects
        .index_of_uuid(&world.agent_id)
        .and_then(|i| world.objects.get(i))
        .map(|o| o.key.local_id)
    else {
        log::warn!("demo avatar replay: no avatar to wear the outfit");
        return;
    };
    let mut objects: Vec<ObjectUpdate> = Vec::new();
    let mut next_local = LOCAL_BASE;
    let mut next_mesh = MESH_BASE;
    for name in FILES {
        let empty_skeleton = aurora_assets::Skeleton::default();
        let skeleton = lib.skeleton.as_ref().unwrap_or(&empty_skeleton);
        // A glTF export of the same garment wins: it carries the skin.
        let glb_path = dir.join(format!("{name}.glb"));
        let mut models: Vec<Model> = Vec::new();
        let mut rigged = false;
        if glb_path.exists() {
            match std::fs::read(&glb_path) {
                Ok(bytes) => match parse_glb(&bytes, &dir, skeleton) {
                    Ok(parsed) if !parsed.is_empty() => {
                        models = parsed;
                        rigged = true;
                    }
                    Ok(_) => log::warn!("demo avatar replay: {name}.glb: no models, falling back"),
                    Err(e) => log::warn!("demo avatar replay: cannot parse {name}.glb: {e}, falling back"),
                },
                Err(e) => log::warn!("demo avatar replay: cannot read {}: {e}, falling back", glb_path.display()),
            }
        }
        if !rigged {
            // An OBJ export of the same garment wins when present: its
            // transforms are baked into the positions, unlike the DAE.
            let obj_path = dir.join(format!("{name}.obj"));
            models = if obj_path.exists() {
                match std::fs::read(&obj_path) {
                    Ok(bytes) => parse_obj(&String::from_utf8_lossy(&bytes)),
                    Err(e) => {
                        log::warn!("demo avatar replay: cannot read {}: {e}", obj_path.display());
                        continue;
                    }
                }
            } else {
                let path = dir.join(format!("{name}.dae"));
                let Ok(bytes) = std::fs::read(&path) else {
                    log::warn!("demo avatar replay: cannot read {}", path.display());
                    continue;
                };
                match parse_garment(&bytes, skeleton) {
                    Ok(models) => models,
                    Err(e) => {
                        log::warn!("demo avatar replay: cannot parse {name}.dae: {e}");
                        continue;
                    }
                }
            };
        }
        // Align the file to the rig (its origin is its root prim's
        // attachment point); a collapsed export (the body OBJ is a
        // millimetre pile at the origin) cannot align and is skipped,
        // the demo avatar's own body standing in as the inner layer.
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in models.iter().flat_map(|m| &m.faces).flat_map(|f| &f.vertices) {
            let p = Vec3::from_array(v.position);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        // A rigged file is already in bind space (the exporter places
        // skinned prims by their joints, the importer converts back):
        // no shift. A posed one (OBJ/DAE) is centred on its attachment
        // point: align its surface to the body's surface there.
        if (hi - lo).max_element() < if rigged { 0.002 } else { 0.02 } {
            log::warn!("demo avatar replay: {name}: collapsed export (span {hi}-{lo}), skipped");
            continue;
        }
        let shift = if rigged {
            log::info!("demo avatar replay: {name}: bind space as exported ({lo}..{hi})");
            // Skinned prims are placed by their joints, in bind space:
            // keep the sane ones untouched, skip the wild (a centred
            // skinned model would skin from a displaced bind). A prim
            // the mesh does not rig (eyes on the head, rings) stands at
            // its export-time world transform or in mesh-local space
            // instead: centre such a model on the origin and align its
            // surface to the body's, as a posed file is — unless it is
            // absurdly large or no alignment lands it on the body.
            let mut kept = Vec::new();
            for mut model in models {
                let (mut mlo, mut mhi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                for v in model.faces.iter().flat_map(|f| &f.vertices) {
                    let p = Vec3::from_array(v.position);
                    mlo = mlo.min(p);
                    mhi = mhi.max(p);
                }
                let centre = (mlo + mhi) * 0.5;
                let span = (mhi - mlo).length();
                let sane = centre.x.abs() < 1.0 && centre.y.abs() < 1.0 && (-0.5..2.2).contains(&centre.z) && span < 2.5;
                if model.skin.is_some() {
                    if sane {
                        kept.push(model);
                    } else {
                        log::warn!("demo avatar replay: {name}: skinned model outside bind space ({mlo}..{mhi}), skipped");
                    }
                    continue;
                }
                if span >= 2.5 {
                    log::warn!("demo avatar replay: {name}: model with absurd span {mlo}..{mhi}, skipped");
                    continue;
                }
                for v in model.faces.iter_mut().flat_map(|f| &mut f.vertices) {
                    v.position = (Vec3::from_array(v.position) - centre).to_array();
                }
                let (shift, score) = align_translation(name, lib, std::slice::from_ref(&model));
                if score >= 0.0225 {
                    log::warn!("demo avatar replay: {name}: unrigged model would not land on the body (score {score:.4}), skipped");
                    continue;
                }
                log::info!("demo avatar replay: {name}: unrigged model centred and aligned by {shift} (median joint dist2 {score:.4})");
                for v in model.faces.iter_mut().flat_map(|f| &mut f.vertices) {
                    v.position = (Vec3::from_array(v.position) + shift).to_array();
                }
                kept.push(model);
            }
            models = kept;
            Vec3::ZERO
        } else {
            let (shift, score) = align_translation(name, lib, &models);
            log::info!("demo avatar replay: {name}: aligned by {shift} (median joint dist2 {score:.4})");
            shift
        };
        for model in &mut models {
            for v in model.faces.iter_mut().flat_map(|f| &mut f.vertices) {
                v.position = (Vec3::from_array(v.position) + shift).to_array();
            }
        }
        let mut worn_count = 0usize;
        for model in models {
            let (texture, color) = garment_look(name, &model, &textures);
            // A mesh asset carries at most eight faces; a model with
            // more (several polylists) is worn as several prims.
            // Every prim parents straight to the wearer (as in
            // demo_garment_poke): chaining them would compound the
            // root prim's scale into each child's world matrix, and
            // the skinning shader applies that matrix to skinned
            // vertices. The grid build groups by real linkset; here
            // each prim is judged on its own, which still reproduces
            // the body-against-garment verdicts that matter.
            for chunk in model.faces.chunks(8) {
                let sub = Model {
                    name: model.name.clone(),
                    submodel: model.submodel,
                    faces: chunk.to_vec(),
                    // a rigged file's skin rides along (remapped per
                    // prim in worn_prim); a posed one gets synthesized
                    skin: model.skin.clone(),
                    center: Vec3::ZERO,
                    size: Vec3::ONE,
                };
                let mesh_id = Uuid::from_u128(next_mesh);
                next_mesh += 1;
                match worn_prim(scene, next_local, mesh_id, sub, lib, texture, color, wearer, true) {
                    Ok(o) => {
                        next_local += 1;
                        worn_count += 1;
                        objects.push(o);
                    }
                    Err(e) => log::warn!("demo avatar replay: {name}: {e}"),
                }
            }
        }
        log::info!("demo avatar replay: {name}: {worn_count} prims worn");
    }
    if objects.is_empty() {
        log::warn!("demo avatar replay: nothing worn from {}", dir.display());
        return;
    }
    world.apply(NetEvent::ObjectUpdates { handle: HANDLE, objects });
}
