# UEModel Previewer

# Disclaimer: This app was made using Claude


I basically made this tool after I started extracting way too many meshes, and it became quite tedious to find the one I wanted. Opening Blender and importing them one by one just to see each mesh, or having to go through all the folders in FModel again, was too time-consuming.

This tool lets you find all the .uemodel files in a specific folder and preview them. It loads the textures for each mesh using the material JSON that is usually extracted alongside it.

![3D viewer](uemodel_viewer/previews/3dviewer.png)

![File finder](uemodel_viewer/previews/filestab.png)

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

- Search for all your .uemodel/.pskx on a specific folder, double click on a file to preview the mesh
- Double click on a .uemodel on windows explorer to start the preview (you need to associate the file type to this app)
- LOD selection, per-material show/hide
- Shading: textured, solid, normals, UV checker, vertex colors
- Normal maps, wireframe, backface culling, floor grid, reference-pose skeleton
- Color/normal textures picked from the material JSON, overridable by hand
- Live preview beside the list.
- Favorites (star or S key), tags, "Favorites only" and tag filters, saved in library.json
- Load multiple models in the viewer (intended for games that separate parts of the mesh)
- Merge the bones of models that have multiple parts (The merge is done after sending to bender)
- Rename bones to .L and .R

## Models in several parts

Some games export a character as separate files: head, body, hair and so on. The
viewer can show them together.

- Select the files in the **Files** tab and press **Open in viewer**, or add them
  one by one with **Add to viewer**.
- In the **Viewer** tab, **Add parts** picks more files. **Open model** and dropping
  files on the window replace what is shown.
- With two or more parts, a **Parts** list appears. Click a part to edit its
  materials, untick it to hide it, or press ✖ to remove it.
- **Send to Blender** sends the ticked parts together. Each stays a separate mesh.

**Merge skeletons** gives all the parts one armature in Blender, built by bone
name. It can be ticked when the parts' skeletons match: a bone found in two parts
must have the same parent in both, and the parts must share more than a root bone.
A part may have extra bones, such as hair or skirt bones. If the box is greyed
out, the text under it says why. Where a shared bone sits in a different place in
two parts, the first part's position is kept.

Parts are placed where their files put them; the app does not move or attach them.
Materials with the same name in two parts become one material in Blender.

previews/LoadPartsMergeBones.mp4

## Bone names and mirroring

- **Bone names** in the Viewer toolbar writes each bone's name next to it. Names
  that would overlap are left out; zoom in to see more of them.
- **Rename for mirroring (.L/.R)** does what the common Blender script does:
  `Bip001-L-Hand` becomes `Hand.L` and `Bip001-R-Hand` becomes `Hand.R`, so that
  Blender's mirror tools work. It changes the names shown in the viewer and, when
  you press Send to Blender, the bones in Blender (vertex groups follow). A bone
  is left alone if its new name is already taken. The files on disk are never
  changed.
- The two prefixes are in **Settings > Bone names for mirroring**, so other
  games' naming can be used. Needs bridge 1.5.0 or newer.

## ORM and other packed maps

These pack several values into one image, one per color channel. Select a material
to see which texture was picked and change the channels if needed.

| Texture ends in | Occlusion | Roughness | Metallic |
|---|---|---|---|
| `_ORM` | R | G | B |
| `_MRO`, `_MRA` | B | G | R |
| `_RMA` | B | R | G |
| `_P` and others | - | G | - |

The preview's lighting is an approximation, so metals will not look as they do in game.

### Requirements

