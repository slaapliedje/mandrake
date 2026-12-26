# Myth III: The Wolf Age support

The workspace plays three games: *Myth II: Soulblighter* (1.8.5), *Myth: The Fallen Lords* (1.5),
and *Myth III: The Wolf Age*, whose reference is **the original 1.3.1 (FlyingFlip) engine** running
on retail data with `plugins/ffPatch.tag`. This part covers everything Myth III-specific: the
deterministic simulation crate `mandrake-m3-sim`, the wgpu renderer crate `mandrake-m3-render`, the
GPU-free skinning, lighting, and ragdoll helpers in `mandrake_view::m3`, the format readers/writers
and plugin loaders in `mandrake_tag::m3` and `mandrake_rec::m3`, the session and dialog integration
in `mandrake_session::m3` and `mandrake_dialogs::m3`, the client's Myth III scene, HUD, cutscenes,
and audio, and the standalone map/tag editor `mandrake-ballistic`.

Related parts: [simulation.md](simulation.md) (Myth II's sim), [tfl.md](tfl.md) (TFL's sim and
shared client patterns), [data-formats.md](data-formats.md) (monolithic archives and shared tags),
[films.md](films.md) (the shared command-block stream), [rendering.md](rendering.md) (shared wgpu
infrastructure), [audio.md](audio.md) (the shared mixer and MP3 decoder), and
[client.md](client.md) (startup, game switch, and shared window shell).

## Ground rules

- **Separate simulation crate.** `mandrake-m3-sim` holds Myth III's rules and does not depend on
  `mandrake-sim` or `mandrake-tfl-sim`. Its workspace dependencies are `mandrake-common`,
  `mandrake-math`, `mandrake-tag`, and `mandrake-rec`. It has no window, GPU, audio, or socket code.
- **Separate GPU renderer crate.** Myth III replaces 2D billboard units with 3D skeletal models
  (`skmd`/`skan`), multi-layer detail terrain, directional shadow maps, and multi-layer scrolling
  water. Those wgpu pipelines and WGSL shaders live in `mandrake-m3-render` (built on
  `mandrake-render`, `mandrake-tag`, and `mandrake-view`), while GPU-free math, skinning, lighting,
  and terrain helpers live in `mandrake_view::m3`.
