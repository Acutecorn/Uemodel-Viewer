"""Receives models from UEModel Previewer and imports them with the UEFormat add-on.

.uemodel files need the UEFormat add-on; .psk and .pskx need the PSK/PSA add-on
(io_scene_psk_psa, version 8.x for Blender 4.5).

Install: Edit > Preferences > Add-ons > (arrow menu) > Install from Disk, pick this
file and enable it. Listens on this computer only (127.0.0.1).
"""

bl_info = {
    "name": "UEModel Viewer Bridge",
    "author": "UEModel Previewer",
    "version": (1, 7, 2),
    "blender": (4, 2, 0),
    "location": "Runs in the background",
    "description": "Import models sent from UEModel Previewer",
    "category": "Import-Export",
}

import json
import queue
import re
import socket
import sys
import threading
from pathlib import Path

import bpy
from mathutils import Vector

HOST = "127.0.0.1"
PORT = 47821  # must match src/bridge.rs
MAX_REQUEST = 1 << 20
IMAGE_EXTENSIONS = {".png", ".jpg", ".jpeg", ".tga", ".bmp", ".webp"}

_requests: queue.Queue = queue.Queue()
_stop = threading.Event()
_server: socket.socket | None = None
_thread: threading.Thread | None = None


def _reply(connection: socket.socket, ok: bool, message: str) -> None:
    try:
        connection.sendall((json.dumps({"ok": ok, "message": message}) + "\n").encode())
    except OSError:
        pass  # the app was closed while we were importing
    finally:
        connection.close()


def _read_request(connection: socket.socket) -> dict:
    """One line of JSON. Anything else, such as a web page's HTTP request, is refused."""
    connection.settimeout(5)
    data = b""
    while b"\n" not in data:
        chunk = connection.recv(65536)
        if not chunk or len(data) + len(chunk) > MAX_REQUEST:
            raise ValueError("incomplete or oversized request")
        data += chunk
        if not data.startswith(b"{"):
            raise ValueError("not a bridge request")
    request = json.loads(data.split(b"\n", 1)[0])
    if request.get("app") != "uemodel-viewer":
        raise ValueError("not a bridge request")
    return request


def _serve(server: socket.socket) -> None:
    while not _stop.is_set():
        try:
            connection, _ = server.accept()
        except TimeoutError:
            continue
        except OSError:
            return
        try:
            # bpy may only be touched from the main thread, so just queue it.
            _requests.put((connection, _read_request(connection)))
        except (OSError, ValueError, AttributeError):
            connection.close()


def _image(path: str | None):
    if not path or Path(path).suffix.lower() not in IMAGE_EXTENSIONS or not Path(path).is_file():
        return None
    image = bpy.data.images.load(path, check_existing=True)
    if "uemodel_viewer_cache" in Path(path).parts and not image.packed_file:
        image.pack()
    return image


