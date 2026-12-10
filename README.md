# UEModel Previewer

# Disclaimer: This app was made using Claude


I basically made this tool after I started extracting way too many meshes, and it became quite tedious to find the one I wanted. Opening Blender and importing them one by one just to see each mesh, or having to go through all the folders in FModel again, was too time-consuming.

This tool lets you find all the .uemodel files in a specific folder and preview them. It loads the textures for each mesh using the material JSON that is usually extracted alongside it.

![3D viewer](uemodel_viewer/screenshots/viewer.png)

![File finder](uemodel_viewer/screenshots/finder.png)

Rust desktop viewer for `.uemodel` files ([UEFormat](https://github.com/h4lfheart/UEFormat)).

## Build

```powershell
cargo run --release
cargo run --release -- path\to\model.uemodel
```

You can also drop a `.uemodel` on the window, or use "Open with" in Explorer.

## Controls

| Action | Input |
|---|---|
| Rotate | Left drag |
| Pan | Right/middle drag, or Shift + drag |
| Zoom | Mouse wheel |
| Reset view | Double click or F |

## Features

- Search for all you .uemodel on an specified folder, double click on a file to preview the mesh
- Double click on a .uemodel on windows explorer to start the preview (you need associate the file type to this app)
- LOD selection, per-material show/hide
- Shading: textured, solid, normals, UV checker, vertex colors
- Normal maps, wireframe, backface culling, floor grid, reference-pose skeleton
- Color/normal textures picked from the material JSON, overridable by hand


## Limits

- UEFormat versions 4 to 10 (plain, GZIP or ZSTD).
- The preview does not reproduce Unreal material graphs (masks, tinting, hair, etc.).
- No animation, morph targets or collision display.

## Credits

- [UEFormat](https://github.com/h4lfheart/UEFormat) by h4lfheart (GPL-3.0): the `.uemodel`
  format. `src/uemodel.rs` was written from its format documentation and Blender importer.
- Christian Schüler, "Normal Mapping Without Precomputed Tangents": the method used in the
  normal map shader.
- [egui/eframe](https://github.com/emilk/egui) and the other crates listed in `Cargo.toml`.
