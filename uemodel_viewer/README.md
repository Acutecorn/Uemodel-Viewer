# UEModel Previewer

Rust desktop file finder and 3D viewer for `.uemodel` files ([UEFormat](https://github.com/h4lfheart/UEFormat)).

## Why I made this

I basically made this tool after I started extracting way too many meshes, and it became quite
tedious to find the one I wanted. Opening Blender and importing them one by one just to see each
mesh, or having to go through all the folders in FModel again, was too time-consuming.

This tool lets you find all the `.uemodel` files in a specific folder and preview them. It loads
the textures for each mesh using the material JSON that is usually extracted alongside it.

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

## Send to Blender

Imports the selected model into the Blender window you already have open, with the
color and normal textures connected. Needs Blender 4.2 or newer (tested with 4.5)
and the [UEFormat](https://github.com/h4lfheart/UEFormat) add-on.

1. In Blender: Edit > Preferences > Add-ons > Install from Disk, and pick
   `blender/uemodel_viewer_bridge.py`. Enable it.
2. In this app, use **Send to Blender** (also in the right-click menu of the file list).

The add-on only accepts connections from your own computer (port 47821).
Materials that already exist in the scene are not changed.

## Material and texture layout

- `.../SKIN/F/056/model.uemodel` -> `.../SKIN/F/Material/056/*.json`
- `.../CH_P_EVE_31/model.uemodel` -> `.../CH_P_EVE_31/Materials/*.json`

JSON files can sit directly in the material folder or in a subfolder of it. A JSON
is matched to the mesh by its `Name` field, or by its file name if it has none.
Textures are looked up using the game path stored in the JSON, then in `Texture/`
or `Textures/` next to the JSON, one level above it, or next to the model.

## Limits

- UEFormat versions 4 to 10 (plain, GZIP or ZSTD). Versions 9 and 10 have been tried on real assets.
- The preview does not reproduce Unreal material graphs (masks, tinting, hair, etc.).
- No animation, morph targets or collision display.

## Credits

- [UEFormat](https://github.com/h4lfheart/UEFormat) by h4lfheart (GPL-3.0): the `.uemodel`
  format. `src/uemodel.rs` was written from its format documentation and Blender importer.
- Christian Schüler, "Normal Mapping Without Precomputed Tangents": the method used in the
  normal map shader.
- [egui/eframe](https://github.com/emilk/egui) and the other crates listed in `Cargo.toml`.
