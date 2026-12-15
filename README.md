# UEModel Viewer

A Rust desktop app for browsing extracted models, checking their textures and skeletons, and sending selected parts to Blender. You can use the file finder and 3D viewer without Blender.

I made this tool after extracting so many meshes that finding the right one became tedious. I wanted to preview a character, compare parts and check its materials without importing every file into Blender or searching through FModel again.

> I built this app with help from Claude. OpenAI Codex assisted with the cache changes and documentation.

[Supported formats](#supported-formats) · [Viewer controls](#controls) · [Cache settings](#cache-settings) · [Send to Blender](#send-to-blender) · [Credits](#credits)

## Getting started

1. Open **Files** and choose a folder of extracted models. To reuse your FModel export folder, choose **Settings > Default folder > Use FModel's folder**.
2. Search by name and preview a model beside the list. Double-click it to open it in **3D Viewer**.
3. Select a material to inspect its textures. For Unreal exports, keep the material JSON and texture folders in their original relative locations so the viewer can find them.
4. To open a file directly, drop it on the window or choose **Open model**. For Windows file associations, see **Settings > Open model files with this app**.

<details>
<summary>See the Files tab and 3D viewer (screenshots from main)</summary>

![Files tab](https://raw.githubusercontent.com/Acutecorn/Uemodel-Viewer/main/previews/filestab.png)

![3D viewer](https://raw.githubusercontent.com/Acutecorn/Uemodel-Viewer/main/previews/3dviewer.png)

</details>

## Build

Install Rust with Cargo and a C compiler for GDeflate. From the repository root, run either command in PowerShell.

```powershell
cargo run --release --manifest-path .\uemodel_viewer\Cargo.toml
cargo run --release --manifest-path .\uemodel_viewer\Cargo.toml -- "C:\Models\example.uemodel"
```

## Controls

| Action | Input |
|---|---|
| Rotate | Left drag |
| Pan | Right/middle drag, or Shift + drag |
| Zoom | Mouse wheel |
| Reset view | Double click or F |

## Features

- **Find and organize models.** Filter by format, star a selection with **S**, add tags and filter by favorites or tags. **Export CSV…** saves the list with paths, dates, favorites and tags. The library lives in `%APPDATA%\UEModelPreviewer\library.json` on Windows.
- **Inspect geometry.** Select a level of detail (LOD), hide individual materials, and switch between textured, solid, normals, UV checker and vertex color views. Toggle wireframe, backface culling, the floor grid and the reference skeleton.
- **Check materials.** Override color, normal and packed maps by hand. Enable alpha cutout to hide transparent pixels.
- **Assemble characters.** Preview multiple pieces together, inspect bone names and send visible parts to Blender with an optional shared armature.
- **Customize the viewer.** Change colors and backgrounds in **Settings > Appearance**, or choose the RE4 Original, RE4 Remake or Stellar Blade theme.

## Supported formats

| Format | What the viewer reads | Blender import |
|---|---|---|
| UEFormat `.uemodel` | Versions 4–10, plain, GZIP or Zstd | UEFormat |
| ActorX `.psk`, `.pskx` | Meshes and skeletons | PSK/PSA |
| Unreal IoStore `.ucas` + `.utoc` | Supported unencrypted skeletal meshes, materials and textures | PSK/PSA via converted `.pskx` |
| RE Engine `.mesh.<number>` | Meshes with matching `.mdf2` materials and `.tex` textures | PSK/PSA via converted `.pskx` |
| Wavefront `.obj` | Geometry, UVs and normals | Blender OBJ importer |
| Binary `.fbx` 7.x | Geometry, first UV set, material names and bone hierarchy | Blender FBX importer |

Keep both IoStore files together with the same base name. Open the `.ucas` or drop either file on the viewer. If several readable models are available, choose one from the list. The viewer holds the container in RAM so you can open more models from it.

### RE Engine (`.mesh` + `.mdf2` + `.tex`)

Open a `.mesh.<number>` file (drop it on the window or use **Open model**). Put the `.mdf2.<number>` of the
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
have only been checked against built-in tests, so please report any file that does not load.

Supported texture formats include BC1, BC2, BC3, BC4, BC5, BC6H and BC7, plus the common uncompressed formats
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
   read from the `.mesh.NUMBER` of each file (RE2, RE3, DMC5, RE4, RE8 and RE9 are recognized. Any other
   number is listed as Unknown). The files show as `ch05_1000_Body.mesh.RE8` instead of
   `.mesh.2101050001`, and search matches the game name too. **Format > .mesh** hides the other model files.
   Only files that really start like an RE Engine mesh are listed.
4. **Characters only** (on by default) hides stages, props, weapons and items. A mesh counts as a character when
   it is under `character/ch/`, `character/player/` or `character/bow/`, or is named like `pl2000`, `em0000` or
   `ch05_1000`. These rules follow the folders in the community "Ultimate file list" threads
   (see Credits). Untick it if a mesh you want is missing.

#### RE Engine limits
- Only the first LOD group of a mesh is read.
- Only the first image and top mip of a texture are decoded. Cubemaps and texture arrays are not assembled.
- Meshes whose geometry sits in a separate `streaming/` file are refused with a message.
- RE Engine models are sent to Blender as a converted `.pskx`, so the PSK/PSA add-on is needed for them.

## Models in several parts

Some games export a character as separate head, body and hair files. The
viewer can show them together.

- Select the files in the **Files** tab and press **Open in viewer**, or add them
  one by one with **Add to viewer**.
- In the **3D Viewer** tab, **Add parts** picks more files. **Open model** and dropping
  files on the window replace what is shown.
- With two or more parts, a **Parts** list appears. Click a part to edit its
  materials, untick it to hide it, or press ✖ to remove it.
- **Send to Blender** sends the ticked parts together. Each stays a separate mesh.

**Merge skeletons** gives all the parts one armature in Blender, built by bone
name. It can be ticked when the parts' skeletons match. A bone found in two parts
must have the same parent in both, and the parts must share more than a root bone.
A part may have extra bones, such as hair or skirt bones. If the box is greyed
out, the text under it says why. Where a shared bone sits in a different place in
two parts, the first part's position is kept.

Parts are placed where their files put them. The app does not move or attach them.
Materials with the same name in two parts become one material in Blender.

## Bone names and mirroring

- **Bone names** in the 3D Viewer toolbar writes each bone's name next to it. Names
  that would overlap are left out. Zoom in to see more of them.
- **Rename for mirroring (.L/.R)** changes the side markers.
  `Bip001-L-Hand` becomes `Hand.L` and `Bip001-R-Hand` becomes `Hand.R`, so that
  Blender's mirror tools work. It changes the names shown in the viewer and, when
  you press Send to Blender, the bones in Blender (vertex groups follow). A bone
  is left alone if its new name is already taken. The files on disk are never
  changed.
- The two prefixes are in **Settings > Bone names for mirroring**, so other
  games' naming can be used. Use the bundled bridge.
- **Match left/right axes** mirrors the axes of paired bones in Blender so that mirrored poses also match Y and Z rotations. This changes bone orientation while keeping the mesh in place.

## ORM and other packed maps

These pack several values into one image, one per color channel. Select a material
to see which texture was picked and change the channels if needed.

| Texture ends in | Occlusion | Roughness | Metallic |
|---|---|---|---|
| `_ORM` | R | G | B |
| `_MRO`, `_MRA` | B | G | R |
| `_RMA` | B | R | G |
| `_P` and others | - | G | - |

Metallic surfaces can look different under the viewer’s lighting.

## Cache settings

By default, the viewer decodes models and textures in RAM. Previewing a model leaves no decoded files on disk. **Send to Blender** can create temporary `.pskx` and PNG files for formats that need conversion.

Open **Settings > Cache** and check **Enable persistent disk cache** to keep files between sessions. The confirmation dialog shows the folder location and explains how the cache uses disk space. On Windows the folder is `%TEMP%\uemodel_viewer_cache`.

| Setting | RAM | Disk |
|---|---|---|
| **Model decoding** | Parse the source when loading a model | Save decoded geometry and skeleton data for reuse |
| **Texture decoding** | Decode textures in memory | Save decoded texture data for reuse |

The choices are independent and apply to new loads. For example, choose **RAM** for models and **Disk** for textures to reuse decoded textures while reading geometry from the original files. Both modes still need RAM for the active preview.

- With persistence enabled, the app remembers both choices, shows the folder size and keeps Blender export files even if both choices are **RAM**.
- **Clear cache** removes the cache folder. The button is unavailable during a Blender import. Original assets outside the cache folder are unaffected.
- With persistence disabled, the app waits for a pending Blender transfer to finish, then deletes the entire cache folder on normal exit. A crash or forced shutdown can leave files behind.
- Bridge **1.7.1** packs generated textures into Blender so they remain available after cleanup. Update the bridge before relying on this behavior. Save your Blender project to keep the packed images.

## Send to Blender

### Requirements

| Required | Needed for | Version |
|---|---|---|
| [Blender](https://www.blender.org/download/) | Send to Blender | 4.2 or newer |
| [UEFormat](https://github.com/h4lfheart/UEFormat) add-on | `.uemodel` files | Choose a release that supports your export |
| [PSK/PSA](https://github.com/DarklightGames/io_scene_psk_psa) add-on | `.pskx`, `.psk`, RE Engine and IoStore models | Use a release compatible with your Blender version |
| UEModel Viewer Bridge (`blender/uemodel_viewer_bridge.py` in this repository) | All formats | The copy that matches your build of the app |

Install only the importers needed for your formats. OBJ and FBX use Blender's own importers. If you already have the importers, skip to [the bridge](#3-the-bridge).

### 1. UEFormat (for `.uemodel`)

1. Open the [UEFormat releases](https://github.com/h4lfheart/UEFormat/releases) and
   download the Blender add-on `.zip` from the latest release's **Assets**.
2. In Blender, go to **Edit > Preferences > Add-ons**, open the arrow menu in the top
   right and choose **Install from Disk**.
3. Pick the `.zip` (do not extract it) and check that **UEFormat** is ticked.

### 2. PSK/PSA (for `.pskx` / `.psk`)

1. In Blender, open **Edit > Preferences > Get Extensions**, search for `PSK` and install
   **Unreal PSK/PSA**. Blender may ask you to allow online access first.
2. If it is not listed, download a compatible release from the
   [releases page](https://github.com/DarklightGames/io_scene_psk_psa/releases)
   (the add-on `.zip`, not "Source code") and use **Install from Disk** as above.

### 3. The bridge

1. Start your Blender version once so it creates its settings folder.
2. In the viewer, open **Settings > Blender add-on > Install bridge add-on…**. The executable includes the matching bridge.
3. Choose a Blender version. The dialog shows the installed bridge version and offers **Install**, **Update** or **Reinstall**. If Blender is missing, try **Refresh**.
4. Restart Blender and enable **UEModel Viewer Bridge** under **Edit > Preferences > Add-ons**. The bridge runs in the background.

For a manual installation, download [uemodel_viewer_bridge.py](blender/uemodel_viewer_bridge.py) from the same revision as the viewer. In Blender's Add-ons preferences, choose **Install from Disk**, select the Python file and enable the bridge.

### Using it

1. Open Blender.
2. In the app, press **Send to Blender**, or right-click a file in the **Files** tab.

### How the app finds Blender

It does not look for `blender.exe`, and there is no path to set. The app never
starts Blender. The bridge add-on listens on port `47821` of your own computer,
and the app connects to that port. Keep these details in mind.

- Blender must already be open, with the bridge enabled.
- The connection works with installer, Steam and portable builds once the bridge is enabled.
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

- IoStore support covers selected cooked skeletal meshes. Encrypted containers, static meshes and geometry streamed from a separate bulk chunk are unsupported.
- The repository includes a [PAK reader](uemodel_viewer/src/pak.rs), but the viewer cannot open `.pak` archives or classic split `.uasset` and `.uexp` packages directly.
- The FBX preview skips skin weights and animation. ASCII FBX is unsupported.
- Preview lighting approximates game materials. Unreal material graphs, animations, morph targets and collision shapes are outside the current preview.

## Credits

### Format and rendering references

- [UEFormat](https://github.com/h4lfheart/UEFormat) by h4lfheart (GPL-3.0). The format documentation and Blender importer informed the [UEModel reader](uemodel_viewer/src/uemodel.rs).
- [io_scene_psk_psa](https://github.com/DarklightGames/io_scene_psk_psa) by DarklightGames (GPL-3.0). The [ActorX reader and writer](uemodel_viewer/src/psk.rs) follow its coordinate and bone conventions.
- [CUE4Parse](https://github.com/FabianFG/CUE4Parse) (Apache-2.0) provided the layout reference for the [IoStore reader](uemodel_viewer/src/ucas.rs).
- NSACloud's [RE Mesh Editor](https://github.com/NSACloud/RE-Mesh-Editor) provided the reference for [NRRC normal and roughness decoding](https://github.com/NSACloud/RE-Mesh-Editor/blob/main/modules/mdf/blender_nodes_re_mdf.py#L111-L282) and [dielectric mask inversion](https://github.com/NSACloud/RE-Mesh-Editor/blob/main/modules/mdf/blender_re_mesh_mdf.py#L1475-L1479).
- alphaZomega's [fmt_RE_MESH Noesis plugin](https://github.com/alphazolam/fmt_RE_MESH-Noesis-Plugin) and [AzurieWolf's fork](https://github.com/AzurieWolf/fmt_RE_MESH-Noesis-Plugin-AzurieWolf) document the layouts used by the [RE Engine mesh reader](uemodel_viewer/src/remesh.rs) and [material and texture reader](uemodel_viewer/src/retex.rs). The fork covers newer game layouts.
- Contributors to the “Ultimate file list” threads on [Resident Evil Modding](https://residentevilmodding.boards.net) documented folder and naming conventions used by the [character filter](uemodel_viewer/src/regames.rs).
- Christian Schüler's *Normal Mapping Without Precomputed Tangents* describes the method used in the [viewport shader](uemodel_viewer/src/viewport.rs).

### Libraries used by the app

- [egui and eframe](https://github.com/emilk/egui) provide the desktop interface. [glam](https://crates.io/crates/glam) handles 3D math.
- [image](https://crates.io/crates/image) reads and writes images. [bcdec_rs](https://crates.io/crates/bcdec_rs) decodes BC1–BC7 textures. [gdeflate](https://crates.io/crates/gdeflate) provides bindings to the libdeflate GDeflate code used for newer RE Engine textures.
- [ruzstd](https://crates.io/crates/ruzstd), [flate2](https://crates.io/crates/flate2) and [oozextract](https://crates.io/crates/oozextract) handle Zstd, zlib/GZIP and Oodle compression formats.
- [Serde](https://serde.rs/) and [bincode](https://crates.io/crates/bincode) serialize decoded data for the optional disk cache.

See [Cargo.toml](uemodel_viewer/Cargo.toml) for direct dependencies and [Cargo.lock](uemodel_viewer/Cargo.lock) for the versions used by this build.
