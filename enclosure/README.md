# Desk case

A one-piece desk case for the Waveshare ESP32-S3-Touch-LCD-5B. The display slides in from the right, and a small cap closes the end. Nothing screws into the board.

![The case on a desk, showing the Agentlight screen](images/front.jpg)

> **This version hasn't been printed yet.** The first print showed that Waveshare's 3D model of the board leaves out the green plug on the terminal block, and the plug caught on a rib inside. This version removes that rib and leaves room for the plug. It's checked against the model for clearances, the whole way in.

## What you need

| Part | Notes |
|---|---|
| `shell.stl` | The case. Prints standing on its left end, about 80 × 86 × 130 mm |
| `cap.stl` | Closes the right end. Has the USB-C opening |
| 2 × M3 × 10 mm countersunk screws | Hold the cap. They cut their own thread |
| 4 small rubber feet | Optional, but they stop it sliding when you tap it |

## Printing

- **PLA, PETG or PCTG.** Black or charcoal blends with the glass border.
- **Print both parts as they're exported,** with no supports and no brim. The shell stands on its left end; every feature runs straight up, so nothing overhangs. The cap prints outside face down.
- **Use thick layers:** 0.24 mm with a 0.6 mm nozzle, or 0.2 mm with a 0.4 mm nozzle. The walls are 1.3 mm, so infill settings hardly matter.
- **Expect about 1 h 50 min.** On a Creality K1 Max with a 0.6 mm nozzle and 0.24 mm layers, the shell takes about 1 h 41 min and the cap 8 min, using about 68 g of filament.

## Assembly

![The display slides into the open right end, and the cap closes it](images/assembly.jpg)

1. **Slide the display in.** With the USB cable unplugged, hold the display glass forward, with the USB socket toward the open right end. Feed the glass's top and bottom edges into the two channels behind the lips, and push it gently all the way to the left end. The green plug on the terminal block can stay in. If it catches, look for a blob or string inside a channel rather than forcing it.
2. **Add weight if you like.** The hollow behind the display has room for coins or steel washers. Tape or glue them to the floor at the back so they don't rattle. About 100 g makes it noticeably steadier.
3. **Fit the cap.** Its small tongue fills the end of the window, so the lip runs right round the glass. Fix it with the two M3 screws.
4. Stick the feet under the corners and plug the USB-C cable in through the cap.

## Ports

![The back of the case: the cap on the right has the USB-C opening, two pinholes and two screws](images/back.jpg)

- **USB-C** is in the cap on the right, seen from the front. A right-angle cable looks tidiest.
- **BOOT and RESET** are the two pinholes below it: BOOT above, RESET below. Press them with a paperclip.
- **The microSD slot, battery connector, battery switch and green terminal block are inside** and can't be reached with the case closed.
- **Vent slots** on top let warm air out.

## Changing the design

`case.py` is the source. It needs Python and [build123d](https://github.com/gumyr/build123d) (`pip install build123d`). Edit the settings at the top, then run:

```sh
python case.py      # writes shell.stl, cap.stl and case.step here
```

- `ANGLE` is the screen angle from the desk, from 55 to 75°.
- `WALL` is the wall thickness. 1.3 mm is two lines with a 0.6 mm nozzle; use 1.8 mm for a stiffer case.
- `GAP_Z` and `GAP_Y` set how loosely the glass sits in its channel.
- `VENTS = False` leaves out the vent slots.
- `PLUG_Y0` and `PLUG_Z` set the room left for the terminal block's plug, which Waveshare's model doesn't include.

After changing anything, check the result against Waveshare's model of the board, from [`ESP32-S3-Touch-LCD-5_Drawing.zip`](https://files.waveshare.com/wiki/ESP32-S3-Touch-LCD-5/ESP32-S3-Touch-LCD-5_Drawing.zip):

```sh
python check.py ESP32-S3-Touch-LCD-5_asm.stp
```

It reports any overlap between the parts, how close each board part comes to the case, whether the display can still slide in, downward-facing surfaces that might need support, and a rough tipping estimate. `render.py` makes the pictures here, in Blender.

`case.step` holds both parts assembled, for remixing in other CAD software.

## How it was checked

- **Board fit:** the display slides in without touching anything. That was checked with Waveshare's model at 5 mm steps, the whole way in.
  - In place, the glass has 0.25 mm of clearance in its channel.
  - Every other part has at least 0.5 mm.
  - The top standoffs only touch their rail if you press the screen hard.
  - Waveshare's model leaves out the terminal block's green screw plug. The case leaves room for a plug that sticks out up to 11 mm past the block and up to 9.5 mm off the board, with 1 mm to spare. Those sizes are estimates, not measurements.
- **Printability:** both parts are single, watertight solids, and print without supports.
- **Angles:** the design builds cleanly at every angle from 55 to 75°.
- **Stability:** with the display, it weighs about 225 g. A press at the very top edge of the screen needs about 1.8 N to tip it backward, and a press mid-screen about 4.9 N. That's enough for normal taps. These figures come from estimated weights.

The following haven't been tested on a real print:

- Whether the terminal block's plug fits the room left for it
- How smoothly the glass slides along 13 cm of channel
- How well the cap screws hold
- Whether your USB plug fits the opening
