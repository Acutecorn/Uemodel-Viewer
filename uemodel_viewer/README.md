# UEModel Previewer

Rust desktop file finder and 3D viewer for `.uemodel` files ([UEFormat](https://github.com/h4lfheart/UEFormat)).

## Build

```powershell
cargo run --release
cargo run --release -- path\to\model.uemodel
```

You can also drop a `.uemodel` on the window, or use "Open with" in Explorer.

## Files tab

Choose a folder to list every `.uemodel` under it. Double click a file to open it
in the viewer. Right click for Open, Open file location and Copy path.

## Viewer controls

| Action | Input |
|---|---|
| Rotate | Left drag |
| Pan | Right/middle drag, or Shift + drag |
| Zoom | Mouse wheel |
| Reset view | Double click or F |

## Features

- LOD selection, per-material show/hide
- Shading: textured, solid, normals, UV checker, vertex colors
- Normal maps, wireframe, backface culling, floor grid, reference-pose skeleton
- Color/normal textures picked from the material JSON, overridable by hand

## Material and texture layout

- `.../SKIN/F/056/model.uemodel` -> `.../SKIN/F/Material/056/*.json`
- `.../CH_P_EVE_31/model.uemodel` -> `.../CH_P_EVE_31/Materials/*.json`

A JSON is used when its `Name` equals a material name stored in the mesh.
Textures are looked up in `Texture/` or `Textures/` next to the JSON, one level
above it, or next to the model.

## Limits

- UEFormat versions 4 to 10 (plain, GZIP or ZSTD). Only version 9 has been tried on a real asset.
- The preview does not reproduce Unreal material graphs (masks, tinting, hair, etc.).
- No animation, morph targets or collision display.

## Credits

- [UEFormat](https://github.com/h4lfheart/UEFormat) by h4lfheart (GPL-3.0): the `.uemodel`
  format. `src/uemodel.rs` was written from its format documentation and Blender importer.
- Christian Schüler, "Normal Mapping Without Precomputed Tangents": the method used in the
  normal map shader.
- [egui/eframe](https://github.com/emilk/egui) and the other crates listed in `Cargo.toml`.
