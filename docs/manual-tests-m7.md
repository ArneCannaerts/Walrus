# Manual tests: M7 (the scene editor)

Things only a person at the PC can check. Build first:

```powershell
cargo build --release -p walrus-host -p walrus-studio
```

Run `target\release\walrus-studio.exe` (add `--sandbox <folder>` to keep
everything in a scratch folder). Open the **Library** page.

## Making and opening scenes

1. **New scene...**, pick *Digital clock*, name it, **Create and edit**. The
   editor opens with the clock drawn on the canvas and the layers listed on the
   left.
2. Back in the library, a scene card has an **Edit** button; it reopens the
   scene. Closing the editor with unsaved changes asks what to do.

## Canvas

3. Click a layer on the canvas: it is outlined with four corner handles, a
   round rotate handle above it and a cross at its pivot. Click empty space:
   nothing is selected. Shift-click adds to the selection.
4. Drag a layer: it follows the pointer. **Undo** puts it back in one step,
   however long the drag was. Hold Shift while dragging: it moves on one axis.
5. Drag the round handle: the layer turns around its pivot; with Shift it
   snaps to 15 degrees. Drag a corner: it scales; with Shift it keeps its
   proportions.
6. Select a layer *inside a scaled or rotated group* (click in the layer list)
   and drag it: it still follows the pointer exactly.
7. Mouse wheel zooms around the pointer, middle-button drag pans, **Fit view**
   returns. Arrow keys nudge the selection by a pixel, by ten with Shift.
8. Lock a layer (square in the layer list): it can no longer be picked on the
   canvas, but can still be selected in the list. Hide one (dot): it vanishes
   from the preview.
9. While dragging, the picture may trail behind the outline a little. If it
   trails badly on a scene with large pictures, tell me: the preview can be
   moved to the real graphics card (ADR 0010).

## Layers

10. Drag a layer in the list above or below another: the order changes on the
    canvas. Drag it onto a group (the whole row lights up): it goes into the
    group. Undo reverses each.
11. Select two layers (Shift-click), **Group** (Ctrl+G): they are in a new
    group where the front one was. **Ungroup** (Ctrl+Shift+G) dissolves it; a
    group that has been moved, scaled or masked refuses, saying why.
12. Right-click a layer: rename, duplicate, bring forward, send back, ungroup,
    delete. Double-click a name to rename it.

## Properties and animation

13. Select a text layer: change the text, size, colour, weight and alignment
    in the panel; the canvas follows as you type. Each edit is one Undo.
14. Click the diamond beside **Position** (it fills in at the current time),
    move the time slider to 2 s, drag the layer on the canvas: a second
    diamond appears on the timeline. Press **Play**: it moves between the
    keyframes and the time loops. Right-click the diamond: *Stop animating*.
15. Select nothing: the panel edits the canvas size, its presets and the
    background colour.

## Masks

16. Select a picture or rectangle, **Add mask > Ellipse**: the layer is now cut
    to an ellipse and the mask is outlined in orange with two handles. Drag
    the centre handle to move the mask and the corner handle to resize it.
17. Add a **Linear fade** and set *Combine* to *Intersect*: the layer fades out
    along the line; drag its two points. Add a **Sweep** to a ring clock's
    layer to see an arc.
18. Reorder and remove masks with the buttons in their section.

## Widgets, pictures, packages

19. **Add > Clock or widget...**: pick *Analog clock*, choose colours, **Add to
    the scene**. It appears centred and selected; Undo removes it, together
    with its data sources.
20. **Add > Picture or video...**, or drop a picture on the window: it is
    copied into the scene's `assets` folder and appears on the canvas.
21. **Scene > Export as .walrus file...**, then in the library **Import
    .walrus...** with that file: a copy of the scene is in the library, with
    its pictures. Importing it again makes a second copy with a new name.
22. Try importing a `.zip` that is not a package: it says it is not one and
    nothing appears in the library.
23. **Use as wallpaper** saves the scene and sets it on the monitors chosen in
    the library's *Clicking Set changes* box; the wallpaper changes within a
    second.

## Memory

The studio is a separate program from the host; the host is unchanged in M7,
so its memory is as measured at the end of M6.