| Required | Needed for | Version |
|---|---|---|
| [Blender](https://www.blender.org/download/) | Send to Blender | 4.2 or newer. Tested with 4.5 and 5.3 |
| [UEFormat](https://github.com/h4lfheart/UEFormat) add-on | `.uemodel` files | Latest. Old versions cannot open newer exports |
| [PSK/PSA](https://github.com/DarklightGames/io_scene_psk_psa) add-on | `.pskx` / `.psk` files | 8.2.4 on Blender 4.5. The 9.x releases need Blender 5 |
| UEModel Viewer Bridge (`blender/uemodel_viewer_bridge.py` in this repository) | Both | The copy that matches your build of the app |

Most modders already have these addons installed, if you do skip to step 3.

If you only work with one of the two formats, you can skip the other importer.
Add-ons are installed per Blender version, so install them in the one you will use.

### 1. UEFormat (for `.uemodel`)

1. Open the [UEFormat releases](https://github.com/h4lfheart/UEFormat/releases) and
   download the Blender add-on `.zip` from the latest release's **Assets**.
2. In Blender: **Edit > Preferences > Add-ons**, open the arrow menu in the top
   right and choose **Install from Disk**.
3. Pick the `.zip` (do not extract it) and check that **UEFormat** is ticked.

### 2. PSK/PSA (for `.pskx` / `.psk`)

1. In Blender: **Edit > Preferences > Get Extensions**, search for `PSK` and install
   **Unreal PSK/PSA**. Blender may ask you to allow online access first.
2. If it is not listed, download 8.2.4 from the
   [releases page](https://github.com/DarklightGames/io_scene_psk_psa/releases)
   (the add-on `.zip`, not "Source code") and use **Install from Disk** as above.

### 3. The bridge

1. Get `blender/uemodel_viewer_bridge.py` from this repository: open the file on
   GitHub and click **Download raw file**. The built `.exe` does not include it.
2. In Blender: **Edit > Preferences > Add-ons**, arrow menu, **Install from Disk**,
   and pick the `.py` file.
3. Check that **UEModel Viewer Bridge** is ticked. It has no panel or button; it
   waits in the background.

To update it, install the new file the same way and restart Blender.

### Using it

1. Open Blender.
2. In the app, press **Send to Blender**, or right-click a file in the **Files** tab.

### How the app finds Blender

It does not look for `blender.exe`, and there is no path to set. The app never
starts Blender. The bridge add-on listens on port `47821` of your own computer,
and the app connects to that port. This means:

- Blender must already be open, with the bridge enabled.
- It does not matter where Blender is installed (installer, Steam or portable).
- With several Blender windows open, the model goes to the first one that started
  with the bridge enabled.

Only programs on your own computer can connect.

### If it does not work

The app's **Console** shows the reason.

| Problem | What to do |
|---|---|
| "Blender is not listening" | Open Blender and tick the bridge in Preferences > Add-ons |
| "the UEFormat add-on is not enabled in Blender" | Install or tick UEFormat (step 1) |
| "the PSK/PSA add-on (io_scene_psk_psa) is not enabled in Blender" | Install or tick PSK/PSA (step 2) |
| Still not listening with the bridge ticked | Another Blender may hold the port. Close all of them and open one. **Window > Toggle System Console** shows bridge errors |
| Imported without textures | Materials that already exist in the scene are not changed. Try a new Blender file, and check that the app's viewer shows the textures |

## Limits

- UEFormat versions 4 to 10 (plain, GZIP or ZSTD).
- The preview does not reproduce Unreal material graphs (masks, tinting, hair, etc.).
- No animation, morph targets or collision display.

## Credits

- [UEFormat](https://github.com/h4lfheart/UEFormat) by h4lfheart (GPL-3.0): the `.uemodel`
  format. `src/uemodel.rs` was written from its format documentation and Blender importer.
- [io_scene_psk_psa](https://github.com/DarklightGames/io_scene_psk_psa) by DarklightGames (GPL-3.0):
  reference for the ActorX coordinate and bone conventions in `src/psk.rs`.
- Christian Schüler, "Normal Mapping Without Precomputed Tangents": the method used in the
  normal map shader.
- [egui/eframe](https://github.com/emilk/egui) and the other crates listed in `Cargo.toml`.
