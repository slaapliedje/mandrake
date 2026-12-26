# Rendering (mandrake-view, mandrake-render, and the client's frame)

The client draws the world with wgpu: Vulkan, Metal or DX12 natively, and WebGPU in a browser.
The default look reproduces the original 1.8.5 engine's **software renderer**. `--sampling linear`
gives its **OpenGL renderer** instead. Every picture comes from the game's own tags: `.256`
collections, `mesh`, `geom`/`mode`, `scen`, `unit`. Generated art is not allowed, with three named
exceptions: the height fog's shader noise, the enhanced water's generated waves and surface
effects, and a fixed dither on the water's output against colour banding.

**Frame budget (a project goal):** 240 fps, which is **4 ms for a whole frame** (simulation, CPU
build, GPU, present). Give new rendering work its frame time as a share of that, and measure it with
`--frame-budget` (below).

## Crates

### mandrake-view: the GPU-free half

`crates/mandrake-view` depends only on `mandrake-common`, `mandrake-math`, and `mandrake-tag`, and
has no wgpu. It holds the geometry, camera and draw-order rules as plain data, so they can be tested
without a GPU. Callers import these modules directly from `mandrake_view::*`.

| Module | Contents |
|---|---|
| `camera` | `Mat4`, `Camera` (`view_proj_matrix`, `screen_ray`, `interpolate`, `engine_view`), `CameraState`, `ObserverController` and `ObserverPhysics` (the original game's observer motion: move, turn, orbit, zoom presets), `myth_observer` (its constants, `ZOOM_PRESETS`, `ObserverAxes`) |
| `landscape` | `LandscapeTexels`: the landscape colour map shaded on the CPU, with no lights or normals (texel = shading table[shade, colour index]). Also stains (blood, footprints, scorch: `apply_stain`), shadow overlays, and `rebuild_regions`/`PixelRect` for partial re-uploads |
| `billboard` | `BillboardInstance` (one sprite quad), `select_sprite_view` (choosing the sprite of the 8 or more directions), atlas packing (`atlas_layout`, `pack_shelves`), and the original draw order (`order_for_sprite_pass`, `category4_steps`, `sprite_category_steps`, `place_sprites_in_engine_view`) |
| `selection` | Selection frames, health and mana bars, and the band rectangle, in screen pixels (`selection_frame_rect`, `vitality_bar`, `selection::state`, `selection::band`) |
| `view_region` | Which cells and objects are in view this frame (`ViewRegion`, `build_view_region`, `walk_region`) |
| `media` | Water ("media") behaviour: surface wobble (`MediaWobble`), clipping sprites at the surface, reflection tints |
| `mesh_pick` | `pick_ground`: the ground point under the cursor, picked as the original does over its sorted triangles |
| `water` | GPU-free enhanced water data (`bed`, `grid`, `light`, `settings::WaterSettings`, `wind`) |
| `model_surfaces` | Rules for 3D-model surfaces: category-2 polygons, reflections (`reflection_triangles`), `WorldFrame` conversion |
| `model` | `ModelVertex`, `TranslucentDrawList` |
| `projectile` | Projectile fade and bobbing, and `VelocityQuad` (arrows drawn along their velocity) |
| `connector` | Fence and rope strips between scenery objects |
| `interface_bitmap` | Software 2D drawing into dialog bitmaps (`InterfaceArt`, `draw_bitmap_from_sequence`) |
| `interface_picture` | `InterfacePicture`, `MenuCanvas`, `InterfaceLayer`, `InterfaceFilter` (`Sharp`, `Nearest`, `Linear`, `Lanczos2`, `Fsr1`) |
| `canvas_fit` | `CanvasFit`: fits a menu canvas into the window |
| `rotation` | `port_model_matrix`: converts the original game's 3x3 fixed-point model matrix to a 4x4 |
| `m3` | Myth III GPU-free skeletal skinning (`skinning`), `glli`/`loli` lighting (`lighting`), terrain/detail/lightmap builders (`terrain`), water parameters (`water`), ground-sprite scatter (`grsp`), client-side 6-DOF ragdoll physics (`ragdoll/{corpse_grid,instance,math,props,rig,solver}`), and math (`math`); see [myth3.md](myth3.md) |

"Category" numbers (2, 4, ...) are the original engine's render categories. Category 2 is
landscape-coplanar model polygons. Category 4 is reflections of sprites and models in water.

### mandrake-render: the GPU half

`crates/mandrake-render` (wgpu). The main types are re-exported at the crate root:

| Type | File | Role |
|---|---|---|
| `TerrainRenderer` | `pipeline.rs` | Landscape and occluder pipelines, scene uniforms, detail textures. `render_terrain_media`, `render_terrain_dry`, `render_terrain_occluders`, `update_uniforms` |
| `TerrainMesh` | `mesh.rs` | Landscape mesh from the `mesh` tag (`from_mesh_tag`), LOD blocks, water vertices (`update_media`). `mesh_ripple.rs` rebuilds LOD blocks when cell heights change |
| `ModelRenderer`, `ModelMesh` | `model.rs` | 3D models from `geom`/`mode`: `render`, `render_depth_only`, `render_category2`, `render_reflection_triangles`, `render_sprite_triangles`, plus translucent batches (`TranslucentBatch`) |
| `BillboardRenderer`, `TextureAtlas` | `billboard.rs` | Instanced sprite quads from one atlas (`upload_instances`, `render_range`, `render_reflections`, `render_interface_range`), plus `replace_frames_from_cell` for incremental HD atlas upgrades across shards without disturbing earlier shards |
| `FireShading`, `FireUniforms`, `FireEmber`, `FireDistortion` | `fire.rs` | Opt-in HDR fire and explosion enhancement pipeline (`--fire enhanced`): `Rgba16Float` fire buffer, soft depth feathering, embers/colored sparks, heat-haze shimmer, refractive shockwave ripples, 4-level color-preserving Dual-Kawase bloom, and filmic composite |
| `PointLightShadowAtlas`, `PointShadowPipelines`, `PointLightShadowUniforms` | `point_shadow.rs` | Shared 4-face point-light shadow atlas (`POINT_SHADOW_FACE_SIZE = 256`, up to `MAX_SHADOWED_POINT_LIGHTS = 6` lights) casting real-time shadows from terrain, models, and alpha-tested billboards |
| `SunShadowMap`, `SunShadowFrustum`, `SunShadowConfig`, `SunShadowBounds`, `SunShadowUniforms` | `sun_shadow.rs` | Camera-fitted orthographic directional sun shadow map (`SUN_SHADOW_MAP_SIZE = 4096` native / `2048` wasm32, clamped to device limits) with contact-hardening PCSS soft shadows (`sun_softness`) and off-screen caster stability |
| `GtaoPass`, `GtaoConfig`, `GtaoUniforms`, `AoQuality` | `gtao.rs` | Opt-in half-resolution depth-only Ground-Truth Ambient Occlusion (`--ao off|low|high`, default `off`, unified via `GtaoPass::prepare_slot`) with cross-bilateral depth-aware blur and multiplicative scene composite (`Off` allocates zero GPU targets) |
| `OverlayRenderer` | `overlay.rs` | HUD and dialog bitmaps (`OverlayImage`, `OverlayLayer`) |
| `InterfaceScaler` | `interface_scale.rs` | Draws the interface into a logical-size layer and scales it to the window (`composite`, `composite_content`, `composite_into`). Holds the FSR1 and Lanczos-2 passes |
| `InterfacePresenter`, `MenuCanvasGpu` | `interface_present.rs` | Draws an `InterfacePicture` from the dialogs |
| `DrawInterface`, `InterfaceFrame` | `interface_frame.rs` | The trait a front end's GPU half implements (see [interface.md](interface.md)) |
| `SceneScaleTarget` | `scene_scale.rs` | Off-screen 3D scene target for `--resolution-scale` (resamples 3D world while keeping HUD/menus native) |
| `FrameCanvas` | `frame_canvas.rs` | Shared per-frame off-screen canvas/depth target helper |
| `GrowableGpuBuffer`, `OffscreenTarget` | `gpu_buf.rs` | Limit-checked power-of-two GPU buffer growth (`device.limits()` enforcement, alignment) and unified off-screen colour/interface/depth targets with readback |
| `ScreenFade` | `screen_fade.rs` | The fade to and from black |
| `ReflectionEdge` | `reflection_edge.rs` | Mask for `--reflection-soft-edge` |
| `SceneUniforms` | `uniforms.rs` | The shared uniform block, group 0 binding 0 in every shader |
| `detail::LandscapeDetail`, `detail::DetailTextures` | `detail.rs` | A plugin's detail textures (`dmap`/`dtex`), plus `allocate_empty` and `upload_layer` for per-layer GPU array streaming |
| `upload_budget` | `upload_budget.rs` | Priority-bucketed GPU upload scheduler (`UploadPriority`, `UploadBudgetConfig`, `BudgetedUploadQueue`, `StreamingStats`, `DrainReport`, `drain_within_budget`, `drain_all`; defaults `4.0 MiB` / `32` uploads / `0.75 ms` per frame) |
| `water::WaterShading`, `water::SharedWaterPipelines` | `water/` | Enhanced and low-tier water (below); `SharedWaterPipelines` caches compiled water pipelines across map loads |
| `rife46` | `rife46.rs` | GPU compute pipeline for TFL locomotion sprite interpolation (RIFE v4.6) |

`SceneUniforms` holds:

- `view_proj` and `camera_pos`;
- `render_params`: `[sampling mode, sprite filter mode, viewport w,
  viewport h]`;
- `fog`, `fog_height` and `fog_motion` (the height fog);
- `ambient_tint`, `light_params` and `lights` (real-time point lights; up to `MAX_LIGHTS = 16`
  active lights, supporting positive emitters and negative/subtractive darkness lights).

It is built with `SceneUniforms::from_camera(..)` followed by the `with_*` builders.

Myth III's skeletal 3D models, directional shadow maps, multi-layer detail terrain, water, and 3D
selection rings live in the sibling crate `mandrake-m3-render` (with shaders in
`crates/mandrake-m3-render/shaders/m3_*.wgsl`), built on `mandrake-render` and `mandrake-view::m3`.
See [myth3.md](myth3.md).

### Shaders (`crates/mandrake-render/shaders/`)

The shaders are WGSL. Most of them are concatenated with `fog.wgsl` through
`concat!(include_str!(..))`.

| Shader | Entry points | What it draws |
|---|---|---|
| `terrain.wgsl` (+ `fog.wgsl`) | `vs_main`/`fs_main`, `vs_detail`/`fs_detail` | Landscape. `software_landscape` reproduces the software renderer's two-pixel filtered spans. Bicubic and sharp modes apply only while the texture is magnified |
| `occluder.wgsl` | `vs_main`, `vs_tfl_bucket` | Depth only: each landscape triangle at its farthest corner's depth, less a fixed bias, so sprites are hidden by terrain the way the original's are |
| `model.wgsl` (+ fog) | `vs_main`, `vs_reflection`, `fs_main`, `fs_media_display` | 3D models and their reflections |
| `billboard.wgsl`, `billboard_atlas_single.wgsl`, `billboard_atlas_multi.wgsl` (+ fog) | `vs_main`, `vs_interface`, `fs_main`, `fs_interface`, `fs_reflection_soft` | Sprites (single-atlas and multi-atlas variants), the interface's rectangles, reflections |
| `media_scatter.wgsl` | | GPU scatter/update helper for dynamic media/water terrain vertices |
| `fog.wgsl` | `height_fog_factor`, `fog_patch` | The original's depth fog, and the height fog with drifting value-noise patches (a named exception) |
| `overlay.wgsl` | | HUD and dialog bitmaps |
| `interface_scale.wgsl` | | Sharp, nearest, linear and Lanczos-2 scaling of the interface layer |
| `fsr1.wgsl` | `fs_easu`, `fs_rcas` | AMD FidelityFX Super Resolution 1 (MIT), for cutscenes |
| `reflection_edge.wgsl`, `reflection_edge_fade.wgsl` | | Dry-shore mask and edge fade for soft reflection edges |
| `fire_sprite.wgsl`, `fire_embers.wgsl`, `fire_distort.wgsl`, `fire_post.wgsl` | | Enhanced fire (`--fire enhanced`): HDR fire/magic billboards, velocity-stretched embers and sparks, heat-haze and shockwave distortion, color-preserving Dual-Kawase bloom and filmic composite |
| `point_shadow_depth.wgsl` | | Depth-only shadow-caster shader shared by `PointLightShadowAtlas` and `SunShadowMap` (terrain, models, and alpha-tested billboards) |
| `gtao.wgsl`, `gtao_blur.wgsl`, `gtao_apply.wgsl` | `fs_main`, `fs_blur_h`, `fs_blur_v` | Half-resolution horizon-based GTAO using `textureLoad` on scene depth + analytical Interleaved Gradient Noise, separable 5-tap depth-aware blur, and full-resolution bilateral upsample composite |
| `water*.wgsl` (`water.wgsl`, `water_low_{bed,surface,vs_surface}.wgsl`, `water_header_*.wgsl`, `water_{waves,bed,bed_detail,bed_media,column,fetch,fft,grid,light,non_physical,refl_half,ripples,shore,simple,ssr,surface,types,vs_bed,vs_surface,wet,wet_terms,billboard}.wgsl`) | | Split lazy per-stage/header shaders for `--water enhanced` (3D FFT + Gerstner displaced surface, hybrid shore-concentric waves, bed optics & caustics, 128x128 GPU Stockham choppy FFT cascades, half-resolution SSR + heightfield reflections, Kelvin wakes, stochastic foam) and lightweight `--water low` (`water_low_*.wgsl`) |
| `scene_uniforms.wgsl`, `filter_helpers.wgsl`, `rife46.wgsl` | | Shared uniform/filter includes and RIFE v4.6 sprite interpolation compute shader |

The world is drawn into an **sRGB view** of the surface texture. The terrain shaders convert the
texels with `srgb_to_linear` first, so that the bytes stored match the original's palette values.
Sprites, reflections and the interface are blended into a second, **non-sRGB view** of the same
texture (`window_surface::SurfaceFormats`: `scene` and `interface`). In the code that second view
is named "interface", but world sprites draw into it too.

## The client's frame

`ClientApp` (`crates/mandrake-client/src/app/mod.rs`) is one loaded map. World-rendering GPU state,
landscape stain uploads (`LandscapeUpload`), water/media sync, scenery/model sync, and world pass
encoding live in **`Myth2RenderRig`** (`crates/mandrake-client/src/myth2_rig.rs`), shared across
interactive window rendering (`app/render.rs`), headless single-frame screenshots
(`headless_render.rs`), and headless video capture (`headless_video.rs`). Each frame,
`ClientApp::render_frame` (`app/render.rs`) runs these steps:

1. **Simulation and input**: `update_physics_and_simulation` (`app/tick.rs`). See
   [client.md](client.md#ticks-and-frames) for the tick loop and the interpolation fraction.
2. **Acquire** the surface texture.
3. **View and world assembly** (`Myth2RenderRig::render_world_frame` / `prepare_and_encode_world`):
   `region_view::frame_view_parts` finds the cells in view from the interpolated render camera.
   Local projectile surfaces, lightning, dynamic animating scenery torches
   (`lighting::extract_torch_lights_into`), and fire/explosion lights (`lighting::collect_scene_lights`
   and `fire_fx::collect_fire_effects`) are collected next.
4. **Uniforms**: `render_passes::world_uniforms` builds `SceneUniforms` from the camera, sampling,
   fog (`fog::MapFog::apply`) and lighting. Then `TerrainRenderer::update_uniforms` runs.
5. **Water and landscape changes**: `Myth2RenderRig::sync_media` updates the water wobble once per
   local tick, and `update_water_frame` updates `WaterShading` when enhanced water is on.
6. **Sprites**: static scenery billboards (built at load and updated incrementally per marker via
   `Myth2RenderRig::refresh_static_scenery`), dynamic scenery, units, projectiles and effects.
   `world_view::myth2::drawn_world` maintains a persistent `Arc<WorldView>` in `DrawnWorldCache`
   (using `FxHashMap`/`FxHashSet`) from the sim through the interpolated object history.
   `world_assembly::myth2_sprites` turns it into `WorldSprites { billboards, order, shadows }`, in
   the original's draw order.
7. **Uploads**: changed landscape rectangles (stains, footprints) upload through `LandscapeUpload`
   into a `GrowableGpuBuffer` staging buffer. Billboard instances, category-2/reflection batches,
   translucent models, and (with `--fire enhanced`) fire embers/distortions upload next.
8. **World passes**: `render_passes::encode_world` (below), followed by `FireShading::encode` when
   `--fire enhanced` is active and `SceneScaleTarget` resample when `--resolution-scale` is not 100%.
9. **Interface**: the HUD, the overhead map and the overlays, then the open dialogs
   (`DrawInterface::draw`), then `ScreenFade`. After that come the screenshot readback if one was
   asked for, `queue.submit` and `present`.

### World passes (`render_passes::encode_world`)

0. **Shadow passes (when lighting/shadows are active)**: `PointLightShadowAtlas` renders up to 6
   shadowed dynamic point lights (4-face depth atlas), and `SunShadowMap` renders the directional
   sun orthographic shadow map before the main world passes.
1. **Scene pass** (clears colour and depth): category-2 model polygons, then the landscape under
   the water (`render_terrain_media`, or the enhanced water's `render_bed`). In Myth II when
   `can_merge_scene_opaque_pass` holds (no separate category-4 or off-screen water split needed),
   the scene and opaque passes merge into one render pass to cut pass overhead.
2. **Category 4**: reflections of sprites and models in water, merged in the original order
   (`category4_steps`) with no depth test. With `--reflection-soft-edge`, the `ReflectionEdge` mask
   is drawn first. With enhanced water, the reflections go into the water's reflection layer and
   the submerged copies into a second layer.
3. **Enhanced water only**: when `WaterShading::uses_offscreen_layers` is active (`physical = true`
   under `--water enhanced`), the dry and wet terrain draws run first and half-resolution
   `(linear_rgb, ndc_depth)` scene colour/depth is packed (`capture_ssr_scene`), followed by the
   surface and bed seen from below (`render_under_with_category4`).
4. **Opaque**: the water's surface-depth draw (plus dry and wet terrain when `uses_offscreen_layers`
   is off, including `--water low`), the opaque models, and the dry landscape (`render_terrain_dry`).
5. **GTAO (optional, `--ao low|high`)**: `GtaoPass` reads opaque scene depth at half resolution,
   applies a separable bilateral depth blur, and darkens terrain crevices and opaque model bases
   (including TFL opaque 3D model surfaces + `category2` bridge depth and M3-in-M2 `"M3-in-M2 Main Pass"`
   terrain/models) before any billboards, translucent models, enhanced fire, or Myth III water
   render (preventing dark halos on sprites and particles). Zero passes or targets run when `--ao off`.
6. **Sprite occluder pass** (clears depth): model depth (`render_depth_only`) and the landscape
   occluders.
7. **Sprite display pass**: billboard runs (split by atlas and team-colour cache), translucent
   model triangles and interface rectangles, in `SpriteStep` order. When `can_merge_sprite_passes`
   holds in Myth II, the sprite occluder and display passes merge into one render pass.

`PassRule` selects the Myth II or The Fallen Lords variant of these passes.

### Setup per window and per map (`app/gpu.rs`, `myth2_rig.rs`)

`ClientApp::attach_gpu` creates `Myth2WorldPipelines` **once per window** and builds a
`Myth2RenderRig` per loaded map, sharing pipelines across map loads. At map load the rig builds:

- the terrain mesh (`map_load::build_terrain_mesh`);
- the sprite atlas (`sprite_manager::ClientSpriteManager::build`, which decodes every sprite the
  map needs, plus optional `d256` high-res sprites when `--hd-sprites on`; with `--async-streaming on`,
  base `.256` frames are ready immediately while HD `d256` collections decode in background chunks
  and replace frames shard-by-shard within the per-frame upload budget);
- optional landscape detail textures (`map_load::load_landscape_detail` with automatic detail-pack
  conflict resolution via `map_load::enhancement_packs_for_plugins` or `--enhancement-packs`;
  with `--async-streaming on`, `DetailTextures::allocate_empty` stages the array texture and
  `AssetStreamer` decodes/uploads one layer at a time before attaching to `TerrainRenderer`);
- the static scenery billboards and static torch lights (`lighting::extract_static_torch_lights`);
- the shaded landscape texels with static shadows (resolving optional swap-in `.256` landscape
  colormaps via `landscape_override::resolve_effective_landscape` in precedence order `[water.map.*]`
  when enhanced water is active, `[lighting.map.*]` when `--lighting` is not `off`, then stock
  `mesh.landscape_tag` while keeping `mesh.landscape_tag` intact for `dmap` lookup and applying
  optional `neutral_landscape_shading` grayscale desaturation to `mesh.landscape_shading`);
- the enhanced water (and its river bed if on) and `FireShading` (if `--fire enhanced`).

When `--async-streaming` is disabled (`off`) or in `--headless` / screenshot runs, pending
streaming decodes and GPU uploads are drained synchronously before rendering so headless captures
always reflect every detail texture and HD sprite on frame 1. When enabled in interactive windows,
background worker threads (`crates/mandrake-client/src/asset_stream/{mod,detail,hd_sprites,m3}.rs`,
with chunked frame-stepped fallback on `wasm32`) decode `LandscapeDetail`, `d256` HD sprite
collections, and Myth III
`M3DetailTextures` / `TxstBindGroupCache` entries with generation-token cancellation on map transitions,
while `BudgetedUploadQueue` bounds each interactive frame's GPU writes to `stream_budget_mb`
(`0.5..=64.0 MiB`, default `4.0 MiB`) within the 4 ms frame budget without procedural placeholders.

`window_surface::create_window_surface` tries the backends in order. `handle_surface_error`
reconfigures the surface when it is lost or outdated.

## Sampling and filters

- `--sampling software|linear` (`ui_scale::Sampling`, default `software`). `software` uses mip
  level 0 only and draws sprites and models unfiltered, with the landscape's two-pixel spans.
  `linear` is the original OpenGL renderer: `GL_LINEAR` filtering and mip chains. Some defaults
  follow this flag (`args::fog_mode`, `args::reflection_soft_edge_enabled`): `linear` means the
  original depth fog and hard reflection edges.
  In `mandrake_render`, the type `TextureSampling` has a `#[default]` of `Linear`. The client always sets
  it explicitly.
- `--sprite-filter linear|sharp|nearest|lanczos2` changes only magnified sprites.
- `--ui-filter` (`UiFilter`) scales the interface. `--cutscene-filter` (`CutsceneFilter`) scales
  cutscenes, and FSR1 is available only there.
- **3D resolution scale.** By default (`--resolution-scale 100`) the world draws at the window's
  full resolution. Setting `--resolution-scale` (`25..=200` or `0.25..=2.0`) renders the 3D scene
  into an off-screen `SceneScaleTarget` and resamples bilinearly while keeping the 2D HUD and menus
  at native resolution.

### Interface scale

`ui_scale::UiScale { window, logical, factor, zoom }`. With `--ui-scale native` (the default), the
interface is drawn at the window's resolution, as in the original. A zoom level (1, 1.25, 1.5,
1.75, 2, 2.5, 3 or 4, or Ctrl +/-) draws the HUD and dialogs into a smaller logical layer that
`InterfaceScaler` scales up. The zoom is lowered while the window can't hold a 640x480 interface.
The level is saved as `ui_zoom` in `mandrake.toml` (and syncs an existing `ui_scale` key in place so
the change persists across restarts).

## Fog

`crates/mandrake-client/src/fog.rs` (`MapFog`) and `fog_config.rs` (settings, see
[configuration.md](configuration.md#height-fog-fog)).

- `--fog engine` draws the original fog, a veil by depth: `exp(-density * depth)`.
- `--fog on` (the default with software sampling) draws a height fog. It falls off exponentially
  with height along the eye ray and is broken into drifting patches by two layers of value noise
  computed in the shader. This noise is one of the three named exceptions to the art rule. The patch
  clock runs on wall time in a window. A headless frame uses `--fog-time`, or the tick's time, so a
  given frame is reproducible.
- `--fog off` draws no fog.

## Lighting, point-light shadows & directional sun

`lighting.rs` + `lighting/projectiles.rs`, on by default (`--lighting off` disables it). The
original maps are lit in their textures, so maps listed in `[lighting]` (shipped, unified plugin
preset sidecars, or `mandrake.toml`) or forced with `--lighting-darkness` /
`--lighting-ambient-color` get an ambient tint and real-time lighting:

- **Dynamic point lights (`MAX_ACTIVE_LIGHTS = 16`):** prioritized around the camera focus from
  fire/magic projectiles and lightning (`lighting/projectiles.rs`, `ProjectileLightingConfig`),
  explosions and detonations, static torches and braziers (`lighting::extract_static_torch_lights`),
  and dynamic animating scenery (`lighting::extract_torch_lights_into`). Supports daytime colored
  bounce (`DAYTIME_BOUNCE_SCALE`), negative/subtractive darkness lights (void/shadow spells draining
  light in their RGB channels), and transient global ambient darkening/tinting pulses on major magic
  blasts (`blast_ambient_darkness`, `blast_ambient_color`, `blast_ambient_lifetime`).
- **Real-time point-light shadows (`mandrake_render::point_shadow`, `point_shadow_depth.wgsl`):**
  up to `MAX_SHADOWED_POINT_LIGHTS = 6` lights render 4 horizontal shadow faces
  (`POINT_SHADOW_FACE_SIZE = 256`) per frame into `PointLightShadowAtlas`, with sphere/frustum
  culling (`sphere_intersects_point_light`, `sphere_intersects_point_shadow_face`) and self-shadow
  skip masks (`BILLBOARD_SHADOW_SKIP_MASK`). Myth III shares the same atlas architecture via
  `mandrake_m3_render::point_shadow::M3PointShadowRenderer`.
- **Directional sun lighting & cast shadows (`mandrake_render::sun_shadow`, `lighting::DirectionalSun`):**
  per-map or preset `sun_elevation`, `sun_azimuth`, `sun_color`, `sun_intensity`,
  `sun_shadow_strength`, and `sun_softness` activate `SunShadowMap` — a high-resolution
  orthographic shadow map (`SUN_SHADOW_MAP_SIZE = 4096` native, `2048` wasm32, clamped by
  `clamped_sun_shadow_map_size`) whose frustum (`SunShadowFrustum`, `SunShadowBounds`) fits the
  visible camera ground region while extending along the sun direction so off-screen casters remain
  stable. Terrain, models, and sprites filter shadows with contact-hardening PCSS (9-tap Golden-Angle
  Vogel blocker/umbra search with early-outs for both open sunlit terrain and deep interior umbra +
  24-tap Gaussian-tapered Vogel PCF scaled by world blocker distance, or fast 9-tap contact PCF when
  `sun_softness = 0.0`), Rayleigh sky-tinted shadow fill (`sun_sky_shadow_tint`), gentle daylight
  highlight compression, broadside sun irradiance + two-lobe zenith sky-dome and warm ground-bounce
  fill on 3D architectural models, and smoothstep contact-AO attenuation of duplicate baked
  `OverlayMode::Darken` sprite drop-shadows in both Myth II and TFL.
- **Night Brightness (`lighting::apply_night_brightness`):** live ambient brightness adjustment
  (`-50%` to `+100%`, `[` / `]` hotkeys, `--night-brightness`, or launcher Display tab controls) that
  brightens or darkens night-map ambient light while keeping dynamic point lights and cast shadows
  active.

## Ambient occlusion (`--ao`)

`mandrake_render::gtao::GtaoPass` adds opt-in depth-only half-resolution Ground-Truth Ambient Occlusion
(`--ao off|low|high`, or `[display] ao`, default `off`) across Myth II, TFL, and Myth III:

- **Zero procedural art:** horizon integration samples only the rendered scene `Depth32Float`
  buffer via `inv_proj`, reconstructing minimum-depth-difference view normals and using analytical
  Interleaved Gradient Noise for per-pixel slice/step jitter (`Low`: 2 directions × 2 steps;
  `High`: 4 directions × 3 steps).
- **Clean pass placement:** executes immediately after opaque terrain and opaque 3D models and
  before sprite occluders, billboards, translucent skeletal models, enhanced fire, and Myth III
  water/effects so sprites never acquire dark halos. When `AoQuality::Off`, half-resolution `R8Unorm`
  targets are unallocated/released and no passes run.
- **Target encoding & live tuning:** handles both hardware sRGB scene targets and non-sRGB
  10-bit/HDR targets via `SCENE_ENCODE_SRGB`, smooth-fading toward the horizon and configurable live
  via the in-game console (`render.ao`, `render.ao_radius`, `render.ao_strength`).

## Enhanced fire (`--fire enhanced`)

Opt-in (`--fire enhanced` or `[display] fire = "enhanced"`, default `off`). Applies to both Myth II
and Myth III:

- **Myth II (`mandrake_render::fire::FireShading` + `crates/mandrake-client/src/fire_fx.rs`):**
  Classified fire, torch, magic, lightning, and explosion `.256` billboards (`fire_fx::FireKind`,
  `GlowMode`) render into an `Rgba16Float` HDR buffer with soft depth feathering against
  terrain/model occluders, selective hot-core HDR lift, bottom-anchored UV heat ripple on persistent
  flames, velocity-stretched embers and colored magic/electric/arcane sparks (`FireEmber`,
  `SparkStyle`), half-resolution screen-space heat-haze and blast shockwave ripples
  (`FireDistortion`), a 4-level color-preserving Dual-Kawase bloom chain, and a filmic composite
  onto the scene target.
- **Darkness-scaled world firelight:** `fire_fx::FireLightEnvironment::from_scene` combines the
  active `[lighting]` ambient darkness with the map's baked landscape darkness
  (`fire_fx::baked_map_darkness`) so torches, campfires, flames, magic, and explosions cast subtle
  colored bounce highlights on daylight maps and strong, wide pools of light on dark/night maps,
  integrated with `--lighting` and deduplicated against legacy scene lights
  (`deduplicate_legacy_scene_lights`).
- **Myth III (`mandrake_m3_render::M3EnhancedFireRenderer` + `crates/mandrake-client/src/m3/enhanced_fire/`):**
  Uses the same `--fire enhanced` flag for Myth III's ground fire cells (`M3FireCellSnapshot`),
  volumetric flames/fireballs/explosions/smoke/magic blasts, sparks, and 4-level HDR bloom. See
  [myth3.md](myth3.md).

## Enhanced water

This is `--water enhanced` and `--water low`, and `--water-maps` limits either tier to the listed
meshes. It is off by default, when the water is the original's: a textured, wobbling surface with
reflections. The module is `mandrake_render::water` (`WaterShading`), and the settings are in
[configuration.md](configuration.md#enhanced-water-water).

- **Lightweight tier (`--water low` / `[display]` `water = "low"`).** Built for integrated GPUs and
  older computers across Myth II and The Fallen Lords (`WaterSettings::apply_low_quality()`). It
  keeps see-through repainted/swapped riverbeds (`river_bed`, `landscape_tag`, `landscape_file`),
  smooth Catmull-Rom shoreline contours (`t_smooth_floor.r`), Beer-Lambert depth absorption and
  map-tinted volume scatter (`low_water_column` in `water_low_bed.wgsl`), analytical animated
  surface normals combining shore-concentric shoaling wavelets (`t_smooth_floor.gba`), downstream
  river-corridor wavelets (`t_fetch.ba`), 3-component golden-angle open-water chop, and engine
  wobble (`water_low_surface.wgsl` and `water_low_vs_surface.wgsl`, using only 2 texture fetches per
  surface pixel), atmospheric Rayleigh/Mie sky Fresnel reflections, Category-4 mirrored sprite/model
  Fresnel reflections drawn directly into `targets.interface`, and directional GGX sun specular
  sheen. It allocates and compiles zero GPU Stockham FFT cascades, zero PDE ripple passes, zero SSR
  targets/raymarch passes, zero offscreen reflection/submerged targets, zero `3x3` surface mesh
  subdivision, zero `wet_sand` pass, and zero multi-tap bed blur, refraction shift, caustics,
  16-light surface shadow loops, or Voronoi foam.

- **The bed.** The landscape under the water is drawn at its real height and seen through the
  surface. Eye rays and submerged wading/media sprites (`t_submerged`) are refracted (Snell's law,
  with alpha-safe fallback at dry/clip edges), sunlit shallow beds are filtered by dual-path
  downward spectral absorption plus upward column extinction and Henyey-Greenberg forward/subsurface
  in-scattering (`subsurface_scattering`), focused ray-divergence caustics (`caustics`,
  `caustics_strength`) sampled from precomputed mip-filtered FFT slope divergence dance across
  sunlit shallows, and the bed blurs smoothly with path length.
- **The river bed repaint** (`water::bed::repaint_water_paint`, `crates/mandrake-client/src/water_bed.rs`).
  The original maps paint their water into the colour map. At load, the painted water is replaced
  by patches of the map's own dry ground. Only the map's own colour indices are used, so no new art
  is involved. The result is cached on disk. When `[water.map.<mesh>]` (or `[water.tfl.map.<mesh>]`)
  swaps in an authored riverbed `.256` via `landscape_tag` or `landscape_file`, `river_bed` defaults
  to `false` (unless explicitly enabled in that map's water table) while the stock `mesh.landscape_tag`
  `TerrainTexture` is retained as `water_color_texture` so `WaterShading::set_landscape` still samples
  the map's original painted water hue for `color_mode = "map"` (including after replay rewinds).
- **The surface.** Wet water surface triangles are adaptively subdivided and displaced in 3D by
  choppy FFT wind waves, fetch- and depth-gated 3-wave 3D Gerstner open-water swells, interactive
  ripples, and the original wobble (scaled by `swell` and tapered cleanly to zero at dry banks):
  - interactive ripples and Kelvin wakes: an `Rgba16Float` wave-equation height and turbulent-churn
    field driven by velocity-dipole impulses from moving units and radial ring impulses from
    splashes and explosions (`water::ripples::RippleField`,
    `crates/mandrake-client/src/water_ripples_input.rs`), shedding V-shaped propagating wakes and
    diffused, decaying churn trails;
  - wind waves and hybrid shore-concentric 3D swell: three incommensurate `128x128` GPU Stockham 2D
    IFFT cascades (`43.0`, `9.7`, and `2.1` m) of a Tessendorf spectrum driven by the game's wind
    (`water::fft::FftWaves`, `RippleWind::with_calm_breeze`, isotropic in calm when
    `shore_waves = 1.0`), packing slopes, heights, horizontal choppy displacements (`choppiness`),
    crest-folding Jacobians, and physical slope divergence across 8 mip levels without compute
    shaders, paired with a hybrid shore-concentric + wind-driven 3-component trochoidal 3D Gerstner
    swell (`swell_height`, `swell_wavelength`, `swell_steepness`, `shore_waves`) and shoaling
    coastal/downstream surface-normal wavelets built from multi-scale smoothed Euclidean shore
    distance packed into `t_smooth_floor.gba` (`water::grid::shore_wave_field`), so wave crests
    align parallel to every shoreline and 360° around islands, shoal inward onto beaches, taper
    smoothly across lake medial centers, and travel downstream in river corridors (`shore_waves = 0`
    restores legacy uniform planar travel);
  - channel flow advection: a smooth, downstream-oriented 2D flow vector packed into the `.ba`
    channels of `t_fetch` (`water::grid::flow_field`, parting around islands and in-water
    `model_index` piers while passing unobstructed beneath overhead bridge spans), driving
    two-phase half-cycle crossfaded UV advection (`flow`, `flow_speed`) on fine ripples, shallow
    caustics, and surface foam without UV stretching;
  - physical foam and stochastic bubble dissipation (`foam`, `foam_strength`): fetch-scaled
    shoaling shoreline surf, steep emergent-rock and pier collars, high-fetch gust-gated Jacobian
    crest whitecaps, and `RippleField` wake/splash churn, dissolved against a footprint-filtered
    2-octave analytical cellular bubble-cluster web;
  - gust patches and fetch-limited shelter.

  The wind waves, gusts, shore swash, caustics, channel flow advection, stochastic foam and glint
  points are generated, and are the second named exception to the art rule.
- **Lighting the water.** With `physical = true`, reflections combine three tiers over an
  atmospheric Rayleigh/Mie sky dome via 2-point Gauss-Hermite microfacet Fresnel integration over
  unresolved wave-slope variance: a dedicated half-resolution reflection trace (`water_refl_half.wgsl`,
  `t_refl_half`) combining jittered screen-space terrain raymarching with binary refinement against
  half-resolution pre-water scene colour/depth (`ssr`, `ssr_strength`) and a hardware-bilinear
  `t_floor_fast` heightfield fallback march (with 42-cell Chebyshev `local_max_dry_y` early-out) for
  off-screen opposite shores and cliffs, plus mirrored Category-4 unit/scenery billboards and 3D
  model reflections (`t_reflections`). Sun glint
  uses Trowbridge-Reitz GGX microfacet specular with Cox-Munk Gaussian fringe sparkles
  (`glint_points`) and filmic highlight rolloff, coupled to the active `DirectionalSun` and gated by
  `SunShadowMap` visibility (or fitted from the map's baked shading via `water::fit_light` when no
  directional sun or explicit `light_direction` is active), alongside shadowed GGX specular and
  local volume scatter from dynamic point lights (`scene.lights`). Surface foam attenuates mirror
  Fresnel reflections and sharp sun glint underneath it and is shaded as diffuse micro-bubbles by
  `DirectionalSun` + `SunShadowMap`, `scene.ambient_tint`, shadowed `scene.lights`, and height fog.
- **Live preset preview.** `mandrake-ballistic`'s Myth II viewport (`m2_studio::M2ViewportScene`) reuses
  `TerrainRenderer`, `ModelRenderer`, `BillboardRenderer`, `SunShadowMap`, `WaterShading`,
  `GtaoPass`, and `SceneUniforms` directly inside its `wgpu` viewport (`WaterShading::update_settings`
  updates live water uniforms without reallocating FFT cascades when resolution-affecting flags are
  unchanged).

## Measuring: `--frame-budget`

`app/frame_budget.rs`. Run it as `mandrake --replay FILM --frame-budget 10` (window only). It
turns vsync and the frame cap off, warms up for 2 s, measures, prints a table and quits (stopping
early with the final report if a `--replay` film ends before the timer expires):

- **CPU stages** (`Lap`): sim, acquire, billboards, landscape upload, prepare, encode, submit,
  present.
- **GPU spans** come from timestamp queries (`GpuTimer`), one per pass.
- **For each stage**: p50 (median), average, 99th percentile and maximum, plus a whole-frame FPS
  summary (`p50 | p99 | p100`) and the number of frames over `BUDGET_MS` (4.0).

Related options:

- `--frame-budget-tick T`: seek to tick T at `--game-speed` first.
- `--frame-budget-scan N`: print one line per N ticks, to find the heavy part of a film.
- `--frame-budget-wait`: wait for the GPU after each submit.
- `--frame-budget-overlay DIALOG`: measure with a dialog open.
- `--frame-budget-follow [UNIT]`: keep the camera on a unit, so runs can be compared.
- `--frame-budget-focus X,Y`: hold the camera on fixed world coordinates (engine world units, 512
  per cell); conflicts with `--frame-budget-follow`.
- `--frame-budget-csv PATH`: write per-frame `tick,frame_ms` rows to a CSV file when the report
  finishes.

When water is enhanced, some GPU labels hold more than their names say. For example, the
category-4 span includes `render_under`.

**Frame pacing** (`app/fps_cap.rs`): `--fps-cap auto|N|off`, else `fps_cap` in `mandrake.toml`, else
`auto`. Auto is the monitor's refresh rate less 1 (239 at 240 Hz), or 240 when the rate is unknown.
The cap paces redraws only, and the 30 Hz simulation runs on the clock whatever the frame rate.
`--vsync on` uses `AutoVsync`. Otherwise the order is Immediate, then Mailbox, then Fifo.

## Headless rendering and screenshots

- **Headless frame and video.** `--headless --screenshot out.png [--ticks N] [--frame-fraction F]
  [--view-camera ...]` runs `headless_run::run_headless`. It ticks the sim with scripted input
  (`--mouse`, `--select-*`, `--hud-click`, ...) and renders through `Myth2RenderRig` into an
  `OffscreenTarget` (`headless_render.rs`; or multi-frame MP4 video via `headless_video.rs` with
  `--capture-video` / `--capture-range`). The world passes are the same `encode_world` (and
  `FireShading` when `--fire enhanced`) as the window's. This is the way to check a visual change
  without a display.
- **Screenshot key.** In a window, the screenshot key reads back the swapchain
  (`screenshot::Readback`). It writes a PNG plus a text file with the camera and the command line
  that reproduces the frame (`ShotInfo`) into the pictures folder's `Screenshots`.
