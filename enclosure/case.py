"""Agentlight desk case for the Waveshare ESP32-S3-Touch-LCD-5B.

Two printed parts:

* shell - one hollow wedge. It prints standing on its left end, so every
          feature is a straight vertical extrusion and needs no support. The
          display slides in from the right: the glass rides in a channel
          behind 2 mm lips, so nothing screws into the board.
* cap   - closes the right end, with the USB-C opening and the BOOT and RESET
          pinholes. Two M3 x 10 countersunk screws hold it on.

Board dimensions come from Waveshare's STEP model
(ESP32-S3-Touch-LCD-5_Drawing.zip on the product wiki). The 5 and 5B share the
same board and glass. Board frame: x to the right and y up when looking at the
screen, z toward the viewer, origin at the centre of the active area. Print
frame: X and Y are the side profile (X toward the back, Y up), Z runs from the
left end to the right.

Usage:  python case.py [outdir]   (needs build123d)
Writes shell.stl and cap.stl in print orientation, and case.step assembled.
"""

import math
import sys
from pathlib import Path

from build123d import (
    Axis, Circle, Compound, Location, Plane, Polygon, Pos, Rectangle, RectangleRounded, Rot,
    SlotOverall, chamfer, export_step, export_stl, extrude, fillet, offset,
)

# --- design choices ---------------------------------------------------------
ANGLE = 65.0        # screen angle from the desk, degrees (55 to 75)
WALL = 1.3         # two lines with a 0.6 mm nozzle, three with 0.4
LIP = 1.2           # thickness of the lips in front of the glass
OVERLAP = 2.0       # how far the lips reach over the glass border
GAP_Z = 0.25        # glass to lip and to its shelf, front and back
GAP_Y = 0.3         # glass edge to the walls
RAIL_GAP = 0.6      # the standoffs only touch the rails if the screen is pressed
TOP_LEN = 30.0      # length of the top face, front to back
BACK_ANGLE = 80.0   # slope of the back face, from the desk
RIDGE = 8.0         # radius of the top back edge
VENTS = True

# --- board, from the STEP model ---------------------------------------------
GLASS_X = 63.85                      # half width
GLASS_Y0, GLASS_Y1 = -45.20, 42.25   # bottom and top edges
GLASS_FRONT, GLASS_BACK = 4.70, 3.80
LCD_Y1 = 36.01                       # top edge of the LCD
TOUCH_Y0 = -41.40                    # touch layer and its cable, just below the LCD
PCB_BACK = -5.30                     # back face of the circuit board
STANDOFF_Z = -9.30                   # rear faces of the threaded standoffs
USB_Y, USB_Z = -1.96, -6.47          # socket centre; its mouth is at x=61.27
BUTTONS_Y, BUTTON_Z = (-13.32, -21.94), -7.05   # BOOT, RESET; plungers at x=60.27
TERMINAL = (-28.66, 28.74, -27.35, -18.15, -12.30)   # x0 x1 y0 y1 zmin
# The model has only the terminal block's header. Its green screw plug goes in
# from the bottom edge (-y) and sticks out of the header; this is the room
# allowed for it: 11 mm past the header's mouth, 9.5 mm off the board.
PLUG_Y0, PLUG_Z = TERMINAL[2] - 11.0, -14.80

