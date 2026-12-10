//! AURORA_DEMO_GARMENT_POKE: an inner garment poking through an outer one.
//!
//! Two rigged plates hang behind our avatar's back, bound to the spine
//! and chest: a red shirt at 0.30 m and a blue jacket at 0.36 m from the
//! torso bones, so the bind-pose detection (`garment_layers`) calls the
//! jacket outer. One shirt strip (the third) bulges to 0.365 m, 5 mm
//! past the jacket plate towards the start camera (which sees our
//! avatar from behind): without garment occlusion that red strip shows
//! through the jacket; with it (Preferences › Graphics › Hide clothing
//! poking through, or `AURORA_GARMENT_OCCLUSION=1`) the jacket's shell
//! (8 mm by default) hides it, while the rest of the shirt stays hidden
//! behind the jacket as usual and would show past its edges.

use super::*;
use crate::scene::avatar::AvatarLibrary;
use aurora_assets::import_mesh::{self, Face, Model, Skin, Vertex, encode};
use glam::Mat4;

pub const SHIRT: Uuid = Uuid::from_u128(0xD0D0_C0D1_0000_0000_0000_0000_0000_0002);
pub const JACKET: Uuid = Uuid::from_u128(0xD0D0_C0D1_0000_0000_0000_0000_0000_0003);
/// Local ids of the worn copies.
pub const SHIRT_LOCAL: u32 = 9800;
pub const JACKET_LOCAL: u32 = 9801;
const STRIPS: usize = 8;
/// Segments across a strip (enough vertices per joint for a verdict).
const ACROSS: usize = 24;
/// The shirt strip that bulges past the jacket.
const BULGE: usize = 2;

pub fn enabled() -> bool {
    std::env::var_os("AURORA_DEMO_GARMENT_POKE").is_some()
}

/// One garment's plate: `at` metres behind the chest at the top, every
/// strip there except the shirt's bulge, which sits `bulge` metres out.
/// Strips 0..4 are bound to the chest, the rest to the spine, so the
/// pair shares two joints. Both windings per strip, seen from either
/// side (as in demo_coplanar_layers).
fn model(lib: &AvatarLibrary, at: f32, bulge: Option<f32>) -> Option<Model> {
    let spine = *lib.rig.names.get("mSpine2")?;
    let chest = *lib.rig.names.get("mChest")?;
    let top = lib.rig.default_world_inv.get(chest)?.inverse().w_axis.truncate() + Vec3::new(-at, 0.0, 0.25);
    let (wide, high) = (0.5, 0.8 / STRIPS as f32);
    let faces = (0..STRIPS)
        .map(|strip| {
            let out = if strip == BULGE { bulge.unwrap_or(at) } else { at };
            let joint = if strip < 4 { 1u16 } else { 0u16 };
            let mut vertices = Vec::new();
            for row in 0..2 {
                for col in 0..=ACROSS {
                    let y = (col as f32 / ACROSS as f32 - 0.5) * wide;
                    let z = -(strip as f32) * high - (row as f32) * high;
                    vertices.push(Vertex {
                        position: (top + Vec3::new(at - out, y, z)).to_array(),
                        normal: Vec3::NEG_X.to_array(),
                        uv: [col as f32 / ACROSS as f32, 1.0 - row as f32],
                        joints: [joint, 0, 0, 0],
                        weights: [1.0, 0.0, 0.0, 0.0],
                    });
                }
            }
            let row = (ACROSS + 1) as u32;
            let indices = (0..ACROSS as u32)
                .flat_map(|c| {
                    [
                        c,
                        c + row,
                        c + 1,
                        c + 1,
                        c + row,
                        c + row + 1,
                        c,
                        c + 1,
                        c + row,
                        c + 1,
                        c + row + 1,
                        c + row,
                    ]
                })
                .collect();
            Face {
                vertices,
                indices,
                material: strip,
            }
        })
        .collect();
    Some(Model {
        name: "Demo garment poke".into(),
        submodel: 0,
        faces,
        skin: Some(Skin {
            names: vec!["mSpine2".into(), "mChest".into()],
            inverse_bind: vec![lib.rig.default_world_inv[spine], lib.rig.default_world_inv[chest]],
            alternate_bind: Vec::new(),
            bind_shape: Mat4::IDENTITY,
            pelvis_offset: 0.0,
        }),
        center: Vec3::ZERO,
        size: Vec3::ONE,
    })
}

