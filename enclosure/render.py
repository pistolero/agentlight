"""Product renders of the case, for the README.

    python check.py BOARD.stp --meshes /tmp/meshes
    blender -b -P render.py -- /tmp/meshes ../docs/screenshot.png images/front.jpg front

Views: front, back, side, assembly (the display and cap pulled out to the right).
"""

import json
import math
import sys

import bpy
from mathutils import Matrix, Vector

MESH, SHOT, OUT, VIEW = sys.argv[sys.argv.index("--") + 1:][:4]
PLACE = json.load(open(f"{MESH}/board.json"))
ANGLE = math.radians(PLACE["angle"])
BOARD = Matrix.Translation(PLACE["board_origin"]) @ Matrix.Rotation(ANGLE, 4, "X")

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.unit_settings.scale_length = 0.001


def material(name, color, rough, metal=0.0, coat=0.0):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    b = m.node_tree.nodes["Principled BSDF"]
    b.inputs["Base Color"].default_value = (*color, 1)
    b.inputs["Roughness"].default_value = rough
    b.inputs["Metallic"].default_value = metal
    b.inputs["Coat Weight"].default_value = coat
    return m


PLASTIC = material("plastic", (0.035, 0.037, 0.042), 0.62)
GLASS = material("glass", (0.004, 0.004, 0.005), 0.04, coat=1.0)
DESK = material("desk", (0.72, 0.71, 0.69), 0.7)


def load(name, mat, matrix=Matrix()):
    bpy.ops.wm.stl_import(filepath=f"{MESH}/{name}.stl")
    ob = bpy.context.selected_objects[0]
    ob.data.materials.append(mat)
    bpy.context.view_layer.objects.active = ob
    bpy.ops.object.shade_smooth_by_angle(angle=math.radians(28))
    ob.matrix_world = matrix @ ob.matrix_world


def screen(matrix):
    """The UI screenshot over the active area, glossy like the glass."""
    bpy.ops.mesh.primitive_plane_add(size=1)
    ob = bpy.context.object
    ob.scale = (109.0, 65.8, 1)
    ob.location = (0, 0, 4.712)
    bpy.ops.object.transform_apply(location=True, scale=True)
    ob.matrix_world = matrix @ BOARD
    m = bpy.data.materials.new("screen")
    m.use_nodes = True
    nt = m.node_tree
    b = nt.nodes["Principled BSDF"]
    b.inputs["Base Color"].default_value = (0, 0, 0, 1)
    b.inputs["Roughness"].default_value = 0.04
    b.inputs["Coat Weight"].default_value = 1.0
    tex = nt.nodes.new("ShaderNodeTexImage")
    tex.image = bpy.data.images.load(SHOT)
    nt.links.new(tex.outputs["Color"], b.inputs["Emission Color"])
    b.inputs["Emission Strength"].default_value = 1.6
    ob.data.materials.append(m)


def light(loc, target, size, power):
    bpy.ops.object.light_add(type="AREA", location=loc)
    lt = bpy.context.object
    lt.data.size, lt.data.energy = size, power
    lt.rotation_euler = (Vector(target) - Vector(loc)).to_track_quat("-Z", "Y").to_euler()


apart = VIEW == "assembly"
display = Matrix.Translation((150, 0, 0)) if apart else Matrix()
load("asm_shell", PLASTIC)
load("asm_cap", PLASTIC, Matrix.Translation((260, 0, 0)) if apart else Matrix())
load("ref_glass", GLASS, display)
screen(display)
bpy.ops.mesh.primitive_plane_add(size=4000, location=(0, 0, -0.01))
bpy.context.object.data.materials.append(DESK)

scene.world = bpy.data.worlds.new("world")
scene.world.use_nodes = True
bg = scene.world.node_tree.nodes["Background"]
bg.inputs["Color"].default_value = (0.9, 0.9, 0.92, 1)
bg.inputs["Strength"].default_value = 0.35

centre = Vector((0, 40, 42))
light((-350, -300, 420), centre, 400, 5.0e6)
light((380, -150, 200), centre, 300, 2.0e6)
light((0, 400, 300), centre, 300, 4.0e6)

loc, lens = {
    "front": ((-250, -330, 190), 62),
    "back": ((300, 330, 210), 62),
    "side": ((-520, 40, 50), 80),
    "assembly": ((560, -430, 300), 45),
}[VIEW]
bpy.ops.object.camera_add(location=loc)
cam = bpy.context.object
cam.data.lens, cam.data.clip_start, cam.data.clip_end = lens, 1, 20000
look = centre + (Vector((120, 0, 0)) if apart else Vector())
cam.rotation_euler = (look - Vector(loc)).to_track_quat("-Z", "Y").to_euler()
if VIEW == "side":
    cam.data.type, cam.data.ortho_scale = "ORTHO", 190
scene.camera = cam

scene.render.engine = "CYCLES"
prefs = bpy.context.preferences.addons["cycles"].preferences
for kind in ("OPTIX", "CUDA", "HIP", "METAL"):
    try:
        prefs.compute_device_type = kind
    except TypeError:
        continue
    prefs.get_devices()
    if any(d.type == kind for d in prefs.devices):
        for d in prefs.devices:
            d.use = d.type == kind
        scene.cycles.device = "GPU"
        break
scene.cycles.samples = 64
scene.cycles.use_denoising = True
scene.render.resolution_x, scene.render.resolution_y = 1400, 960
scene.view_settings.view_transform = "AgX"
scene.view_settings.look = "AgX - Medium High Contrast"
if OUT.lower().endswith((".jpg", ".jpeg")):
    scene.render.image_settings.file_format = "JPEG"
    scene.render.image_settings.quality = 88
scene.render.filepath = OUT
bpy.ops.render.render(write_still=True)
