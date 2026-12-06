# Region impostor baking: how it works now

The record of what `world/region_impostors.rs` bakes, why each choice was
made, and what is still open. It replaced an earlier plan that proposed
vertex-colour-only meshes; the bake now carries textures, per-face prim
materials and whole-LOD meshes, and the file is stored as BC7.

Everything here is English, keeps no asset id, name or owner in the
payload, and produces one sealed whole-region blob that is never offered
to the user.

## Where it lives

| Piece | File |
|---|---|
| Bake (pure, on a worker) | `world/region_impostors.rs` |
| What goes in: terrain, prims, meshes, trees | `World::impostor_bake_request` (`world/mod.rs`) |
| Draw, upload, range, store loading | `scene/region_impostor.rs` |
| Bake textures from memory or the store | `TextureStreamer::{want_for_bake, release_bake, preview_source, whole_image}` (`scene/textures.rs`) |
| Windows | `ui/region_sweep.rs`, `ui/cached_regions.rs` |
| Atlas compression | `aurora_render::bc7::{encode_chain, encode_chain_forced}` |

## The file

Envelope `VERSION = 1` (`ARIC`, region id, handle, grid hash, size, capture
time, triangles, payload length), sealed by `crate::cache` in
`cache/store/objects/<key>.ric`.

Payload layout, all little-endian:

* **v4** (what a fresh bake writes): version, position bounds (min/max f32),
  vertex count, index count, vertices (u16 position in bounds, octahedral
  normal, RGBA colour, two u16 atlas UVs = 16 B), u16 indices, atlas side,
  then the atlas as **BC7** (a byte a texel).
* **v3**: the same with the atlas as raw RGBA (four bytes a texel). Still
  decoded, so an old file keeps drawing.
* **v2**: colour only, no UVs, no atlas. Still decoded; the next rebake
  replaces it.

A file's size is dominated by the atlas, so every bake logs the split:

```
region bake: file 5300 KB = verts 1016 KB + indices 264 KB + atlas 4020 KB (BC7)
```

## Terrain

* Grid of the region's height samples, `terrain_step` 4 near / 8 far, with
  the far sample pinned so the last strip is kept.
* **Stretched to the region's full width.** The samples sit at 0…255 m but
  a region is 256 m wide; a mesh that stopped at the last sample left a
  one-metre crack at every seam between two impostors. The positions scale
  by `size / (size - 1)` and the splat UVs with them.
* 5 m skirt on every border, so the edge reads as ground rather than paper.
* A 512² (of the atlas) terrain splat painted from the composition and the
  band detail textures, carrying water depth as a tint.

## Objects

Emitted **boxes first**, then meshes, so prim architecture always fits the
budget and never gets starved by the vertex cap.

* **Prims → boxes.** Six faces, each sampling the TextureEntry face the way
  `LLVolume::createVolumeFaces` numbers it (`BOX_FACE_TE = [2,4,3,1,0,5]`:
  top cap, four sides, bottom). A prim textured only on top (a road) bakes
  its road map, not a white slab.
  A prim whose every face is fully transparent is dropped (marker,
  collision proxy, alpha-0 shell); it draws nothing in the live view.
* **Meshes → their own LOD**, decimated only when one object does not fit
  its share. Whole-LOD keeps a house coherent; a stride pass over a
  coherent LOD turns it into disconnected triangles.
* **Trees** grow their procedural mesh with the species map (alpha cutout),
  never a box.
* **Dropped**: interiors of opaque shells (`cull_interiors`), everything
  fully under the terrain, and meshes under a metre on every side (a lamp
  head, ground litter) — judged by largest extent, so thin road connectors
  stay.
* **A mesh with no readable shape bakes nothing.** It used to fall back to a
  flat box carrying the prim's TextureEntry; repeated mesh templates then
  drew rows of identical white slabs, and each box spent 24 vertices of the
  65,000-vertex budget before the objects with real geometry were emitted
  (982 of 994 boxed meshes in one busy region were past the snapshot cap).
  A hole reads better than a ghost. `impostor debug:` splits the two reasons,
  which need opposite fixes: *past the snapshot cap* (geometry the bake's
  budget did not reach) and *unreadable* (the mesh file was never fetched,
  which is what sculpts need).

## Textures

One atlas per bake, after the terrain splat.

* A face is sampled by its **own** TextureEntry: image, tint, repeat and
  offset. Faces sharing image + tint + repeat bucket share one cell, so a
  repeated window texture is painted once.
* Repeat is bucketed to 1, 2, 4 or 8 tiles (`repeat_bucket`) and painted
  into the cell; the geometry samples the whole cell.
* Cell size follows the face's world-space area: 128 px at 16 m², 64 at
  4 m², 32 at 1 m², 16 below; a solid-colour cell is 4 px. Every cell keeps
  a one-texel margin, filled by `dilate_cell` so mipmaps do not drag a
  neighbour's colour in.
* A texture that is not in memory is read from the disk store
  (`whole_image`); a map nobody has fetched is woken before a hand-started
  bake (`want_for_bake`).
* **The sheet is chosen by a plan, not by cell count**:
  `1024@1, 2048@1, 1024@¼, 2048@¼, 2048@1/16` (side, then a scale on the
  face areas that halves cell sizes). The first layout that holds the splat
  and every cell wins. Choosing by count alone let a busy region keep ~40
  of its 500 cells and bake the rest as flat white slabs while the stats
  still said "textured"; the sheet is now sized by what the cells need, and
  `demoted` counts what still had to give way.
* Cells are painted by box-filtering the source into the cell: a 128 px
  cell covers many texels of the map, and the atlas mipmaps at upload.
