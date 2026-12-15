# UEModel Previewer

App made in Rust, file finder and 3D viewer for `.uemodel` ([UEFormat](https://github.com/h4lfheart/UEFormat)),
ActorX `.pskx` / `.psk`, RE Engine `.mesh`, IoStore `.ucas` / `.utoc`, `.obj` and `.fbx` files.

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

You can also drop a model file on the window, or use "Open with" in Explorer.

## Files tab

Choose a folder to list the models under it. The **Format** menu switches between
`.uemodel` (default), `.pskx`/`.psk` and both. Double click a file to open it
in the viewer. Right click for Open, Open file location and Copy path.

## Viewer controls

| Action | Input |
|---|---|
| Rotate | Left drag |
| Pan | Right/middle drag, or Shift + drag |
| Zoom | Mouse wheel |
| Reset view | Double click or F |

## Features

- Search for all your .uemodel/.pskx on a specific folder, double click on a file to preview the mesh
- RE Engine meshes (`.mesh.*`) open with their materials and textures (see [Supported games](#supported-games))
- Double click on a .uemodel on windows explorer to start the preview (you need to associate the file type to this app)
- LOD selection, per-material show/hide
- Shading: textured, solid, normals, UV checker, vertex colors
- Normal maps, wireframe, backface culling, floor grid, reference-pose skeleton
- Color/normal textures picked from the material JSON, overridable by hand
- Install the Blender bridge add-on from Settings, with a per-Blender-version picker and an
  installed / up to date check (see [Send to Blender](#send-to-blender))

## Supported games

### RE Engine (`.mesh` + `.mdf2` + `.tex`)

Open a `.mesh.<number>` file (drop it on the window or use **Open**). Put the `.mdf2.<number>` of the
same model next to it, and the textures are found and decoded for you. The mesh version is read
from the file itself, so the file extension number does not matter.

| Games | Mesh | Material (`.mdf2`) | Checked on real files |
|---|---|---|---|
| RE7, RE2 remake, RE3 remake, DMC5 | Yes | Yes | No |
| RE2/3/7 ray tracing versions | Yes | Yes | No |
| Resident Evil Village / ReVerse | Yes | Yes | Mesh and textures |
| Monster Hunter Rise, Rise Sunbreak | Yes | Yes | No |
| Resident Evil 4 remake | Yes | Yes (`.mdf2.31` to `.50`) | Mesh, materials and textures |
| ExoPrimal, Street Fighter 6, Apollo Justice, Dragon's Dogma 2 | Yes | Yes | No |
| Dead Rising Deluxe Remaster | Yes | Yes | No |
| Resident Evil 9 | Yes | Yes (`.mdf2.51` and newer) | Textures only |
| Monster Hunter Wilds, MH Stories 3, Pragmata | Yes | Yes | No |

"Checked" means tried on real game files. The other rows follow the Noesis plugin's layouts and
are covered by built-in tests only, so please report any file that does not load.

Textures: BC1, BC2, BC3, BC4, BC5, BC6H and BC7, plus the common uncompressed formats
(RGBA8, BGRA8, BGRX8, R8G8, R8, R16, R32F, RGBA16F, R10G10B10A2). Newer games' GDeflate
compressed textures (versions `241106027`, `250813143`, `251111100`) are supported.

#### Listing RE Engine meshes in the Files tab

Every game uses its own number after `.mesh.`, and the extractions of different games are not
in one folder, so you tell the app where they are.

1. In **Settings > RE Engine games**, press **+ Add folder…** for each folder you extracted RE Engine
   files to (the one that holds `natives`). **Remove** takes a folder out.
2. Tick **Show RE Engine meshes in the Files tab**. It is off at first so the list is not flooded, and the
   app remembers your choice.
3. In the Files tab an **RE Engine** menu appears next to **Format**. It lists the games found in those folders,
   read from the `.mesh.NUMBER` of each file (RE2, RE3, DMC5, RE4, RE8 and RE9 are recognized; any other
   number is listed as Unknown). The files show as `ch05_1000_Body.mesh.RE8` instead of
   `.mesh.2101050001`, and search matches the game name too. **Format > RE Engine only** hides the other model files.
   Only files that really start like an RE Engine mesh are listed.
4. **Characters only** (on by default) hides stages, props, weapons and items. A mesh counts as a character when
   it is under `character/ch/`, `character/player/` or `character/bow/`, or is named like `pl2000`, `em0000` or
   `ch05_1000`. These rules follow the folders in the community "Ultimate file list" threads
   (see Credits). Untick it if a mesh you want is missing.

Limits:
- Only the first LOD group of a mesh is read.
- Only the first image and top mip of a texture are decoded; cubemaps and texture arrays are not assembled.
- Meshes whose geometry sits in a separate `streaming/` file are refused with a message.
- RE Engine models are sent to Blender as a converted `.pskx`, so the PSK/PSA add-on is needed for them.

### Unreal Engine

- `.uemodel` (UEFormat versions 4 to 10, plain, GZIP or ZSTD) and ActorX `.pskx` / `.psk`.
- Unencrypted IoStore containers (`.ucas` + `.utoc`) with cooked UE 4.26 style skeletal meshes.
- Unencrypted `.pak` archives, versions 1 to 11 (zlib, gzip, Zstd and Oodle; not LZ4 or encrypted).

### Other

- Wavefront `.obj`, and binary `.fbx` 7.x (meshes, first UV set and bones; no skin weights or animation).

## Send to Blender

**Send to Blender** imports the selected model into the Blender window you already
have open, with the color and normal textures connected. The viewer and finder
work without Blender; you only need what follows for this feature.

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

The quick way: in the app, open **Settings > Blender add-on > Install bridge add-on…**,
pick the Blender version and press **Install**. It shows which versions already have
the bridge and which bridge version, and can update an old copy. Then restart
Blender and tick the add-on. Blender must have been started once so
it has a settings folder. The manual way:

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

JSON files can sit directly in the material folder or in a subfolder of it. A
subfolder named in the model wins (`Materials/Lobby` for `SK_x_Lobby`). Glow
shells and eye overlays start hidden; tick them in the material list to show them. A JSON
is matched to the mesh by its `Name` field, or by its file name if it has none.
Textures are looked up using the game path stored in the JSON, then in `Texture/`
or `Textures/` next to the JSON, one level above it, or next to the model.

## Limits

- UEFormat versions 4 to 10 (plain, GZIP or ZSTD).
- Encrypted pak/IoStore files are not supported, and classic split `.uasset` + `.uexp` packages are not parsed.
- The preview does not reproduce Unreal material graphs (masks, tinting, hair, etc.).
- No animation, morph targets or collision display.

## Credits

- [UEFormat](https://github.com/h4lfheart/UEFormat) by h4lfheart (GPL-3.0): the `.uemodel`
  format. `src/uemodel.rs` was written from its format documentation and Blender importer.
- [io_scene_psk_psa](https://github.com/DarklightGames/io_scene_psk_psa) by DarklightGames (GPL-3.0):
  reference for the ActorX coordinate and bone conventions in `src/psk.rs`.
- RE Engine `.mesh`, `.mdf2` and `.tex` layouts in `src/remesh.rs` and `src/retex.rs` follow the
  Noesis plugin [fmt_RE_MESH](https://github.com/alphazolam/fmt_RE_MESH-Noesis-Plugin) by
  alphaZomega, and for the newer games (RE4, RE9, MH Wilds, Pragmata, etc.) its fork by
  [AzurieWolf](https://github.com/AzurieWolf/fmt_RE_MESH-Noesis-Plugin-AzurieWolf).
- The "Ultimate file list" threads on [Resident Evil Modding](https://residentevilmodding.boards.net)
  (RE2, RE3, RE4R, RE8, RE9 and RE:Verse), whose folder and naming conventions the **Characters only**
  filter follows. Thanks to their contributors.
- [gdeflate](https://crates.io/crates/gdeflate) (bindings to the libdeflate GDeflate code), used for the
  newer RE Engine textures. It needs a C compiler to build.
- [bcdec_rs](https://crates.io/crates/bcdec_rs), the BC1 to BC7 block decoders.
- [CUE4Parse](https://github.com/FabianFG/CUE4Parse) (Apache-2.0): the IoStore layout followed by `src/ucas.rs`.
- [ruzstd](https://crates.io/crates/ruzstd), [flate2](https://crates.io/crates/flate2) and
  [oozextract](https://crates.io/crates/oozextract) for Zstd, zlib/gzip and Oodle decompression.
- Christian Schüler, "Normal Mapping Without Precomputed Tangents": the method used in the
  normal map shader.
- [egui/eframe](https://github.com/emilk/egui) and the other crates listed in `Cargo.toml`.
