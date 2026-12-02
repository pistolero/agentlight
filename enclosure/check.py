"""Check the case against Waveshare's model of the board.

    python check.py ESP32-S3-Touch-LCD-5_asm.stp [--meshes DIR]

The STEP file is in ESP32-S3-Touch-LCD-5_Drawing.zip on Waveshare's wiki.
Reports overlap between the printed parts, how close every board part comes
to them, whether the display can slide in, downward-facing surfaces in print
orientation, and a rough tipping estimate. --meshes also writes desk-frame
meshes and board.json for render.py.
Importing the board takes about 30 s and 700 MB of memory; the whole check
takes about 10 minutes.
"""

import argparse
import itertools
import json
import math
from pathlib import Path

import numpy as np
from build123d import Box, Location, Pos, export_stl, import_step

import case


def volume(shape):
    return sum(s.volume for s in shape.solids()) if shape else 0.0


def leaves(node, path=()):
    kids = list(node.children or ())
    if not kids:
        yield path + (node.label,), node
    for k in kids:
        yield from leaves(k, path + (node.label,))


def board_box(node):
    """Axis-aligned box of a part in board coordinates, without moving its geometry."""
    bb = node.bounding_box()
    loc = node.parent.global_location
    pts = [(loc * Location(p)).position for p in itertools.product(
        (bb.min.X, bb.max.X), (bb.min.Y, bb.max.Y), (bb.min.Z, bb.max.Z))]
    return [min(p.X for p in pts), min(p.Y for p in pts), min(p.Z for p in pts),
            max(p.X for p in pts), max(p.Y for p in pts), max(p.Z for p in pts)]


def box(x0, y0, z0, x1, y1, z1, grow=0.0):
    return Pos((x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2) * Box(
        x1 - x0 + 2 * grow, y1 - y0 + 2 * grow, z1 - z0 + 2 * grow)


def downward(name, shape):
    """Surfaces facing down more than 46 degrees from vertical, off the bed."""
    verts, tris = shape.tessellate(0.05, 0.3)
    v = np.array([(p.X, p.Y, p.Z) for p in verts])
    t = np.array(tris)
    a, b, c = v[t[:, 0]], v[t[:, 1]], v[t[:, 2]]
    cross = np.cross(b - a, c - a)
    area = np.linalg.norm(cross, axis=1) / 2
    nz = cross[:, 2] / np.maximum(2 * area, 1e-12)
    centre_z = (a[:, 2] + b[:, 2] + c[:, 2]) / 3
    sel = (nz < -0.72) & (centre_z > v[:, 2].min() + 0.05)
    print(f"  {name}: {area[sel].sum():.0f} mm2 facing down (short bridges over holes are fine)")


def stability(desk, to_desk):
    s, c = math.sin(math.radians(case.ANGLE)), math.cos(math.radians(case.ANGLE))
    # Rough masses: PLA at the given solid fraction; the board, glass and LCD
    # weigh about 160 g.
    parts = [(shape.volume / 1000 * 1.24 * fill, shape.center()) for _, shape, fill in desk]
    parts.append((160.0, (to_desk * Location((0, -2, -2))).position))
    mass = sum(m for m, _ in parts)
    y = sum(m * p.Y for m, p in parts) / mass
    pivot = max(shape.bounding_box().max.Y for _, shape, _ in desk) - 4   # rear feet
    weight = mass / 1000 * 9.81
    print(f"weight about {mass:.0f} g")
    for label, by in (("top edge of the screen", 32.9), ("middle of the screen", 0.0)):
        q = (to_desk * Location((0, by, case.GLASS_FRONT))).position
        arm = s * q.Z + c * (q.Y - pivot)
        print(f"  a press at the {label} tips it backward above {weight * (pivot - y) / arm:.1f} N")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("step")
    ap.add_argument("--meshes", type=Path)
    args = ap.parse_args()
    shell, cap = case.shell(), case.cap()
    parts = (shell, cap)
    m = case.board_3d()                                  # board frame -> print frame
    to_desk = case.desk_frame()
    desk = [("shell", to_desk * shell, 0.92), ("cap", to_desk * cap, 0.95)]

    print(f"printed parts overlap: {volume(shell & cap):.3f} mm3")

    board = import_step(args.step)
    close, sliding = [], []
    for path, node in leaves(board):
        bb = board_box(node)
        probe = m * box(*bb, grow=0.5)
        sweep = m * box(*bb[:3], 200, *bb[4:])           # its path in from the right
        near = any(volume(p & probe) > 1e-6 for p in parts)
        blocked = volume(shell & sweep) > 1e-3
        if not (near or blocked):
            continue
        for solid in node.solids():
            g = node.parent.global_location * solid
            close.append((min(p.distance_to(m * g) for p in parts),
                          sum(volume(p & (m * g)) for p in parts), path[-1]))
            if blocked:   # its box catches; check the real shape along the way in
                worst = max(volume(shell & (m * (Pos(dx, 0, 0) * g))) for dx in range(0, 136, 5))
                sliding.append((worst, path[-1]))
    # The terminal block's screw plug isn't in the model: check the room allowed for it.
    x0, x1, y0 = case.TERMINAL[0], case.TERMINAL[1], case.TERMINAL[2]
    plug = box(x0, case.PLUG_Y0, case.PLUG_Z, x1, y0, case.PCB_BACK)
    name = "terminal block plug (estimated; not in the model)"
    close.append((min(p.distance_to(m * plug) for p in parts),
                  sum(volume(p & (m * plug)) for p in parts), name))
    sweep = box(x0, case.PLUG_Y0, case.PLUG_Z, 200, y0, case.PCB_BACK)
    sliding.append((volume(shell & (m * sweep)), name))

    print("board parts within 0.5 mm of the case:")
    for dist, over, name in sorted(close):
        flag = "  OVERLAP" if over > 1e-3 else ("  tight" if dist < 0.15 else "")
        print(f"  {dist:6.3f} mm  {name}{flag}")
    bad = [n for w, n in sliding if w > 1e-3]
    print("sliding in from the right:", "blocked by " + ", ".join(bad) if bad else "clear")

    print("print orientation:")
    downward("shell", shell)
    downward("cap", case.cap_for_print(cap))
    stability(desk, to_desk * m)

    if args.meshes:
        args.meshes.mkdir(parents=True, exist_ok=True)
        for name, shape, _ in desk:
            export_stl(shape, str(args.meshes / f"asm_{name}.stl"), tolerance=0.02, angular_tolerance=0.2)
        glass = [to_desk * m * (n.parent.global_location * s)
                 for p, n in leaves(board) if p[-1] == "50H-800480-TP" for s in n.solids()]
        export_stl(glass[0], str(args.meshes / "ref_glass.stl"), tolerance=0.1, angular_tolerance=0.5)
        pos = (to_desk * m).position
        json.dump({"board_origin": [pos.X, pos.Y, pos.Z], "angle": case.ANGLE},
                  open(args.meshes / "board.json", "w"))


if __name__ == "__main__":
    main()