- **Format-driven readers.** Myth III tag parsers live in `mandrake_tag::m3` and film/save parsers
  in `mandrake_rec::m3`. Archive and film detection inspects file headers (`dng2` tag archives,
  Myth III's `0x13a8`-byte recording header with 320x240 thumbnail) rather than guessing.
- **Shared shell, session, dialogs, and audio.** Myth III reuses `mandrake-session`'s `Session`
  and `FrontEnd` boundary (`Session::new_m3` + `mandrake_dialogs::m3::M3Dialogs`), the winit
  `Shell` (`app/shell.rs`), the controls/settings system, and `mandrake-audio`'s `SharedAudio`
  mixer (extended with MP3 decoding for Myth III's `movies/*.mp3` tracks).

## The data directory

The code expects a Myth III 1.3.1 install (retail data plus the FlyingFlip patch):

```text
<myth3 dir>/
  tags/
    small_localized.tag
    large_localized.tag
    large.tag
    small.tag
  plugins/
    ffPatch.tag          FlyingFlip 1.3.1 patch (overrides base tags)
  movies/                MP3 music and narration tracks (e.g. tit1.mp3, Epilogue.mp3)
  preferences/
    game                 original preferences (read-only; imported once on first run)
  recordings/            saved films
  saved games/           saved games
```

- **Detection:** `mandrake_tag::m3::is_m3_data_dir` checks that `tags/small.tag` is a valid `dng2`
  (or `mth2`) monolith archive. `mandrake_tag::tfl::Game::detect` checks this before TFL `.gor`
  detection.
- **Search order, plugins, and `local/` overrides (`mandrake_tag::m3::plugins`):**
  - `m3_tag_files` stacks `M3_BASE_ARCHIVES` in order: `small_localized.tag`, `large_localized.tag`,
    `large.tag`, `small.tag`, followed by `plugins/ffPatch.tag` (`M3_PATCH_ARCHIVE`) on top.
  - Runtime `.tag` plugins (`--plugin NAME`, repeatable, matched by filename or stem via
    `m3_installed_plugins` and `M3PluginInfo`) layer above `ffPatch.tag` through
    `m3_tag_files_with_plugins` and `open_m3_tags_with_plugins` (`TagArchive::with_overrides`,
    where later files override earlier ones per `(group, id)`).
  - By default in single-player (disabled in multiplayer games and film replays, or with
    `--no-local`), loose tag files under `<myth3 dir>/local/`
    (`read_loose_m3_tag`, `m3_local_archive`) overlay on top of base archives, `ffPatch.tag`, and
    selected plugins.
  - `m3_entry_tags` and `m3_entry_tag_display_name` surface plugin map entries for menus and tools.
- **Resolution order** (`mandrake_common::data_dirs::myth3_dir`):
  1. `--m3-data <dir>` (or `--archive .../tags/small.tag`) on the command line;
  2. `MYTH3_DATA_DIR` environment variable;
  3. `[game] myth3_data` in `mandrake.toml`;
  4. the executable's own directory if it contains `tags/small.tag`, or `Myth III - The Wolf Age`
     beside the executable;
  5. a Steam Proton prefix (`MumboJumbo/Myth III - The Wolf Age`);
  6. `Myth III - The Wolf Age` in the current directory.
- **User files:** Campaign progress is written to `m3-progress.txt` (`M3_PROGRESS_FILE`) in the
  config directory (imported once from `preferences/game` via `M3Prefs::read` if absent). The
  install's `preferences/game` is never modified.

## Myth III data formats (`mandrake_tag::m3`)

Myth III uses the same monolithic `TagArchive` container as Myth II with signature `dng2`
(`SBMonoHeader::SIG_DNG2`), plus new tag groups for 3D skeletal models, compressed texture stacks,
JPEGs, and lighting.

| Module | Tag group(s) | Key types and contents |
|---|---|---|
| `defs` | `mesh`, `unit`, `scen`, `proj`, `mons`, `lpgr` | `M3MeshHeader` (0x400-byte header: `terrain_txst`, `detail_txst`, `global_lighting_tag`, `ground_sprites_tag`, `wind_tag`, briefing/victory/defeat JPEG/text/audio tags), `M3MeshTag` (wraps `MeshTag` + `M3MeshHeader`, marker types `M3_MARKER_TYPE_PROJECTILE` = 9 and `M3_MARKER_TYPE_LOCAL_PROJ_GROUP` = 10), `M3UnitTag`, `M3SceneryTag`, `M3ProjectileTag`, `M3MonsterVisuals`, `M3LpgrTag` |
| `skmd` | `skmd` | `SkmdTag`, `SkmdPart`, `SkmdBone`, `SkmdGroupDesc`: skeletal 3D meshes with bone hierarchies, vertex weights, UVs, material groups, and references to `skan` and `txst` tags |
| `skan` | `skan` | `SkanTag`, `SkanBone`, `SkanBonePose`, `SkanFrame`, `SkanAnimation`, `SkanState`, `SkanStateAnim`: skeletal animations, per-frame bone poses, and state-to-animation mappings (e.g. `idle`, `walk`, `attack`) |
| `txst` | `txst` | `TxstTag`, `TxstStack`, `TxstTexture`, `TxstFormat`: texture stacks (RGB/RGBA, paletted, and embedded JPEG layers) used for terrain, detail maps, water layers, and model skins |
| `spri` | `spri` | `SpriTag`, `SpriAnimation`, `SpriLayer`: animated multi-layer sprite definitions used by local projectile groups and effects |
| `grsp` | `grsp` | `GrspTag`, `GrspSlot`: ground sprite scatter definitions (grass, flora, pebbles distributed across terrain cells) |
| `jpeg` | `jpeg` | `M3JpegTag`, `DecodedJpeg`, `decode_jfif_rgb`, `decode_jfif_rgba`, `decode_jfif_luma` (capped at `MAX_JPEG_DIMENSION` = 4096): JPEG interface backdrops, briefing maps, and victory/defeat artwork |
| `lighting` | `glli`, `loli`, `meef` | `GlliTag` (global sun/fill/ambient lighting colours and direction vectors), `LoliTag` (local point-light radius and RGB colour), `MeefTag` (mesh deformation effect parameters) |
| `env` | `text`, `temp`, `medi`, `amso`, `wind` | `M3TextTag`, `M3TempTag`, `M3MediTag` / `M3MediTexLayer`, `M3AmsoTag`, `M3WindTag` (environment and media tag editors/parsers) |
| `gameplay` | `unit`, `mons`, `proj`, `prgr`, `lpgr`, `scen` | `M3EditableUnitTag`, `M3EditableMonsterTag`, `M3EditableProjectileTag`, `M3EditableProjectileGroupTag`, `M3EditableLpgrTag`, `M3EditableSceneryTag` (lossless editable gameplay tags for Ballistic) |
| `mesh` | `mesh` | `M3EditableMesh`, `M3MarkerExtra` (lossless round-trip editable Myth III mesh heightfield, markers, and orientations) |
| `plugins` | `dng2` archives, `local/` | `m3_installed_plugins`, `m3_tag_files_with_plugins`, `open_m3_tags_with_plugins`, `m3_local_archive`, `read_loose_m3_tag`, `m3_entry_tags` |
| `writer` | `dng2` plugins, loose tags | `write_loose_m3_tag`, `save_loose_m3_tag`, `build_m3_plugin`, `make_m3_entry_tag`, `build_m3_entry_tags_from_tags`, `collect_m3_dependencies` (used by `mandrake-ballistic`) |

## Myth III films and saved games (`mandrake_rec::m3`)

Myth III films (`reco`) and saved games (`save`) share the 64-byte `mth2` tag header and the
command-block stream (`read_command_stream`, see [films.md](films.md)) with Myth II, but use a
wider fixed recording header, an embedded 320x240 ARGB thumbnail, and larger player and veteran
records:

- **`M3RecordingHeader`**:
  - `TAG_HEADER_SIZE` = `0x40`, `FIXED_HEADER_SIZE` = `0x13a8`.
  - `M3RecordingHeader::is_m3_film(bytes)` checks the `reco`/`save` + `mth2` tag header, recording
    version `3`, thumbnail offset `0x13a8`, and thumbnail block size `>= 320 * 240 * 4`.
  - `PLAYERS_COUNT_OFFSET` = `0x850`, `PLAYERS_OFFSET` = `0x854` (`16` slots of `M3PlayerInfo`,
    each `0xb0` bytes with 64-byte Mac Roman name at `+0x30`).
  - `TIMESTAMP_OFFSET` = `0x1368`.
- **`M3Thumbnail`**: `320x240` ARGB pixels (`HEADER_SIZE` = `0xa34`, `MAX_BYTES` = 4 MiB) with
  `from_rgba`, `to_rgba`, and `black()`.
- **`M3MonsterInitializer`**: `0x68`-byte veteran records (`MAX_BLOCK_BYTES` = 104 KiB), carrying
  `player_id`, `unit_tag`, `monster_tag`, `experience`, `permutation`, `name_index`, and custom
  name.
- **`M3Recording`**: holds `header: M3RecordingHeader` and `ticks: Vec<TickCommands>`, with
  reading and writing (`to_bytes`).
- **Commands** (`decode_m3_command` -> `M3Command`):
  - `M3_WIRE_NULL` (0), `M3_WIRE_SYNC` (1), `M3_WIRE_GENERAL` (2), `M3_WIRE_MOVEMENT` (3),
    `M3_WIRE_TARGET` (4), `M3_WIRE_ATTACK_LOCATION` (5), `M3_WIRE_PICK_UP` (6),
    `M3_WIRE_OBJECT_ACTIVATION` (7, `M3ObjectActivationCommand`), `M3_WIRE_RENAME` (8),
    `M3_WIRE_ROTATION` (9, `M3RotationCommand`), `M3_WIRE_DROP_PLAYER` (10), `M3_WIRE_CHAT` (11),
    `M3_WIRE_DETACH` (12), `M3_WIRE_UNIT_ADJUSTMENT` (13), `M3_WIRE_PRESET_SELECTION` (14),
    `M3_WIRE_ALLY` (15), `M3_WIRE_SKETCH` (16), and `M3_WIRE_SYNC_FORMATION` (17).

## `mandrake-m3-sim`

### Entry points

- **From a film:** `M3Sim::new(game_dir, film_bytes)`, `M3Sim::new_recording(game_dir, film_bytes)`,
  `M3Sim::new_with_archive(archive, film_bytes)`, `M3Sim::new_recording_with_archive(archive, film_bytes)`,
  and `M3Sim::from_recording(archive, film)`.
- **Solo game:** `M3Sim::new_solo(archive, mesh_id, difficulty, random_seed)`,
  `M3Sim::new_solo_with_veterans(...)`, and `M3Sim::new_solo_from_dir(game_dir, mesh_id, difficulty,
  random_seed)`.
- **Stepping:** `M3Sim::step() -> Result<(), Stop>`, `M3Sim::run_to_tick(target_tick)`, and
  `M3Sim::run_to_end()`.
- **Local player orders:** `M3Sim::push_player_command(M3PlayerCommand)` (`Move`, `Attack`,
  `AttackLocation`, `Stop`, `Scatter`, `Guard`, `Formation`, `Retreat`, `Special`, `PickUp`,
  `ObjectActivation`, `Rotate`, `Taunt`).
- **Presentation queues and snapshots:** After each tick, the client reads `M3SimSnapshot` (which
  packs `M3MonsterSnapshot`, `M3ProjectileSnapshot`, `M3ScenerySnapshot`, `M3LocalLightSnapshot`,
  `M3FireCellSnapshot`, `M3GameOutcome`, `M3FadeState`, `M3CameraHint`, and `M3CarnageReport`) and
  drains `drain_sound_events`, `drain_narration_events`, `drain_camera_actions`, `drain_blood_marks`,
  `drain_ground_stains`, `drain_death_events`, `drain_explosion_events`, `take_chats`,
  `take_sketches`, `take_alliance_events`, `take_drop_events`, and `take_owner_changes`.

### Set-up order (`M3Sim::from_data`)

1. Seed `M3Rng` from `film.header.initial_seed` (seed 0 becomes `BungieRng::DEFAULT_SEED`, `0xfded`).
2. Initialise fire (`FireState::new`) and wind/model animations (`monsters::init_model_animations`).
3. Build objects, monsters, projectiles, initializers, and the particle clock (`setup::set_up_map`).
4. Build `MapActionRuntime::from_data` and run `map_actions.update` at tick 0.
5. Build `SceneryCollisionGrid` and collect static `cached_local_lights` from local projectile group
   markers.

### The tick (`M3Sim::step`)

Each 1/30 s tick runs these stages in fixed order:

1. Sync spatial object grid (`object_grid.sync_positions`) and clear per-tick sound/narration queues.
2. **SYNC snapshot:** when `tick != 0` and `(tick & SYNC_SNAPSHOT_MASK) == 0` (every 512 ticks),
   record `(sync_tick, sync_seed)`.
3. `execute_tick_commands`: run recorded film commands and queued `M3PlayerCommand`s for this tick.
   A SYNC mismatch returns `Err(Stop { site: SITE_SYNC_MISMATCH, .. })`.
4. Refresh `scenery_grid` if scenery changed.
5. `projectiles::update_projectiles_ctx` and flush impassable-cell updates.
6. `monsters::update_monsters_ctx` (target acquisition, movement/pathfinding, action handlers,
   skeletal animation stepping, combat) and flush impassable-cell updates.
7. `physics::update_mesh_effects_with_grid`.
8. `map_actions.update` (scheduled triggers, spatial group queries, scripting behaviours, victory/defeat
   and narration events) and flush impassable-cell updates.
9. `combat::update_explosions_ctx` and flush impassable-cell updates.
10. Update `particle_clock` if present.
11. `fire::update_fire` and flush impassable-cell updates.
12. Step animating scenery (`monsters::step_skan_animation`) and wind/model animations
    (`monsters::update_model_animations`).
13. Record per-tick statistics (`self.statistics.record_tick(...)`) and update multiplayer scoring
    (`self.update_mp_scoring()`).
14. Increment `tick`.

### Random numbers (`mandrake_m3_sim::rng`)

`M3Rng` wraps `mandrake_math::BungieRng` (the same 32-bit LCG, returning the high 16 bits).
`M3Rng::draw(site)`, `draw_mod(site, n)`, and `draw_scaled(site, n)` optionally append
`Draw { site, state }` to `M3Rng::log` when recording is enabled (`new_recording*` /
`set_recording(true)`), allowing draw-by-draw verification and FNV-1a draw-stream hashing.

### Module map (`crates/mandrake-m3-sim/src/`)

| Module | What it holds |
|---|---|
| `lib.rs` | `M3Sim`, `SYNC_SNAPSHOT_MASK`, setup (`from_data`), tick loop (`step`), `run_to_tick`, `run_to_end` |
| `ctx` | `M3SimCtx`: borrowed per-stage simulation context passed to subsystems |
| `data` | `M3Data`: loaded tag archive, film, `M3MeshTag`, cached `skmd`/`skan`/unit/projectile/wind/formation definitions, `m3_dir`, `m3_films_dir`, `resolve_monster_group_sound` |
| `rng` | `M3Rng`, `Draw` |
| `setup` | `set_up_map`, `M3Object`, `M3Monster`, `InitializerSlot`, `ParticleClockState`, `flush_impassable_updates` |
| `commands` | `M3PlayerCommand`, `SITE_SYNC_MISMATCH`, film & live command execution, SYNC verification |
| `monsters/` | Split across `mod.rs`, `actions.rs`, `animation.rs`, `movement.rs`, `pathing.rs`, `update.rs`: monster actions, movement, pathing, skeletal animation stepping (`step_skan_animation`), wind/model animations (`ModelAnimationState`) |
| `physics` | Terrain heights, impassable cells, `SceneryCollisionGrid`, `M3MeshEffect`, `m3_arctangent` |
| `pathfinding` | `PathScratch` and deterministic path search |
| `formations` | `FormationDefinition` and `set_monster_waypoints` |
| `projectiles/` | Split across `mod.rs`, `death.rs`, `groups.rs`, `lightning.rs`, `spawn.rs`, `update.rs`: `M3Projectile`, `M3DormantProjectile`, `update_projectiles_ctx`, `M3ProjectileVisualEvents`, `M3BloodMark`, `M3GroundStain`, `M3SpriteContrailEvent` |
| `combat/` | `attacks`, `ballistics`, `damage`, `targeting`, `M3Explosion`, `TeamCombatStats` |
| `fire` | `FireState`, `update_fire` |
| `map_actions/` | `MapActionRuntime` split across `ambient` (`chic`, `deer`, `soar`), `behaviors`, `control`, `lifecycle`, `params`, `queries`, `tactics`, `world` |
| `net_game` | Deterministic lockstep network game state (`NetGame`, `NetGate`, `CommandQueue`, `OutOfSync`, `M3ChatEvent`, `M3SketchEvent`) |
| `scoring/` | All 14 Myth III multiplayer scoring modes (`modes.rs`), team setup (`team_setup.rs`), live rankings (`ranking.rs`), and pre-game unit trading (`unit_trading.rs`) |
| `sniffing`, `statistics` | Tutorial input sniffing and per-player/team statistics |
| `snapshot` | `M3SimSnapshot`, per-entity snapshots (including `M3FireCellSnapshot`), `M3CarnageReport`, `M3GameOutcome`, `M3SoundEvent`, `M3NarrationEvent`, `M3FadeState`, `M3CameraHint` |

## Rendering: `mandrake-view::m3` and `mandrake-m3-render`

### GPU-free helpers (`crates/mandrake-view/src/m3/`)

| Module | Contents |
|---|---|
| `skinning` | `PreparedSkmdPart`, `SkanPoseBlend`, `resolve_skan_state_anim`, `evaluate_skan_world_bones*`, `skin_skmd_part*`: CPU skeletal pose evaluation, cross-animation blending, and vertex skinning |
| `lighting` | `M3GlobalLight` (from `GlliTag`: ambient, sun, and fill colours/directions), `M3LocalLightParams` (from `LoliTag`: radius and RGB colour) |
| `terrain` | `build_m3_landscape_rgba`, `build_m3_terrain_lightmap_rgba`, `build_m3_detail_map` (`M3DetailMapData`, `M3DetailLayer`, up to `MAX_M3_DETAIL_LAYERS` = 16), `m3_detail_uv_transform`, `apply_m3_team_colors`, `decode_m3_shadow_blob` |
| `water` | `M3WaterParams`, `M3WaterLayerParams`, `M3WaterTexture`, `extract_m3_water_textures` |
| `grsp` | `GrspPlacement`, `scatter_grsp_slot` (deterministic ground-sprite placement) |
| `ragdoll/` | Opt-in client-side 6-DOF ragdoll physics split across `mod.rs`, `corpse_grid.rs`, `instance.rs`, `math.rs`, `props.rs`, `rig.rs`, `solver.rs` |
| `math` | `m3_mat4_mul`, `m3_bone_matrix_yup`, `m3_model_matrix`, `m3_model_matrix_ypr` |

### GPU passes (`crates/mandrake-m3-render/`)

`mandrake-m3-render` adds the wgpu pipelines specific to Myth III (shared by both `mandrake-client`
and `mandrake-ballistic`) while reusing `mandrake-render`'s `TerrainRenderer`, `BillboardRenderer`,
`OverlayRenderer`, `InterfaceScaler`, `InterfacePresenter`, `GrowableGpuBuffer`, and `SceneUniforms`:

| Type / Module | Shader (`shaders/`) | Role |
|---|---|---|
| `M3ModelRenderer`, `M3GpuStaticPart`, `M3ModelUniforms`, `M3LightUniforms` | `m3_model.wgsl` | Skinned and static 3D `skmd` models with global directional + local point lighting |
| `M3ShadowMapRenderer`, `M3ShadowMapUniforms` | `m3_shadow_map.wgsl`, `m3_shadow_recv.wgsl` | Directional sun shadow map pass (`vs_opaque`/`vs_main`) and terrain shadow receiver pass |
| `M3PointShadowRenderer`, `M3PointShadowSlotDraws` | `m3_point_shadow_depth.wgsl` | 4-face local point-light shadow atlas for Myth III dynamic point lights (`--lighting on`) |
| `M3DetailRenderer`, `M3DetailTextures`, `M3DetailUniforms` | `m3_detail.wgsl` | Multi-layer terrain detail texture splatting (`fs_m3_detail`) |
| `M3WaterRenderer`, `M3WaterUniforms`, `M3WaterVertex` | `m3_water.wgsl` | Multi-layer scrolling/wobbling water surface |
| `M3EnhancedFireRenderer`, `EnhancedFireKind`, `GroundFireCardInstance`, `FireVolumeInstance`, `FireSparkInstance` | `m3_fire_ground.wgsl`, `m3_fire_volume.wgsl`, `m3_fire_sparks.wgsl`, `m3_fire_post.wgsl` | Opt-in `--fire enhanced` HDR fire and explosions: ground fire cards from `M3FireCellSnapshot`, volumetric flames/fireballs/explosions/smoke/magic blasts, sparks, and 4-level bloom composite |
| `M3LightningRenderer` | `m3_lightning.wgsl` | 3D jagged lightning bolt strips |
| `M3SelectionRenderer`, `M3SelectionAnimState`, `M3SelectionUnitDraw` | `m3_selection.wgsl` | 3D ground selection rings (`fs_ring`) and vitality/mana columns (`fs_column`) |
| `M3GroundMarkerRenderer`, `M3GroundMarkerDraw` | `m3_ground_marker.wgsl` | Ground move/attack order markers |
| `M3TerrainStainSurface` | — | Dynamic CPU-updated blood/scorch terrain stain overlay |
| `skmd_assets`, `textures` | — | Shared `skmd` GPU asset loading and `txst`/`spri` texture uploads (used by client and Ballistic) |
| `lpgr` | — | Client-side local projectile group particle simulation (`LpgrGroup`, `LpgrParticle`, `LocalRng`) |
| `tree_sway` | — | Wind-driven sway transforms for tree scenery |

## Session, dialogs, HUD, audio, and client integration

- **Session (`mandrake_session::m3`, `m3_flow.rs`):** Myth III runs on the shared
  `mandrake_session::Session` via `Session::new_m3(M3Game, Option<Progress>)`. `M3Game` holds the
  layered archive, `M3Prefs`, current level, and `LevelCarry` (veterans and rankings). `m3_flow.rs`
  and `solo_flow.rs` handle solo campaign progression (`M3_TRAINING_LEVEL` `00tr`, `M3_FIRST_LEVEL`
  `01yu`, `M3_CUTSCENE_LEVEL` `07cm`, `M3_LAST_LEVEL` `25tr`), briefings, epilogues
  (`rules::M3_EPILOGUE`), saved films, and saved games.
- **Dialogs (`mandrake_dialogs::m3::M3Dialogs`):** Implements `mandrake_session::FrontEnd` on a
  `1600x1200` canvas (`CANVAS`), rendering Myth III's `diba`/`bina`/`ditl` dialogs and `jpeg`
  backdrops across `main_menu`, `new_game`, `briefing`, `postgame`, `films`, `saved_games`,
  `overlays`, `modals`, and multiplayer (`net`, `metaserver`, `lobby`, `options`, `unit_trading`).
  Shift+Ctrl+click on New Game unlocks all and secret missions.
- **Multiplayer, metaserver, & dedicated server:** Myth III deterministic lockstep multiplayer runs
  over `mandrake_net::m3` + `mandrake_m3_sim::{net_game, scoring}` across all 14 scoring modes with
  pre-game unit trading (`scoring/unit_trading.rs`), driven in the client by `m3/net.rs` and
  `m3_menu_net.rs`, and hosted headlessly by `mandrake-server` (`game_kind = "myth3"`,
  `mandrake_server::m3_game`, with optional `[metaserver]` auto-registration). Myth III metaserver
  play uses `mandrake_net::metaserver` (`MYTH3` login identity, version `0x8c8` / build `4`,
  `M331` game blobs, no-greeting game joins, `0x0016` reverse-connect proxy peers, and
  `GamePlayerTeams` / `GameScorePacket` reporting), `m3/metaserver.rs` (`stli inms` host/room
  discovery and sim scoring builders), `M3Dialogs::frame_with_metaserver` (`bina game` sign-in,
  `nema` room lobby, `geid`/`fipl`/`stat`/`prog`/`okdi` modals), and `[net.m3.metaserver]`
  persistence in `net_profile.toml` (with `mandrake.toml` fallback and `--metaserver-host` override).
- **Client game switch (`tfl_game::chosen_game`, `lib.rs`):** `--game myth3` (or `[game] game =
  "myth3"`), `--m3-data <dir>`, or `--archive .../tags/small.tag` routes startup directly into
  `m3::shell::run_m3` (`crates/mandrake-client/src/m3/shell.rs`).
- **Client Myth III modules (`crates/mandrake-client/src/`):**
  - `m3/shell.rs` (`run_m3`, `run_m3_menu_window`, `run_m3_window`, `M3ShellApp` including
    `game_tick()` reporting for the hang watchdog),
  - `m3/game_scene.rs` (`M3WindowApp`, implements `GameScene` and `game_tick()` inside the shared
    `Shell`),
  - `m3/dev_console_host.rs` (bridges the `~` settings console into Myth III scenes),
  - `m3/input.rs` (keyboard/mouse routing), `m3/net.rs` (multiplayer endpoint & lockstep),
    `m3/metaserver.rs` (`stli inms` metaserver config discovery and Myth III `GamePlayerTeams` /
    `GameScorePacket` builders), `m3/replay_theater.rs` (`F10` Film Theater replay HUD), and
    `m3/headless.rs` (headless screenshots & video capture),
  - `m3/scene.rs` (+ `scene/{assets,collect,passes,types}.rs`: map load, tick/interpolation loop,
    camera, render pass orchestration),
  - `m3/map.rs` (`M3Map`), `m3/skmd.rs` (skeletal mesh cache), `m3/textures.rs` (`txst`/`spri` GPU
    textures), `m3/effects.rs` (+ `effects/{dynamic,grsp,markers,projectiles,weather}.rs`),
    `m3/enhanced_fire/` (`mod.rs`, `contrail.rs`, `ground_fire.rs`, `lpgr.rs`, `warlock.rs`:
    `--fire enhanced` collection from `M3FireCellSnapshot`, LPGR, and contrails),
    `m3/ragdoll.rs` (+ `ragdoll/{gibs,terrain}.rs`), `m3/picking.rs` (3D unit/ground
    picking), `m3/hud_sync.rs`, `m3/recording.rs` (live film recording & saved-game restore),
  - `m3_hud/` (`mod.rs`, `bitmaps.rs`, `gpu.rs`, `minimap.rs`, `strings.rs`: in-game bars, overhead
    map with drawing pen/eraser, unit sets, event banners, subtitles, screen fades),
  - `m3_menu.rs` and `m3_menu_net.rs` (menu bridge between `Session`, `M3Dialogs`,
    `InterfacePresenter`, `M3MenuSound`, persistent `MetaserverConnection`, multiplayer lobby/unit
    trading/reverse-connect proxy peers, and pure-Rust QuickTime `.mov` cutscenes via
    `mandrake-mov`),
  - `m3_audio.rs` (3D/ambient level audio over `SharedAudio` with `resolve_reverb_preset` auto EAX
    reverb, plus `M3MenuSound` and MP3 decoding of `movies/*.mp3` via
    `mandrake_audio::decode_mp3_file`).

## Map, preset, and tag editor (`mandrake-ballistic`)

`crates/mandrake-ballistic` is a standalone native `eframe`/`egui` + `wgpu` Myth III and Myth II
map, preset, and tag editor (`mandrake-ballistic [--game myth3|myth2] [--m3-data DIR] [--m2-data DIR] [--plugin FILE.tag]`):

- **Shared Myth III 3D renderer:** reuses `mandrake-m3-render` (`M3ModelRenderer`, `M3DetailRenderer`,
  `M3WaterRenderer`, `M3ShadowMapRenderer`, `skmd_assets`, `textures`) inside `viewport.rs` and
  `scene.rs` with live `GLLI` global lighting preview and 3D picking (`picking.rs`, `camera.rs`).
- **Myth III Terrain, Colormap Painting & Lightmap Baking:** interactive terrain height, passability,
  and texture editing (`mesh_edit.rs`, `mesh_editor.rs`, `mesh_header_editor.rs`), direct tile-based
  **Colormap Painting** (`colormap_paint.rs`: `ColormapCanvas`, `ColormapBrushSettings`,
  `ColormapBrushMode`, `DirtyTilePatch`), and **GLLI Lightmap Baking** (`lightmap_bake.rs`:
  `GlliLightmapBaker`, `LightmapBakeOptions`, `BakedLightmap`, `collect_scenery_shadow_casters`,
  `collect_baked_local_lights`).
- **Myth III Gameplay Tag Editors, Map Linter & Scripting:** dedicated **Gameplay Tag Editors**
  (`gameplay_editors.rs`: `UnitEditorState`, `MonsterEditorState`, `ProjectileEditorState`,
  `ProjectileGroupEditorState`, `LpgrEditorState`, `SceneryEditorState` with coalesced
  `TagEditUndo`), **Map Linter** (`map_linter.rs`: `lint_mesh`, `LintReport`, `LintSeverity`,
  `LintCategory`, `render_linter_panel`), marker & map-action editing (`map_actions/`, `map_script.rs`,
  `overlays.rs`), asset & `txst` texture-stack editors (`tag_editors.rs`, `txst_editor.rs`), map
  image importers (`importers.rs`), and undo/redo (`undo.rs`).
- **Myth II Studio & Preset Studio (`--game myth2`, `m2_studio/`, `app/m2_workspace/`, `m2_target.rs`):**
  - `m2_studio/catalog.rs`: Myth II foundation/plugin catalog browser (`M2Catalog`) and lossless
    monolithic `.tag` plugin builder (`M2PluginProject`, preserving `SBMonoHeader` metadata and
    Mac Roman names).
  - `m2_studio/tag_editor/{mod,model,ui}.rs`: lossless binary-preserving editors with undo/redo for
    `mesh` (markers and rotations), `mons`, `unit`, `proj`, `obje`, and `scen` tags.
  - `m2_studio/linter.rs`: Myth II map linter validating tag references and map-action marker IDs.
  - `m2_studio/scene/{mod,assets,render}.rs`: live 3D Myth II viewport reusing `mandrake-render`
    (`TerrainRenderer`, `ModelRenderer`, `BillboardRenderer` with camera-space depth sorting,
    `SunShadowMap`, `WaterShading`, `GtaoPass`, `SceneUniforms`).
  - `m2_studio/preset/{mod,launch,toml_io,toml_patch,validate}.rs` and
    `app/m2_workspace/{mod,catalog_panel,central_panel,preset_panel}.rs`: WYSIWYG `*.preset.toml`
    authoring (including swap-in `.256` landscape colormaps via `landscape_tag` / `landscape_file`
    and `neutral_landscape_shading`, plus embedding `"mandrake.preset.toml"` `text` tags directly
    inside `.tag`/`.gor` plugins) with format-preserving sidecar patching, strict validator parity
    with `mandrake --check-preset --strict`, and staged `mandrake --play` preview launching.
- **Packaging & playtesting:** writes loose tags and builds distributable `.tag` plugins via
  `mandrake_tag::m3::writer` (`project.rs`) or `M2PluginProject`, and launches `mandrake` directly
  for playtesting (`launch.rs` and `m2_studio/preset/launch.rs`, using `mandrake_common::desktop`).

## Myth III maps in Myth II (`mandrake-m3-in-m2`, `mandrake-m3-in-m2-render`)

Two experimental crates let Myth II's simulation and renderer host Myth III multiplayer maps
(`--m3-map` / `--m3-balance` in the client, `experimental_m3_maps` in `mandrake-server`, and
`mandrake_session::m3_in_m2` in lobbies): `mandrake-m3-in-m2` translates Myth III `mesh` terrain,
heightfields, markers, and balance/unit mappings into Myth II simulation structures, while
`mandrake-m3-in-m2-render` layers Myth III's `txst` detail splatting, `skmd` scenery, and lighting
onto the Myth II renderer.

## Verifying changes

Self-contained tests run with `MYTH3_DATA_DIR` unset:

```bash
cargo test -p mandrake-m3-sim --lib
cargo test -p mandrake-m3-render
cargo test -p mandrake-ballistic
cargo test -p mandrake-mov
cargo test -p mandrake-tag m3::
cargo test -p mandrake-rec m3::
cargo test -p mandrake-session m3::
cargo test -p mandrake-dialogs m3::
```

- `mandrake-m3-render`'s tests validate all thirteen `m3_*.wgsl` shaders with `naga` (no GPU needed).
- `mandrake-m3-sim`'s integration tests are one binary, `crates/mandrake-m3-sim/tests/all/main.rs`;
  any new file in `tests/all/` runs only when listed there with a `mod` line.

**Checking determinism with your own Myth III data and films.** With a Myth III 1.3.1 install, set
`MYTH3_DATA_DIR` and replay films with the bench example:

```bash
MYTH3_DATA_DIR=<myth3 dir> cargo run --release -p mandrake-m3-sim --example m3_film_bench -- <film>...
```

Each film prints one tab-separated row reporting the final tick, end tick, total RNG draw count,
FNV-1a draw-stream hash, final state hash, and either `end at tick N` or the stop site and reason.
Compare rows before and after a simulation change to confirm that draw counts, hashes, and SYNC
checks are unchanged.