def _make_transparent(material) -> None:
    """For parts hidden in the app, such as glow shells. Nothing is deleted."""
    material.use_nodes = True
    shader = next(n for n in material.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
    shader.inputs["Alpha"].default_value = 0.0
    material.surface_render_method = "BLENDED"
    material.diffuse_color[3] = 0.0


def _set_up_material(material, maps: dict) -> bool:
    if maps.get("hidden"):
        _make_transparent(material)
        return False
    color = _image(maps.get("color"))
    normal = _image(maps.get("normal"))
    packed = _image(maps.get("packed"))
    if color is None and normal is None and packed is None:
        return False

    material.use_nodes = True
    nodes, links = material.node_tree.nodes, material.node_tree.links
    shader = next(n for n in nodes if n.type == "BSDF_PRINCIPLED")

    def node(kind: str, x: int, y: int):
        new = nodes.new(kind)
        new.location = (shader.location.x + x, shader.location.y + y)
        return new

    base_output = None
    if color is not None:
        texture = node("ShaderNodeTexImage", -420, 0)
        texture.image = color
        base_output = texture.outputs["Color"]
        links.new(base_output, shader.inputs["Base Color"])
        if maps.get("alpha_cutout"):
            links.new(texture.outputs["Alpha"], shader.inputs["Alpha"])
        else:
            # Unreal often stores other data in alpha; keep it away from the color.
            color.alpha_mode = "CHANNEL_PACKED"

    if normal is not None:
        normal.colorspace_settings.name = "Non-Color"
        normal.alpha_mode = "CHANNEL_PACKED"
        texture = node("ShaderNodeTexImage", -1060, -340)
        texture.image = normal
        # Unreal normal maps are DirectX style: Blender needs green inverted.
        split = node("ShaderNodeSeparateColor", -760, -340)
        invert = node("ShaderNodeMath", -580, -400)
        invert.operation = "SUBTRACT"
        invert.inputs[0].default_value = 1.0
        join = node("ShaderNodeCombineColor", -400, -340)
        normal_map = node("ShaderNodeNormalMap", -220, -340)
        links.new(texture.outputs["Color"], split.inputs["Color"])
        links.new(split.outputs["Red"], join.inputs["Red"])
        links.new(split.outputs["Green"], invert.inputs[1])
        links.new(invert.outputs["Value"], join.inputs["Green"])
        links.new(split.outputs["Blue"], join.inputs["Blue"])
        links.new(join.outputs["Color"], normal_map.inputs["Color"])
        links.new(normal_map.outputs["Normal"], shader.inputs["Normal"])

    if packed is not None:
        packed.colorspace_settings.name = "Non-Color"
        packed.alpha_mode = "CHANNEL_PACKED"
        texture = node("ShaderNodeTexImage", -720, -20)
        texture.image = packed
        split = node("ShaderNodeSeparateColor", -420, -300)
        links.new(texture.outputs["Color"], split.inputs["Color"])
        outputs = [split.outputs["Red"], split.outputs["Green"], split.outputs["Blue"], texture.outputs["Alpha"]]
        # Occlusion is left out: the Principled shader has no input for it.
        for key, socket_name in (("roughness", "Roughness"), ("metallic", "Metallic")):
            if maps.get(key) in (0, 1, 2, 3):
                links.new(outputs[maps[key]], shader.inputs[socket_name])

        # R2Client character masks are not ORM: red bypasses material color
        # modifications. Preserve the red signal in an editable neutral mix.
        emission_base = base_output
        bypass = maps.get("base_color_mask")
        if bypass in (0, 1, 2, 3):
            split.label = "Character mask: R bypass / G roughness / B metallic"
            if base_output is not None:
                modify = node("ShaderNodeMixRGB", -650, 260)
                modify.label = "Base color modification (neutral by default)"
                modify.blend_type = "MULTIPLY"
                modify.inputs[0].default_value = 1.0
                modify.inputs[2].default_value = (1, 1, 1, 1)
                links.new(base_output, modify.inputs[1])
                mix = node("ShaderNodeMixRGB", -240, 260)
                mix.label = "Base color bypass mask"
                links.new(outputs[bypass], mix.inputs[0])
                emission_base = modify.outputs[0]
                links.new(modify.outputs[0], mix.inputs[1])
                links.new(base_output, mix.inputs[2])
                links.new(mix.outputs[0], shader.inputs["Base Color"])

        # The compiled material multiplies base color by EmissiveTint.rgb,
        # EmissiveIntensity and the mask alpha. Never turn alpha into opacity.
        emission = maps.get("emission")
        if emission in (0, 1, 2, 3):
            tint = maps.get("emission_tint")
            multiply = node("ShaderNodeVectorMath", -240, -650)
            multiply.operation = "MULTIPLY"
            multiply.label = "Emissive tint × intensity"
            multiply.inputs[0].default_value = (1, 1, 1)
            if emission_base is not None:
                links.new(emission_base, multiply.inputs[0])
            multiply.inputs[1].default_value = tint if tint is not None else (0, 0, 0)
            links.new(multiply.outputs["Vector"], shader.inputs["Emission Color"])
            links.new(outputs[emission], shader.inputs["Emission Strength"])
    return True


def _check_model(part: dict) -> Path:
    """Everything that can be known before importing, so a bad part imports nothing."""
    model = Path(str(part.get("model", "")))
    suffix = model.suffix.lower()
    if suffix not in {".uemodel", ".psk", ".pskx", ".obj", ".fbx"} or not model.is_file():
        raise ValueError(f"model file not found: {model}")
    if suffix == ".obj":
        if not (hasattr(bpy.ops.wm, "obj_import") or hasattr(bpy.ops.import_scene, "obj")):
            raise ValueError("this Blender has no OBJ importer; enable it in Preferences > Add-ons")
    elif suffix == ".fbx":
        if not hasattr(bpy.ops.import_scene, "fbx"):
            raise ValueError("the FBX importer is not enabled in Blender (Preferences > Add-ons > Import-Export: FBX format)")
    elif suffix == ".uemodel":
        if not hasattr(bpy.types, "UF_OT_import_uemodel"):
            raise ValueError("the UEFormat add-on is not enabled in Blender")
    elif not hasattr(bpy.types, "PSK_OT_import_file"):
        raise ValueError("the PSK/PSA add-on (io_scene_psk_psa) is not enabled in Blender")
    return model


def _import_part(model: Path, materials: dict) -> tuple[list, int]:
    """Import one file. Returns its new objects and how many materials got textures."""
    if bpy.context.object is not None and bpy.context.object.mode != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")
    objects_before = set(bpy.data.objects)
    materials_before = set(bpy.data.materials)

    suffix = model.suffix.lower()
    if suffix == ".uemodel":
        bpy.ops.uf.import_uemodel(directory=str(model.parent), files=[{"name": model.name}])
    elif suffix == ".obj":
        # Blender 3.x ships import_scene.obj, 4.x wm.obj_import.
        if hasattr(bpy.ops.wm, "obj_import"):
            bpy.ops.wm.obj_import(filepath=str(model))
        else:
            bpy.ops.import_scene.obj(filepath=str(model))
    elif suffix == ".fbx":
        bpy.ops.import_scene.fbx(filepath=str(model))
    else:
        # ActorX is in centimetres; 0.01 matches the size UEFormat imports at.
        bpy.ops.psk.import_file(filepath=str(model), scale=0.01)

    objects = [o for o in bpy.data.objects if o not in objects_before]
    if not objects:
        raise ValueError("nothing was imported; see Blender's system console")

    # Only new materials, so ones you have already edited are left alone.
    wanted = {name[:63]: maps for name, maps in materials.items()}
    textured = 0
    for material in set(bpy.data.materials) - materials_before:
        # Blender numbers a name that is already taken: "MI_Body.001".
        name = material.name if material.name in wanted else re.sub(r"\.\d{3}$", "", material.name)
        if name in wanted:
            textured += _set_up_material(material, wanted[name])
    return objects, textured


def _only_active(obj) -> None:
    bpy.ops.object.select_all(action="DESELECT")
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj


def _merge_armatures(armatures: list) -> int:
    """Join them into the first one, matching bones by name. Returns its bone count."""
    base, others = armatures[0], armatures[1:]
    known = {bone.name for bone in base.data.bones}
    parents = {}  # of the bones the other parts add
    for other in others:
        added = {b.name: b.parent.name if b.parent else None for b in other.data.bones if b.name not in known}
        parents.update(added)
        # Joining would keep a second copy of a bone as "name.001".
        _only_active(other)
        bpy.ops.object.mode_set(mode="EDIT")
        edit_bones = other.data.edit_bones
        for bone in [b for b in edit_bones if b.name in known]:
            edit_bones.remove(bone)
        bpy.ops.object.mode_set(mode="OBJECT")
        known.update(added)

    # Meshes that follow a joined armature have to follow the first one instead.
    # Where they are is noted first: joining deletes their parents.
    bpy.context.view_layer.update()
    children = {o: o.matrix_world.copy() for o in bpy.data.objects if o.parent in others}
    modifiers = [m for o in bpy.data.objects for m in o.modifiers if m.type == "ARMATURE" and m.object in others]

    bpy.ops.object.select_all(action="DESELECT")
    for armature in armatures:
        armature.select_set(True)
    bpy.context.view_layer.objects.active = base
    bpy.ops.object.join()

    for child, world in children.items():
        child.parent = base
        child.parent_type = "OBJECT"
        child.matrix_parent_inverse.identity()
        child.matrix_basis = base.matrix_world.inverted() @ world
    for modifier in modifiers:
        modifier.object = base

    _only_active(base)
    bpy.ops.object.mode_set(mode="EDIT")
    edit_bones = base.data.edit_bones
    for name, parent in parents.items():
        if parent is not None and name in edit_bones and parent in edit_bones:
            edit_bones[name].parent = edit_bones[parent]
    bpy.ops.object.mode_set(mode="OBJECT")
    return len(base.data.bones)


def _rename_bones(armatures: list, rule: dict) -> tuple[int, int]:
    """Bip001-L-Hand -> Hand.L, so that Blender can mirror. Returns (renamed, skipped)."""
    left, right = str(rule.get("left", "")), str(rule.get("right", ""))
    renamed = skipped = 0
    for armature in armatures:
        names = {bone.name for bone in armature.data.bones}
        for bone in list(armature.data.bones):
            old = bone.name
            new = None
            for prefix, suffix in ((left, ".L"), (right, ".R")):
                if prefix and old.startswith(prefix) and len(old) > len(prefix):
                    new = old[len(prefix):] + suffix
                    break
            if new is None:
                continue
            if new in names:
                # Blender would call it "Hand.L.001", which mirrors nothing.
                skipped += 1
                continue
            bone.name = new  # vertex groups follow the bone
            names.discard(old)
            names.add(new)
            renamed += 1
    return renamed, skipped


_SIDE_PATTERNS = (
    # Hand.L, Bn_Shape_Wrist_L, Bn_Twist_Bip001_L_Forearm, Bn_FEye_L1
    (re.compile(r"(?<=[._\-])L(?=$|[._\-]|\d)"), "R"),
    (re.compile(r"(?<=[._\-])R(?=$|[._\-]|\d)"), "L"),
    # LHandWeaponSocket
    (re.compile(r"^L(?=[A-Z])"), "R"),
    (re.compile(r"^R(?=[A-Z])"), "L"),
)
_POSITION_TOLERANCE = 0.02  # metres; Unreal skeletons are rarely exactly symmetric


def _other_side(name: str):
    """The name this bone's mirror would have, or None. Only the last match counts."""
    for pattern, replacement in _SIDE_PATTERNS:
        matches = list(pattern.finditer(name))
        if matches:
            m = matches[-1]
            return name[: m.start()] + replacement + name[m.end():]
    return None


def _flip_x(vector):
    return Vector((-vector.x, vector.y, vector.z))


def _align_mirror_axes(armature) -> tuple[int, int]:
    """Make the skeleton symmetric, so that Blender's X mirror also mirrors the
    Y and Z rotations. Returns (pairs fixed, centre bones fixed).

    Pose mirroring negates a bone's local Y and Z rotation, which is only right
    when the right bone's axes are the left bone's axes mirrored across X. Some
    skeletons have the right side rolled a half turn off. The left side is kept
    and the right side is made to match; the mesh does not move.
    """
    _only_active(armature)
    bpy.ops.object.mode_set(mode="EDIT")
    bones = armature.data.edit_bones
    done = set()
    pairs = centres = 0
    for left in list(bones):
        other = _other_side(left.name)
        right = bones.get(other) if other else None
        if right is None or left.name in done or right.name in done or left == right:
            continue
        # The left-hand side is the one with the larger X.
        if left.head.x < right.head.x:
            left, right = right, left
        if (right.head - _flip_x(left.head)).length > _POSITION_TOLERANCE:
            continue  # not really a pair
        y_axis = left.y_axis
        z_axis = left.z_axis
        length = left.length
        head = _flip_x(left.head)
        right.head = head
        right.tail = head + _flip_x(y_axis) * length
        right.align_roll(_flip_x(z_axis))
        done.update((left.name, right.name))
        pairs += 1

    # Bones on the middle: their local X has to be the world X.
    for bone in bones:
        if bone.name in done or abs(bone.head.x) > _POSITION_TOLERANCE or _other_side(bone.name):
            continue
        y_axis = bone.y_axis
        if abs(y_axis.x) > 0.3 or bone.length < 1e-6:
            continue
        sign = 1.0 if bone.x_axis.x >= 0 else -1.0
        bone.align_roll(Vector((sign, 0.0, 0.0)).cross(y_axis))
        centres += 1
    bpy.ops.object.mode_set(mode="OBJECT")
    return pairs, centres


def _import(request: dict) -> str:
    parts = request.get("parts") or [request]
    models = [_check_model(part) for part in parts]

    textured = 0
    armatures = []
    for number, (model, part) in enumerate(zip(models, parts)):
        try:
            objects, count = _import_part(model, part.get("materials", {}))
        except Exception as error:
            if number == 0:
                raise
            raise ValueError(f"{model.name} failed after {number} part(s) were imported: {error}") from error
        textured += count
        armatures += [o for o in objects if o.type == "ARMATURE"]

    what = models[0].stem if len(models) == 1 else f"{len(models)} parts"
    message = f"Imported {what} into Blender, {textured} material(s) textured."
    if request.get("merge_skeletons") and len(armatures) > 1:
        bones = _merge_armatures(armatures)
        message += f" Skeletons merged ({bones} bones)."
        armatures = armatures[:1]  # the others were joined into it
    rule = request.get("rename_bones")
    if rule:
        renamed, skipped = _rename_bones(armatures, rule)
        message += f" {renamed} bone(s) renamed for mirroring."
        if rule.get("align_axes"):
            fixed = [_align_mirror_axes(a) for a in armatures]
            message += f" Axes made symmetric: {sum(f[0] for f in fixed)} pairs, {sum(f[1] for f in fixed)} middle bones."
        if skipped:
            message += f" {skipped} left alone because the new name was taken."
    return message


def _process_requests() -> float:
    """Runs on Blender's main thread, from a timer."""
    while not _requests.empty():
        connection, request = _requests.get()
        try:
            windows = bpy.context.window_manager.windows
            if windows:
                with bpy.context.temp_override(window=windows[0]):
                    message = _import(request)
                    bpy.ops.ed.undo_push(message="Import from UEModel Previewer")
            else:
                message = _import(request)
            _reply(connection, True, message)
        except Exception as error:  # report it to the app instead of only the console
            _reply(connection, False, str(error).strip())
    return 0.2


def register() -> None:
    global _server, _thread
    _stop.clear()
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    if sys.platform == "win32":
        # Otherwise a second Blender could silently share the port.
        server.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
    else:
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        server.bind((HOST, PORT))
        server.listen()
    except OSError as error:
        server.close()
        print(f"UEModel Viewer Bridge: port {PORT} is busy (another Blender open?): {error}")
        return
    server.settimeout(0.5)
    _server = server
    _thread = threading.Thread(target=_serve, args=(server,), daemon=True)
    _thread.start()
    bpy.app.timers.register(_process_requests, persistent=True)


def unregister() -> None:
    global _server, _thread
    _stop.set()
    if bpy.app.timers.is_registered(_process_requests):
        bpy.app.timers.unregister(_process_requests)
    if _thread is not None:
        _thread.join(timeout=2)
    if _server is not None:
        _server.close()
    _server = _thread = None
