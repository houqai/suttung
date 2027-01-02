[← Suttung](../README.md)

# Overlay, logs and other switches

## Overlay

Option+Command+1 toggles the performance overlay. `FPS` counts frames the game submits with
`Present`. With VSync off, the game can submit frames faster than macOS displays them. `1% low`
is the frame rate of the slowest 1% of the last 4000 frames, and the graph shows the times of the
last 90 frames. Pauses of a second or more do not count as frames.

Below that are the load and the temperature of the GPU and the CPU, and the memory of the game.
The CPU load is the share of all cores that the game uses. Its temperature is that of the hottest
core where the Mac reports one, or else the mean of all cores. `GUNNLOD_HUD=1` shows the overlay
from the start.

In full screen with VSync off, Suttung draws custom cursors loaded from `.cur` files directly
in the game frame by default. This keeps the macOS pointer still while the mouse moves.
Windowed games and standard Windows pointers use macOS cursors. Set `SUTTUNG_SOFTWARE_CURSOR=0`
to use macOS cursors everywhere.

## Switches

These are variables of the environment. The app has most of them under **Settings**.

`GUNNLOD_RAYS=0` hides ray tracing from programs. Structures for ray tracing can be stored if the program asks
about that before it builds them. `GUNNLOD_KEEP_RAYS=1` makes that work for all of them, which takes more memory.

`GUNNLOD_DUMP=1` prints every shader after its translation. `GUNNLOD_FRAMES=folder` saves one
picture of each second there. `GUNNLOD_TIMES=1` reports what frames cost, once a second,
and late frames with what they waited for. It also names the passes for Instruments.
`GUNNLOD_PASSES=1` lists what each pass of one frame out of 300 draws to, and how much.
`GUNNLOD_MEMORY=1` reports every ten seconds which textures, buffers and heaps fill the memory, with the size that
the program asked for and the one that Metal takes. `GUNNLOD_VIDEO_MB` is how much memory programs are told of.
`SUTTUNG_SOUND=1` reports gaps in the sound, and how much of it was not silent. `MTL_DEBUG_LAYER=1` turns on the checks of Metal itself.
`SUTTUNG_TLS=1` reports negotiated TLS versions, trust errors and the presence of OCSP or
CRL information in the chain, without logging server names or certificate contents.

## Programs that do not start

`SUTTUNG_MISSING=1` prints functions that a program needs and that
do not exist here. With `SUTTUNG_MISSING=survive` such a call returns 0 instead of ending the program.
`SUTTUNG_TRACE=Sleep,TlsGetValue` prints all calls of our functions except the
listed ones, with the thread, four arguments and the caller, and also system calls and exceptions.
`SUTTUNG_TRACE=+GetCursorPos` prints only the listed ones.
`SUTTUNG_WATCH=1` prints where a program reads the process environment block, the lists of modules
or the headers and exports of system DLLs by itself. This is very slow.

Shaders and pipelines are compiled in the background. While a pipeline is not ready, objects that
are drawn in every frame may be missing from a few frames.