* The atlas is **BC7**, and deliberately without the harm check
  (`encode_chain_forced`): a sheet is a grid of cells with transparent
  gaps, the blocks along every cell border mix a colour with the gap, and a
  busy sheet has a quarter of them. The ordinary check refused every busy
  sheet, so bakes fell back to raw RGBA and the file weighed 17.5 MB
  instead of 5.

## Budgets

| Knob | Default | Far (past 384 m) |
|---|---|---|
| `max_tris` | 100,000 | 10,000 |
| `max_objects` | 2048 | 128 |
| `mesh_tris_per_object` | 800 | 40 |
| `max_mesh_snapshots` | 8192 | 256 |
| `max_textured_cells` | 4096 | 512 |
| `terrain_step` | 4 | 8 |
| images per bake | 1024 | — |
| vertices (`MAX_BAKE_VERTS`) | 65,000 | — |
| atlas, `atlas_side` floor | 1024 | 1024 |

The object half of `max_tris` is shared by each mesh's footprint area
(`mesh_area`, not volume: a road connector is thin but wide), with a floor
that scales with how many meshes there are (`MIN_MESH_KEEP_TRIS = 64`), so
thousands of small meshes still get geometry instead of the first few
buildings eating the budget.

A bake is made again every 10 minutes by the scene, or on demand from the
windows.

## Memory

* `want_for_bake` marks a whole region's maps "keep pixels"; a busy region
  is ~6,000 of them, and nothing released them, so the viewer kept the
  region decoded and climbed until it ran out. `release_bake` clears that
  flag once the bake request has its own copy (a sculpt map keeps its
  pixels).
* `bake_pixels` box-filters every source down to 256 px: no atlas cell is
  finer than 128, and carrying 1024² copies was gigabytes per request.

## Draw

* The mesh is region-local, moved by `region_offset(handle)` (handle →
  world position from the current region's origin: no neighbour handshake
  is needed or asked for).
* Alpha-tested at 0.33 like a masked legacy face, so cutout foliage keeps
  its holes; no shadow, no reflection, no probe, no pick.
* The record is **not** `LEGACY_MAT`: that flag means "this face has an LL
  material", and the shader then adds a broad white specular highlight over
  the atlas (default white specular colour and a white map), which bleached
  every impostor face.
* Range is the cache's own (default 1536 m, knob 256…20,000 m), not the
  draw distance: an impostor is what shows a region once that distance no
  longer streams it.
* **Loaded from the store at login.** Nothing has dropped yet at a fresh
  login, and the loader used to look only at regions this session watched
  go away, so the files were ignored until the sim dropped a region. Now
  the store is listed on a timer (a header a file: 64 bytes, not a whole
  read), the nearest bakes in range are loaded one every 250 ms, kept while
  in range with 15% slack, and freed as soon as the region streams or goes
  out of range.
* A live region always wins over its impostor (`should_evict_gpu`).

## Windows

* **Cache neighbouring regions**: radius 512 m / 1 km, Start (sweep), Walk
  the map (tour), Bake current region, and **Skip regions already baked**
  (a sweep that only fills the holes instead of refreshing files older than
  15 minutes).
* **Cached regions**: every file in the store, newest first, with size,
  capture age, preview and delete.

## Debug switches

| Variable | Effect |
|---|---|
| `AURORA_IMPOSTOR_DEBUG` | dump the biggest objects, their material/texture state, the trees and the flattest (road-like) prims |
| `AURORA_IMPOSTOR_ATLAS=<file.bmp>` | write a bake's atlas next to that path, and log the sheet side, cell count and the average colour of the biggest cells |
| `AURORA_IMPOSTOR_BLANK_MAGENTA` | paint faces with no texture magenta, to tell "nothing textured" from "whitened later" |
| `AURORA_IMPOSTOR_BOXES_YELLOW` | paint every box yellow, to separate prim boxes from baked meshes |

## Tests that pin it

`world::region_impostors::baker_tests` (and the draw tests in
`scene::region_impostor`):

* the atlas plan grows before it gives a cell up (`a_full_sheet_grows_instead_of_baking_faces_white`);
* a sheet of bordered cells still compresses (`a_busy_atlas_still_compresses`);
* BC7 keeps alpha on a realistic transparent-background atlas;
* prim faces sample the TextureEntry face order, tiling and margin;
* the terrain reaches the region edge (`the_terrain_reaches_the_region_edge`);
* meshes bake whole when they fit, decor is dropped by extent, transparent
  prims are dropped;
* a cached impostor stays in range and goes out of it
  (`a_cached_impostor_stays_in_range_and_goes_out_of_it`);
* a bake is not a legacy material (`an_impostor_is_not_a_legacy_material`);
* a bake gives its textures back, but not a sculpt map, and sources are
  fitted to 256 px;
* a sweep records whether it skips what is baked.

## Open

* **White boxes for unreadable meshes.** The bake fetches a region's
  textures but never its meshes, so a mesh nothing has drawn cannot be
  snapshotted and falls back to a box. Next: wake the mesh assets the way
  textures are woken, and stop drawing a box for a mesh whose shape is
  missing (a hole reads better than a white ghost).
* **Mesh LOD**: stride decimation is still the only reduction for an object
  that does not fit its share; a real LOD pass (`MESH_OPTIMIZER_AUTO`) would
  keep large meshes coherent.
* **Alpha of the atlas under mips**: cells keep their margin, but a very
  coarse level averages a cell with its transparent gaps; check the
  impostor at the far end of the range before changing anything.
* **Shading**: the impostor is lit as a matte face. A side-by-side with
  Firestorm at the same distance is still owed before the look is called
  done.
