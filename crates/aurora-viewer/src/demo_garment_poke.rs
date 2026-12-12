//! AURORA_DEMO_GARMENT_POKE: inner garments poking through outer ones,
//! and an outside object sinking into the innermost one.
//!
//! Four rigged plates hang behind our avatar's back, bound to the spine
//! and chest, at bind-pose radii from the torso bones: a red body plate
//! at 0.30 m (8 strips), a green tank at 0.33 m (6 strips, so the body
//! plate sticks out below its hem), a blue jacket at 0.36 m (4 strips),
//! and a narrow orange pendant bar crossing all of them. So the
//! bind-pose detection (`garment_layers`) calls jacket outer over tank
//! and body, tank outer over body. Two bulge strips poke 5 mm past the
//! next plate out: body strip 5 to 0.335 m (past the tank, below the
//! jacket's hem) and tank strip 1 to 0.365 m (past the jacket). The
//! pendant bar runs from 0.34 m outside the body plate down through it
//! to 0.29 m inside it, crossing the body plate below the tank's hem
//! where no outer garment covers the body.
//!
//! The start camera sees our avatar from behind, so nearer the camera
//! is farther from the bones. With garment occlusion off, both bulges
//! show through the plate over them. With it on (Preferences ›
//! Graphics › Hide clothing poking through, or
//! `AURORA_GARMENT_OCCLUSION=1`), the uniform shell pushes every
//! shelled garment's depth back by the same millimetres: both bulges
//! hide behind the plate they poke through and the stack (body, tank,
//! jacket) keeps its order at any shell: each garment is pushed back
//! one shell per garment over it (body two, tank one). The pendant
//! tip sits only 10 mm inside the body plate and the pendant carries
//! the same two shells as the body, so it stays occluded behind the
//! plate in the exposed region below the tank's hem (its outside
//! part shows either way). The phase-2 cancellation (opt-in,
//! `AURORA_GARMENT_CANCEL=1`) stands the push down only where a
//! vertex is confidently inside the garment over it (posed radial
//! under its bind radius minus the shell plus 20 mm at every tested
//! joint); it is off by default after grid validation showed it
//! regressing this shell on real garments.

use super::*;
use crate::scene::avatar::AvatarLibrary;
use aurora_assets::import_mesh::{self, Face, Model, Skin, Vertex, encode};
use glam::Mat4;

pub const SHIRT: Uuid = Uuid::from_u128(0xD0D0_C0D1_0000_0000_0000_0000_0000_0002);
pub const JACKET: Uuid = Uuid::from_u128(0xD0D0_C0D1_0000_0000_0000_0000_0000_0003);
pub const TANK: Uuid = Uuid::from_u128(0xD0D0_C0D1_0000_0000_0000_0000_0000_0004);
pub const PENDANT: Uuid = Uuid::from_u128(0xD0D0_C0D1_0000_0000_0000_0000_0000_0005);
/// Local ids of the worn copies.
pub const SHIRT_LOCAL: u32 = 9800;
pub const JACKET_LOCAL: u32 = 9801;
pub const TANK_LOCAL: u32 = 9802;
pub const PENDANT_LOCAL: u32 = 9803;
/// Segments across a strip (enough vertices per joint for a verdict).
const ACROSS: usize = 24;
/// Plate width (m) across the back; the pendant bar is narrower.
const WIDE: f32 = 0.5;
/// The body strip that bulges past the tank (below the jacket's hem).
const BODY_BULGE: usize = 5;
/// The tank strip that bulges past the jacket.
const TANK_BULGE: usize = 1;
/// Per-strip radii (m from the torso bones) of each garment.
const BODY_RADII: [f32; 8] = [0.30, 0.30, 0.30, 0.30, 0.30, 0.335, 0.30, 0.30];
const TANK_RADII: [f32; 6] = [0.33, 0.365, 0.33, 0.33, 0.33, 0.33];
const JACKET_RADII: [f32; 4] = [0.36, 0.36, 0.36, 0.36];
const PENDANT_RADII: [f32; 8] = [0.34, 0.34, 0.34, 0.34, 0.315, 0.29, 0.32, 0.29];