/// A garment's mesh asset in the scene's mesh cache, with its size.
fn install(
    lib: &AvatarLibrary,
    scene: &mut crate::scene::Scene,
    id: Uuid,
    at: f32,
    bulge: Option<f32>,
) -> Result<Vec3, aurora_assets::AssetError> {
    let mut model = model(lib, at, bulge).ok_or_else(|| aurora_assets::AssetError::invalid("no spine/chest joint"))?;
    model.normalize()?;
    let size = model.size;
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
    scene.meshes.insert_local(id, Arc::new(data), header, skin);
    Ok(size)
}

/// One worn garment showing all its strips in `color`.
fn worn(local: u32, mesh: Uuid, color: [f32; 4], size: Vec3, wearer: u32) -> ObjectUpdate {
    let mut entry = (*te([0.0, 0.0, 0.0, 0.0], 0, false, 0.0)).clone();
    for face in entry.faces.iter_mut().take(STRIPS) {
        face.color = color;
    }
    let sculpt = SculptParams {
        texture: mesh,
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
    o.parent_id = wearer;
    o.state = 0x10; // chest
    o
}

/// The two garments: the shirt (with its bulge) worn first, then the jacket.
fn objects(shirt_size: Vec3, jacket_size: Vec3, wearer: u32) -> Vec<ObjectUpdate> {
    vec![
        worn(SHIRT_LOCAL, SHIRT, [0.7, 0.12, 0.12, 1.0], shirt_size, wearer),
        worn(JACKET_LOCAL, JACKET, [0.12, 0.2, 0.75, 1.0], jacket_size, wearer),
    ]
}

/// The meshes, then the copies, a little after the arrival.
pub fn tick(world: &mut crate::world::World, scene: &mut crate::scene::Scene, frame: u64) {
    if frame != 120 || !enabled() {
        return;
    }
    let lib = &world.avatar_lib;
    let shirt = match install(lib, scene, SHIRT, 0.30, Some(0.365)) {
        Ok(size) => size,
        Err(e) => {
            log::warn!("demo garment poke: shirt: {e}");
            return;
        }
    };
    let jacket = match install(lib, scene, JACKET, 0.36, None) {
        Ok(size) => size,
        Err(e) => {
            log::warn!("demo garment poke: jacket: {e}");
            return;
        }
    };
    let Some(wearer) = world
        .objects
        .index_of_uuid(&world.agent_id)
        .and_then(|i| world.objects.get(i))
        .map(|o| o.key.local_id)
    else {
        log::warn!("demo garment poke: no avatar to wear them");
        return;
    };
    log::info!("demo garment poke: shirt and jacket worn by {wearer}, bulge strip {BULGE}");
    world.apply(NetEvent::ObjectUpdates {
        handle: HANDLE,
        objects: objects(shirt, jacket, wearer),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bulge_strip_sits_past_the_jacket_and_the_rest_behind_it() {
        let lib = AvatarLibrary::load();
        let shirt = model(&lib, 0.30, Some(0.365)).expect("shirt model");
        let jacket = model(&lib, 0.36, None).expect("jacket model");
        let chest = lib.rig.names["mChest"];
        let top_x = lib.rig.default_world_inv[chest].inverse().w_axis.truncate().x;
        let shirt_x = |strip: usize| shirt.faces[strip].vertices[0].position[0];
        let jacket_x = jacket.faces[0].vertices[0].position[0];
        // behind the avatar is -X: farther from the chest is more negative
        assert!((shirt_x(0) - (top_x - 0.30)).abs() < 1e-5, "shirt plate");
        assert!((jacket_x - (top_x - 0.36)).abs() < 1e-5, "jacket plate");
        assert!((shirt_x(BULGE) - (top_x - 0.365)).abs() < 1e-5, "bulge past the jacket by 5 mm");
        assert!(shirt_x(BULGE) < jacket_x, "the bulge is nearer the camera behind the back");
    }

    #[test]
    fn each_garment_shows_all_its_strips_in_its_color() {
        let objects = objects(Vec3::ONE, Vec3::ONE, 1);
        assert_eq!(objects.len(), 2);
        let shirt = objects[0].texture_entry.as_ref().expect("shirt entry");
        let jacket = objects[1].texture_entry.as_ref().expect("jacket entry");
        for face in shirt.faces.iter().take(STRIPS) {
            assert_eq!(face.color, [0.7, 0.12, 0.12, 1.0]);
        }
        for face in jacket.faces.iter().take(STRIPS) {
            assert_eq!(face.color, [0.12, 0.2, 0.75, 1.0]);
        }
    }
}
