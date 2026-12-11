"""Receives models from UEModel Previewer and imports them with the UEFormat add-on.

.uemodel files need the UEFormat add-on; .psk and .pskx need the PSK/PSA add-on
(io_scene_psk_psa, version 8.x for Blender 4.5).

Install: Edit > Preferences > Add-ons > (arrow menu) > Install from Disk, pick this
file and enable it. Listens on this computer only (127.0.0.1).
"""

bl_info = {
    "name": "UEModel Viewer Bridge",
    "author": "UEModel Previewer",
    "version": (1, 3, 0),
    "blender": (4, 2, 0),
    "location": "Runs in the background",
    "description": "Import models sent from UEModel Previewer",
    "category": "Import-Export",
}

import json
import queue
import socket
import sys
import threading
from pathlib import Path

import bpy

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
    return bpy.data.images.load(path, check_existing=True)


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

    if color is not None:
        texture = node("ShaderNodeTexImage", -420, 0)
        texture.image = color
        links.new(texture.outputs["Color"], shader.inputs["Base Color"])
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
    return True


def _import(request: dict) -> str:
    model = Path(str(request.get("model", "")))
    suffix = model.suffix.lower()
    if suffix not in {".uemodel", ".psk", ".pskx"} or not model.is_file():
        raise ValueError(f"model file not found: {model}")
    if suffix == ".uemodel":
        if not hasattr(bpy.types, "UF_OT_import_uemodel"):
            raise ValueError("the UEFormat add-on is not enabled in Blender")
    elif not hasattr(bpy.types, "PSK_OT_import_file"):
        raise ValueError("the PSK/PSA add-on (io_scene_psk_psa) is not enabled in Blender")

    if bpy.context.object is not None and bpy.context.object.mode != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")
    objects_before = set(bpy.data.objects)
    materials_before = set(bpy.data.materials)

    if suffix == ".uemodel":
        bpy.ops.uf.import_uemodel(directory=str(model.parent), files=[{"name": model.name}])
    else:
        # ActorX is in centimetres; 0.01 matches the size UEFormat imports at.
        bpy.ops.psk.import_file(filepath=str(model), scale=0.01)

    objects = set(bpy.data.objects) - objects_before
    if not objects:
        raise ValueError("nothing was imported; see Blender's system console")

    # Only new materials, so ones you have already edited are left alone.
    wanted = {name[:63]: maps for name, maps in request.get("materials", {}).items()}
    textured = sum(
        _set_up_material(material, wanted[material.name])
        for material in set(bpy.data.materials) - materials_before
        if material.name in wanted
    )
    return f"Imported {model.stem} into Blender, {textured} material(s) textured."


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