pub fn enabled() -> bool {
    std::env::var_os("AURORA_DEMO_GARMENT_POKE").is_some()
}

/// One garment's plate: one strip per entry of `radii` (its metres
/// behind the chest, top strip first), `wide` metres across. Strips
/// 0..4 are bound to the chest, the rest to the spine, so garments
/// here share two joints (the jacket, chest-bound only, shares one).
/// Both windings per strip, seen from either side (as in
/// demo_coplanar_layers).
fn model(lib: &AvatarLibrary, radii: &[f32], wide: f32) -> Option<Model> {
    let spine = *lib.rig.names.get("mSpine2")?;
    let chest = *lib.rig.names.get("mChest")?;
    let top = lib.rig.default_world_inv.get(chest)?.inverse().w_axis.truncate() + Vec3::new(0.0, 0.0, 0.25);
    let high = 0.8 / 8.0;
    let faces = radii
        .iter()
        .enumerate()
        .map(|(strip, &out)| {
            let joint = if strip < 4 { 1u16 } else { 0u16 };
            let mut vertices = Vec::new();
            for row in 0..2 {
                for col in 0..=ACROSS {
                    let y = (col as f32 / ACROSS as f32 - 0.5) * wide;
                    let z = -(strip as f32) * high - (row as f32) * high;
                    vertices.push(Vertex {
                        position: (top + Vec3::new(-out, y, z)).to_array(),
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
    radii: &[f32],
    wide: f32,
) -> Result<Vec3, aurora_assets::AssetError> {
    let mut model = model(lib, radii, wide).ok_or_else(|| aurora_assets::AssetError::invalid("no spine/chest joint"))?;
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
fn worn(local: u32, mesh: Uuid, color: [f32; 4], size: Vec3, wearer: u32, strips: usize) -> ObjectUpdate {
    let mut entry = (*te([0.0, 0.0, 0.0, 0.0], 0, false, 0.0)).clone();
    for face in entry.faces.iter_mut().take(strips) {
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

/// The four garments, innermost first: body (with its bulge), tank
/// (with its bulge), jacket, pendant bar.
fn objects(body_size: Vec3, tank_size: Vec3, jacket_size: Vec3, pendant_size: Vec3, wearer: u32) -> Vec<ObjectUpdate> {
    vec![
        worn(SHIRT_LOCAL, SHIRT, [0.7, 0.12, 0.12, 1.0], body_size, wearer, BODY_RADII.len()),
        worn(TANK_LOCAL, TANK, [0.15, 0.6, 0.25, 1.0], tank_size, wearer, TANK_RADII.len()),
        worn(
            JACKET_LOCAL,
            JACKET,
            [0.12, 0.2, 0.75, 1.0],
            jacket_size,
            wearer,
            JACKET_RADII.len(),
        ),
        worn(
            PENDANT_LOCAL,
            PENDANT,
            [0.95, 0.55, 0.1, 1.0],
            pendant_size,
            wearer,
            PENDANT_RADII.len(),
        ),
    ]
}

/// The meshes, then the copies, a little after the arrival.
pub fn tick(world: &mut crate::world::World, scene: &mut crate::scene::Scene, frame: u64) {
    if frame != 120 || !enabled() {
        return;
    }
    let lib = &world.avatar_lib;
    let body = match install(lib, scene, SHIRT, &BODY_RADII, WIDE) {
        Ok(size) => size,
        Err(e) => {
            log::warn!("demo garment poke: body: {e}");
            return;
        }
    };
    let tank = match install(lib, scene, TANK, &TANK_RADII, WIDE) {
        Ok(size) => size,
        Err(e) => {
            log::warn!("demo garment poke: tank: {e}");
            return;
        }
    };
    let jacket = match install(lib, scene, JACKET, &JACKET_RADII, WIDE) {
        Ok(size) => size,
        Err(e) => {
            log::warn!("demo garment poke: jacket: {e}");
            return;
        }
    };
    let pendant = match install(lib, scene, PENDANT, &PENDANT_RADII, 0.08) {
        Ok(size) => size,
        Err(e) => {
            log::warn!("demo garment poke: pendant: {e}");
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
    log::info!("demo garment poke: body, tank, jacket and pendant worn by {wearer}, bulges {BODY_BULGE} and {TANK_BULGE}");
    world.apply(NetEvent::ObjectUpdates {
        handle: HANDLE,
        objects: objects(body, tank, jacket, pendant, wearer),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bulge_strips_sit_past_the_next_plate_and_the_pendant_crosses_the_body() {
        let lib = AvatarLibrary::load();
        let body = model(&lib, &BODY_RADII, WIDE).expect("body model");
        let tank = model(&lib, &TANK_RADII, WIDE).expect("tank model");
        let jacket = model(&lib, &JACKET_RADII, WIDE).expect("jacket model");
        let pendant = model(&lib, &PENDANT_RADII, 0.08).expect("pendant model");
        let chest = lib.rig.names["mChest"];
        let top_x = lib.rig.default_world_inv[chest].inverse().w_axis.truncate().x;
        let x = |m: &Model, strip: usize| m.faces[strip].vertices[0].position[0];
        // behind the avatar is -X: farther from the chest is more negative
        assert!((x(&body, 0) - (top_x - 0.30)).abs() < 1e-5, "body plate");
        assert!((x(&tank, 0) - (top_x - 0.33)).abs() < 1e-5, "tank plate");
        assert!((x(&jacket, 0) - (top_x - 0.36)).abs() < 1e-5, "jacket plate");
        assert!(
            (x(&body, BODY_BULGE) - (top_x - 0.335)).abs() < 1e-5,
            "body bulge past the tank by 5 mm"
        );
        assert!(
            (x(&tank, TANK_BULGE) - (top_x - 0.365)).abs() < 1e-5,
            "tank bulge past the jacket by 5 mm"
        );
        assert!(x(&body, BODY_BULGE) < x(&tank, 0), "body bulge past the tank plane");
        assert!(x(&tank, TANK_BULGE) < x(&jacket, 0), "tank bulge past the jacket plane");
        // the pendant runs from outside the body plate to inside it,
        // crossing it below the tank's hem (strips 6 and 7)
        assert!(x(&pendant, 0) < x(&body, 0), "pendant head outside the body plate");
        assert!(x(&pendant, 6) < x(&body, 6), "pendant strip 6 outside the exposed body plate");
        assert!(x(&pendant, 7) > x(&body, 7), "pendant tip inside the body plate");
        assert_eq!(body.faces.len(), BODY_RADII.len());
        assert_eq!(tank.faces.len(), TANK_RADII.len());
        assert_eq!(jacket.faces.len(), JACKET_RADII.len());
    }

    #[test]
    fn each_garment_shows_all_its_strips_in_its_color() {
        let objects = objects(Vec3::ONE, Vec3::ONE, Vec3::ONE, Vec3::ONE, 1);
        assert_eq!(objects.len(), 4);
        let colors = [
            [0.7, 0.12, 0.12, 1.0],
            [0.15, 0.6, 0.25, 1.0],
            [0.12, 0.2, 0.75, 1.0],
            [0.95, 0.55, 0.1, 1.0],
        ];
        let strips = [BODY_RADII.len(), TANK_RADII.len(), JACKET_RADII.len(), PENDANT_RADII.len()];
        for (object, (color, strips)) in objects.iter().zip(colors.iter().zip(strips.iter())) {
            let entry = object.texture_entry.as_ref().expect("entry");
            for face in entry.faces.iter().take(*strips) {
                assert_eq!(face.color, *color);
            }
        }
    }
}
