# `Globals.ScreenSize` follows the target a mod's shader draws into

In vanilla, `Globals.ScreenSize` carries the window/main render target size for world and GUI
rendering (resource-pack lightmap and post-effect passes keep the window-sized `Globals` block,
with post passes reading `SamplerInfo.OutSize` for their own target). On a frame whose
world renders into a scaled target (Resolution Scale, TAA's upscale), Sunrise told the world's
passes the *window's* size instead, so a mod pipeline turning `gl_FragCoord` into a texture
coordinate sampled screen-sized textures (e.g. `WorldDepth`) on the wrong texels (#7199).

Now the world pass's `Globals.ScreenSize` is the world target's size (the scaled one when the world
draws into a target, the window's otherwise) for every world-pass consumer: a `RenderPipeline`'s
GLSL core shaders, `core/rendertype_lines` and the other world core shaders, `frame_graph_setup`
passes and world-stage draws (`RenderLevelStage`), on both the plain and shader-pack routes. The
GUI and HUD keep the window's size, and a frame-graph offscreen pass keeps its own target's size,
as `execute_offscreen_pass` overrides it.

Nothing to change for a mod that already divides by `ScreenSize`; under render scaling the result
now covers `[0, 1]` over the world target rather than over the window. A resource-pack
`core/rendertype_lines` shader drawn in the world at scale 0.5 now sees the world target's size,
so its `LineWidth` is world-target pixels like every other world shader (wider on screen by the
upscale) instead of half that. Sunrise's built-in mod primitive line shader keeps the window
viewport so nominal primitive line widths are unchanged under render scaling.