# --- derived ----------------------------------------------------------------
assert 55 <= ANGLE <= 75, "other angles haven't been checked"
S, C = math.sin(math.radians(ANGLE)), math.cos(math.radians(ANGLE))
FRONT = GLASS_FRONT + GAP_Z + LIP
SHELF = GLASS_BACK - GAP_Z - 0.1   # the glass's bevelled back edge sits a little lower
RAIL = STANDOFF_Z - RAIL_GAP
TOP = GLASS_Y1 + GAP_Y + WALL
BODY_Y0 = TOUCH_Y0 - 0.5      # the touch layer reaches just below the LCD
BODY_Y1 = LCD_Y1 + 0.5
HALF = GLASS_X + GAP_Y         # inside half width
LENGTH = 2 * HALF
# Desk level as a linear form in board coordinates: S*y + C*z = DESK. The
# floor clears the bottom of the board and the terminal block's plug.
DESK = min(S * BODY_Y0 + C * RAIL, S * PLUG_Y0 + C * PLUG_Z - 1.0) - WALL
Y_FRONT = (DESK - C * FRONT) / S     # board y of the front bottom edge
SHIFT = C * Y_FRONT - S * FRONT      # print X of that edge, before shifting it to 0
BOSS_R, PILOT_R = 3.0, 1.3


def to_print(y, z):
    return C * y - S * z - SHIFT, S * y + C * z - DESK


def board_2d(sketch):
    """A sketch drawn in board (y, z) -> the print-frame profile."""
    return Pos(-SHIFT, -DESK) * Rot(Z=ANGLE) * sketch


def board_3d():
    """Board frame -> print frame."""
    return Location(Plane(origin=(-SHIFT, -DESK, WALL + HALF), x_dir=(0, 0, 1), z_dir=(-S, C, 0)))


def rect(y0, y1, z0, z1):
    return Pos((y0 + y1) / 2, (z0 + z1) / 2) * Rectangle(y1 - y0, z1 - z0)


def outline():
    p_ft = to_print(TOP, FRONT)
    p_tb = to_print(TOP, FRONT - TOP_LEN)
    back = p_tb[0] + p_tb[1] / math.tan(math.radians(BACK_ANGLE))
    shape = Polygon((0, 0), (back, 0), p_tb, p_ft, align=None)
    for corner, r in ((p_tb, RIDGE), (p_ft, 1.5), ((back, 0), 1.5), ((0, 0), 1.0)):
        v = min(shape.vertices(), key=lambda v: (v.X - corner[0]) ** 2 + (v.Y - corner[1]) ** 2)
        shape = fillet(v, r)
    return shape


def bosses():
    """Two screw columns for the cap: one on the back of the top rail plate,
    one on a pedestal on the floor, behind the terminal block's plug."""
    top = to_print(33.0, RAIL - WALL - BOSS_R + 0.5)
    z = PLUG_Z - 1.0 - BOSS_R
    lift = 4.8                     # room under the countersunk head for the cap's chamfer
    y = (DESK + lift - C * z) / S
    return [top, to_print(y, z)]


def profile():
    out = outline()
    hollow = offset(out, -WALL)
    solid = out - hollow
    # Shelves behind the glass's top and bottom borders, and a rail behind the
    # top standoffs, tied to the outer walls. There's no rail behind the
    # bottom standoffs: the terminal block's plug passes there on the way in.
    inside = [
        rect(BODY_Y1, TOP, SHELF - 1.6, SHELF),
        rect(Y_FRONT - 20, BODY_Y0, SHELF - 1.6, SHELF),
        rect(26.5, TOP, RAIL - WALL, RAIL),
    ]
    for s in inside:
        solid += board_2d(s) & out
    for x, y in bosses():
        solid += (Pos(x, y) * Circle(BOSS_R)) & out
    x, y = bosses()[1]
    solid += Pos(x, y / 2) * Rectangle(2 * BOSS_R, y)       # the floor boss's pedestal
    # The display's cross-section, with clearance, and the room its plug sweeps.
    solid -= board_2d(rect(GLASS_Y0 - GAP_Y, GLASS_Y1 + GAP_Y, SHELF, GLASS_FRONT + GAP_Z))
    solid -= board_2d(rect(BODY_Y0, BODY_Y1, RAIL, SHELF + 0.01))
    solid -= board_2d(rect(PLUG_Y0 - 0.5, TERMINAL[3], PLUG_Z - 0.5, PCB_BACK))
    for x, y in bosses():
        solid -= Pos(x, y) * Circle(PILOT_R)
    return out, solid


