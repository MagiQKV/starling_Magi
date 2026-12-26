# Entities and particles in screen scenes

`DrawContext::draw_scene` draws a `Scene` in a screen, as a guide page or a Ponder scene
shows a structure. A scene of blocks alone is drawn as it always was and keeps nothing. A
scene can also live: mobs standing among its blocks, and particles that live in it. This is
GuideME's living scene: a lit furnace shows its flames and smoke, a campfire smokes, fire
flickers, and dripstone and leaves drip, the way the client's animate tick makes these
particles for blocks near the player.

When a scene block includes a mod block entity, `block_entity_submit` draws it using
a read-only borrow of the supplied entity data (`event.entity.nbt()`, `item_slot`,
`copy_item_slot`) and full-bright lighting. The hook's `pos` is relative to
the scene; it does not identify a block in the client level.
A face whose neighbour lies outside the `i32` coordinate range is not occluded by a scene block.

For a menu screen, use the draw context from `MenuScreen::with_draw(|host, frame, draw| ...)`.
Build a scene in the factory and capture it by value in the draw callback so its state belongs to
one opening. Offset the scene rectangle by `frame.origin` if the scene should follow the panel.

```rust
{{#include ../../../examples/src/client_rendering.rs:draw_living_scene}}
```

## Entities

A `SceneEntity` holds the same `GuiEntity` that `DrawContext::entity` draws: a new entity
of a living type, with optional saved data (a baby, a sheep's colour), or an entity of the
client's level as it is this frame. It is prepared and drawn by that same path: its type's
renderer as in the world (a mod's `register_entity_renderers` renderer in place of the
vanilla model, then the `register_entity_layers` layers), full bright, shaded by face like
the scene's blocks and sorted with them by depth. A layer borrows the
[final body model](model-drawing.md#read-the-final-body-model) as in the world, or receives
`model: None` if a registered replacement drew instead. Scene draws do not run the world
Player or Living Pre/Post hooks. The entity's feet stand at `pos` in the scene's coordinates,
turned by `yaw`, `head_yaw` and `head_pitch` in entity degrees (yaw 0 faces south).

The entity is made for drawing only. It never joins a level and never ticks, and no mod
part's `register_goals` runs for it. Its age is the clock's tick, so the model's idle
animations follow the scene's clock. A scene takes at most 16 entities.

## The scene's clock and its particles

Entities and particles need a clock. The scene keeps its live particles between draws under
the calling mod and `clock.id`: give each scene on your screens its own id; another mod's
id 1 is another scene.

- **A tick ahead** of the last tick the scene ran: the scene runs the ticks in between. On
  each tick the blocks run their animate ticks (if `animate_blocks` is set: 64 picks among
  the scene's own blocks), then the particles move, collide with the scene's blocks and age.
  The particles in `Scene::particles` are added on the first tick run.
- **More than 20 ticks ahead** (a page resumed): the scene starts over from no particles
  and runs only the last 20 ticks, so a frame never stalls.
- **The same tick** again: the scene is paused. Nothing is added and nothing moves.
- **A tick behind**, or changed blocks or entities: the scene starts over with no
  particles.

Each tick's randomness is seeded from the id and the tick, and the picks cover the scene's
blocks, not the view, so the same ticks always give the same picture from any angle. A
scene holds at most 512 live particles, the blocks' own and the mod's together; past that
no new one is added. The particles are drawn facing the viewer and cut off at the box. The
game's Particles option applies, as it does in the world. Scenes make no sound.

At most four scenes with entities or particles animate in one frame. A fifth still draws
its blocks and its last state, but its clock does not advance, and the call returns
`TooManyScenes`.

## Refusals

When `draw_scene` refuses a scene, it draws none of it (but for `TooManyScenes`) and
returns a `SceneError`:

| Error | Cause |
|---|---|
| `Unavailable` | Not a client's drawing |
| `BadView` | A view or box that isn't finite, a scale that isn't positive and finite, or a scene too large to stay in finite GUI coordinates |
| `TooManyBlocks` | More than `SCENE_MAX_BLOCKS` (4096) blocks |
| `TooManyEntities` | More than `SCENE_MAX_ENTITIES` (16) entities |
| `TooManyParticles` | More than `SCENE_MAX_PARTICLES` (512) particles to add at once |
| `TooManyScenes` | Four other scenes animated this frame; the blocks and last state were drawn |
| `BadBlock { index }` | A block state the game doesn't have |
| `UnknownType { index }` | No living entity type by that id, as `DrawContext::entity` refuses it |
| `BadData { index }` | Entity data naming another type, or that doesn't load |
| `NoEntity { index }` | A handle naming no living entity of the client's level |
| `BadEntity { index }` | A position or turn that isn't finite, or a position more than 30 million blocks out |
| `BadParticle { index }` | Particle options, a position or a velocity that isn't finite, or options that name a stack |
| `BadClock` | A partial tick that isn't finite |
| `NoClock` | Entities or particles without a clock |

A scale that isn't positive and finite is refused before the scene is looked at: it keeps no scene, advances no clock and spends none of the frame's four animations.

## Not yet

- Additive (glowing) particle quads and pack (Polytone) particles are not drawn in scenes.
- A scene's blocks have no light, so a block whose animate tick reads light behaves as
  it would in the dark.