def window(x0, x1):
    """The opening in front of the glass, board frame, between x0 and x1."""
    y0, y1 = GLASS_Y0 + OVERLAP, GLASS_Y1 - OVERLAP
    face = Pos((x0 + x1) / 2, (y0 + y1) / 2, GLASS_FRONT) * RectangleRounded(x1 - x0, y1 - y0, 2.5)
    return extrude(face, amount=5)


def shell():
    out, prof = profile()
    body = extrude(prof, amount=LENGTH, dir=(0, 0, 1))
    end = extrude(out, amount=WALL, dir=(0, 0, 1))
    body = Pos(0, 0, WALL) * body + end
    # Soften the edges at the bed end; the cap covers the other end.
    body = chamfer(body.faces().sort_by(Axis.Z)[0].outer_wire().edges(), 0.8)
    body -= board_3d() * window(-GLASS_X + OVERLAP, HALF + 5)
    if VENTS:
        for i in range(6):
            x = -35 + 14 * i
            slot = Plane(origin=(x, TOP - WALL - 1, FRONT - TOP_LEN + 8), x_dir=(1, 0, 0), z_dir=(0, 1, 0))
            body -= board_3d() * extrude(slot * SlotOverall(10, 2.0), amount=WALL + 2)
    return body


def cap():
    out, _ = profile()
    plate = Pos(0, 0, WALL + LENGTH) * extrude(out, amount=WALL, dir=(0, 0, 1))
    plate = chamfer(plate.faces().sort_by(Axis.Z)[-1].outer_wire().edges(), 0.8)
    # A tongue fills the end of the window, so the lip runs right round the glass.
    tongue = window(GLASS_X - OVERLAP + 0.15, HALF + 10)
    keep = Pos(0, 0, GLASS_FRONT + GAP_Z + 0.1) * extrude(
        Pos(HALF + 0.5 - 100, 0) * Rectangle(200, 400), amount=LIP - 0.1)
    tongue = tongue & keep
    part = plate + board_3d() * tongue
    m = board_3d()
    usb = Plane(origin=(HALF - 1, USB_Y, USB_Z), x_dir=(0, 1, 0), z_dir=(1, 0, 0))
    part -= m * extrude(usb * RectangleRounded(13.5, 8.5, 2.0), amount=WALL + 3)
    for y in BUTTONS_Y:
        pin = Plane(origin=(HALF - 1, y, BUTTON_Z), x_dir=(0, 1, 0), z_dir=(1, 0, 0))
        part -= m * extrude(pin * Circle(1.1), amount=WALL + 3)
    for x, y in bosses():        # countersunk M3
        part -= Pos(x, y, WALL + LENGTH - 1) * extrude(Circle(1.7), amount=WALL + 2)
        cone = Pos(x, y, WALL + LENGTH + WALL - 1.6) * extrude(Circle(1.7), amount=1.7, taper=-45)
        part -= cone
    return part


def desk_frame():
    """Print frame -> desk frame (X right, Y back, Z up), for renders."""
    return Location(Plane(origin=(-(WALL + HALF), 0, 0), x_dir=(0, 1, 0), z_dir=(1, 0, 0)))


def cap_for_print(cp):
    """The cap turned outside face down, on the bed."""
    flipped = Rot(Y=180) * cp
    return Pos(0, 0, -flipped.bounding_box().min.Z) * flipped


def main(out_dir):
    out_dir.mkdir(parents=True, exist_ok=True)
    sh, cp = shell(), cap()
    export_stl(sh, str(out_dir / "shell.stl"), tolerance=0.02, angular_tolerance=0.2)
    export_stl(cap_for_print(cp), str(out_dir / "cap.stl"), tolerance=0.02, angular_tolerance=0.2)
    sh.label, cp.label = "shell", "cap"
    export_step(Compound(label="agentlight case", children=[sh, cp]), str(out_dir / "case.step"))
    return sh, cp


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent)
