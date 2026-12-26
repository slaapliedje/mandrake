use crate::args::Args;
use crate::camera_control;
use crate::map_load::LOCAL_PLAYER_TEAM;
use mandrake_common::FourCC;
use mandrake_sim::Simulation;
use mandrake_tag::{MarkerEntry, MeshTag, TagArchive};
use mandrake_view::camera::myth_observer::ObserverPhysicsConstants;
use mandrake_view::camera::{Camera, ObserverLimits, myth_observer};
use std::path::Path;
use tracing::{info, warn};

const LEGACY_ZOOM: f32 = 18.0;

const LEGACY_YAW: f32 = -0.42;

const LEGACY_PITCH: f32 = 0.56;

pub(crate) fn load_observer_physics_constants(archive: &TagArchive) -> ObserverPhysicsConstants {
    let obpc = FourCC::new(*b"obpc");
    let parsed = archive
        .find_tag_by_id(obpc, obpc)
        .and_then(|entry| archive.get_tag_data(entry).ok())
        .and_then(|data| ObserverPhysicsConstants::from_tag_bytes(&data));
    match parsed {
        Some(constants) => {
            info!("Observer physics constants from obpc tag: {constants:?}");
            constants
        }
        None => {
            warn!("No obpc tag in the archive; using the shipped tag's observer physics values");
            ObserverPhysicsConstants::SHIPPED_TAG
        }
    }
}

pub(crate) fn load_observer_physics_constants_with_addons(
    archive_path: &Path,
    explicit_addons: &[String],
    choice: &mandrake_conf::AddonChoice,
    allow_local: bool,
    archive: &TagArchive,
) -> ObserverPhysicsConstants {
    if matches!(choice, mandrake_conf::AddonChoice::Stock) {
        if let Ok(base_archive) =
            TagArchive::open(mandrake_common::game_vfs(), &archive_path.to_string_lossy())
        {
            return load_observer_physics_constants(&base_archive);
        }
        return load_observer_physics_constants(archive);
    }
    let obpc = FourCC::new(*b"obpc");
    if allow_local
        && matches!(choice, mandrake_conf::AddonChoice::Auto)
        && let Some(game_dir) = archive_path.parent().and_then(Path::parent)
        && let Some((name, data)) = mandrake_tag::tag_files::find_local_loose_tag(
            game_dir,
            "observer constants",
            obpc,
            obpc,
        )
    {
        match ObserverPhysicsConstants::from_tag_bytes(&data) {
            Some(constants) => {
                info!(
                    "Observer physics constants from local/observer constants '{name}': {constants:?}"
                );
                return constants;
            }
            None => {
                warn!(
                    "Ignoring obpc tag in local/observer constants '{name}': expected at least {} bytes, got {}",
                    ObserverPhysicsConstants::RECORDS_SIZE,
                    data.len()
                );
            }
        }
    }
    if let Some((addon_name, data)) =
        crate::map_load::find_addon_tag(archive_path, explicit_addons, choice, obpc, obpc)
    {
        match ObserverPhysicsConstants::from_tag_bytes(&data) {
            Some(constants) => {
                info!("Observer physics constants from add-on '{addon_name}': {constants:?}");
                return constants;
            }
            None => {
                warn!(
                    "Ignoring obpc tag in add-on '{addon_name}': expected at least {} bytes, got {}",
                    ObserverPhysicsConstants::RECORDS_SIZE,
                    data.len()
                );
            }
        }
    }
    load_observer_physics_constants(archive)
}

fn camera_overridden(args: &Args) -> bool {
    args.target_x.is_some()
        || args.target_z.is_some()
        || args.zoom.is_some()
        || args.yaw.is_some()
        || args.pitch.is_some()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StartTeams {
    pub mode: i16,
    pub local_team: i16,
    pub players: Vec<u8>,
}

impl StartTeams {
    pub(crate) fn solo() -> Self {
        Self {
            mode: 2,
            local_team: LOCAL_PLAYER_TEAM,
            players: Vec::new(),
        }
    }

    pub(crate) fn of(sim: &Simulation) -> Self {
        Self {
            mode: sim.engine.mode,
            local_team: sim.engine.local_team(),
            players: sim.engine.players.teams.iter().map(|t| t.players).collect(),
        }
    }

    fn claimed(&self, team: i16) -> bool {
        usize::try_from(team)
            .ok()
            .and_then(|t| self.players.get(t))
            .is_some_and(|&n| n != 0)
    }
}

pub(crate) fn start_observer_marker<'a>(
    mesh_tag: &'a MeshTag,
    teams: &StartTeams,
) -> Option<&'a MarkerEntry> {
    let any_claimed = teams.mode == 0 || (teams.mode == 1 && teams.local_team == -1);
    let mut fallback = None;
    for marker in mesh_tag.observer_markers() {
        let Some(team) = mesh_tag.palette_for_marker(marker).map(|p| p.team_index()) else {
            continue;
        };
        if team == -1 {
            continue;
        }
        if team == teams.local_team || (any_claimed && teams.claimed(team)) {
            return Some(marker);
        }
        fallback.get_or_insert(marker);
    }
    fallback
}

fn start_observer(
    mesh_tag: &MeshTag,
    args: &Args,
    teams: &StartTeams,
    cell_size: f32,
) -> Option<(f32, f32, f32, f32)> {
    match args.observer.as_deref() {
        Some(&[x, y, facing, zoom]) => Some((x, y, facing, zoom)),
        _ if camera_overridden(args) => None,
        _ => Some(match start_observer_marker(mesh_tag, teams) {
            Some(marker) => (
                marker.x as f32 / MarkerEntry::WORLD_ONE,
                marker.y as f32 / MarkerEntry::WORLD_ONE,
                marker.yaw_radians(),
                myth_observer::START_ZOOM,
            ),
            None => (
                f32::from(mesh_tag.cell_width) * cell_size * 0.5,
                f32::from(mesh_tag.cell_height) * cell_size * 0.5,
                0.0,
                myth_observer::START_ZOOM,
            ),
        }),
    }
}

const MESH_MIN_ZOOM_OFFSET: usize = 0x248;

pub(crate) fn start_min_zoom(mesh_data: &[u8], teams: &StartTeams, restoring: bool) -> f32 {
    let standard = myth_observer::MIN_ZOOM_STANDARD;
    let extended = myth_observer::MIN_ZOOM_EXTENDED;
    if !restoring && (teams.mode == 0 || (teams.mode == 1 && teams.local_team == -1)) {
        return extended;
    }
    let mesh = mesh_data
        .get(MESH_MIN_ZOOM_OFFSET..MESH_MIN_ZOOM_OFFSET + 4)
        .map_or(0.0, |b| f32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if (extended..=standard).contains(&mesh) {
        mesh
    } else {
        standard
    }
}

pub(crate) fn start_observer_state(
    mesh_tag: &MeshTag,
    args: &Args,
    teams: &StartTeams,
) -> Option<camera_control::ObserverState> {
    start_observer(mesh_tag, args, teams, 1.0).map(|(x, y, facing, zoom)| {
        camera_control::ObserverState {
            x,
            y,
            z: myth_observer::START_HEIGHT,
            facing,
            pitch: camera_control::START_PITCH,
            zoom,
        }
    })
}

#[cfg(all(test, feature = "slow-tests"))]
pub(crate) fn initial_camera(mesh_tag: &MeshTag, args: &Args) -> Camera {
    initial_camera_for(mesh_tag, args, &StartTeams::solo())
}

pub(crate) fn initial_camera_for(mesh_tag: &MeshTag, args: &Args, teams: &StartTeams) -> Camera {
    initial_camera_with(mesh_tag, args, teams, 1.0)
}

pub(crate) fn initial_camera_with(
    mesh_tag: &MeshTag,
    args: &Args,
    teams: &StartTeams,
    cell_size: f32,
) -> Camera {
    initial_camera_with_limits(mesh_tag, args, teams, cell_size, None)
}

pub(crate) fn initial_camera_with_limits(
    mesh_tag: &MeshTag,
    args: &Args,
    teams: &StartTeams,
    cell_size: f32,
    limits: Option<&ObserverLimits>,
) -> Camera {
    let observer = start_observer_marker(mesh_tag, teams);
    if let Some((mut col, mut row, facing, zoom)) = start_observer(mesh_tag, args, teams, cell_size)
    {
        if args.observer.is_none()
            && let Some(limits) = limits
        {
            let [low_y, low_x, high_y, high_x] = limits.edges(facing);
            col = col.max(low_x).min(high_x);
            row = row.max(low_y).min(high_y);
        }
        let ground = |c: f32, r: f32| mesh_tag.terrain_height_at(c / cell_size, r / cell_size);
        let ([ec, er, ez], pitch) = myth_observer::eye_and_pitch(col, row, facing, zoom, ground);
        let half_w = mesh_tag.cell_width as f32 * cell_size * 0.5;
        let half_d = mesh_tag.cell_height as f32 * cell_size * 0.5;
        let eye = [half_w - ec, ez, er - half_d];
        let ground_y = ground(col, row);
        info!(
            "Map-start observer camera: marker ({:.2}, {:.2}) facing {:.1} deg, eye height {:.2}, pitch {:.1} deg",
            col,
            row,
            facing.to_degrees(),
            ez,
            pitch.to_degrees()
        );
        return Camera::from_myth_observer(eye, facing, pitch, ground_y);
    }

    let target = if let (Some(x), Some(z)) = (args.target_x, args.target_z) {
        [x, 0.0, z]
    } else if let Some(marker) = observer {
        let (ox, oy, oz) = mesh_tag.marker_world_position(marker, 1.0);
        [ox, oy, oz]
    } else {
        [4.5, 0.0, 11.5]
    };
    Camera::new(
        target,
        args.zoom.unwrap_or(LEGACY_ZOOM),
        args.yaw.unwrap_or(LEGACY_YAW),
        args.pitch.unwrap_or(LEGACY_PITCH),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn teams(mode: i16, local_team: i16) -> StartTeams {
        StartTeams {
            mode,
            local_team,
            players: Vec::new(),
        }
    }

    fn mesh(min_zoom: f32) -> Vec<u8> {
        let mut data = vec![0u8; 0x300];
        data[0x248..0x24c].copy_from_slice(&min_zoom.to_be_bytes());
        data
    }

    #[test]
    fn the_start_min_zoom_follows_the_mode() {
        let standard = myth_observer::MIN_ZOOM_STANDARD;
        let extended = myth_observer::MIN_ZOOM_EXTENDED;
        let own = mesh(-3.0);
        assert_eq!(start_min_zoom(&own, &teams(0, 0), false), extended);
        assert_eq!(start_min_zoom(&own, &teams(1, -1), false), extended);
        assert_eq!(start_min_zoom(&own, &teams(2, 0), false), -3.0);
        assert_eq!(start_min_zoom(&own, &teams(1, 3), false), -3.0);
        assert_eq!(start_min_zoom(&own, &teams(0, 0), true), -3.0);
        assert_eq!(start_min_zoom(&own, &teams(1, -1), true), -3.0);
        assert_eq!(start_min_zoom(&mesh(-5.0), &teams(2, 0), false), extended);
        assert_eq!(
            start_min_zoom(&mesh(standard), &teams(2, 0), false),
            standard
        );
        assert_eq!(start_min_zoom(&mesh(0.0), &teams(2, 0), false), standard);
        assert_eq!(start_min_zoom(&mesh(-5.5), &teams(1, 0), false), standard);
        assert_eq!(
            start_min_zoom(&mesh(f32::NAN), &teams(2, 0), false),
            standard
        );
        assert_eq!(start_min_zoom(&[], &teams(2, 0), false), standard);
        assert_eq!(start_min_zoom(&[], &teams(0, 0), false), extended);
    }

    fn encode_obpc_tag(c: &ObserverPhysicsConstants) -> [u8; 256] {
        let mut buf = [0u8; 256];
        let axes = [
            c.forward,
            c.strafe,
            c.turn,
            c.orbit,
            c.unknown_0x60,
            c.unknown_0x78,
            c.zoom,
        ];
        for (i, a) in axes.iter().enumerate() {
            let base = i * 24;
            let fields = [
                a.negative_max,
                a.negative_acceleration,
                a.negative_deceleration,
                a.positive_max,
                a.positive_acceleration,
                a.positive_deceleration,
            ];
            for (j, v) in fields.iter().enumerate() {
                buf[base + j * 4..base + (j + 1) * 4].copy_from_slice(&v.to_be_bytes());
            }
        }
        buf
    }

    fn write_monolith_with_single_tag(
        path: &Path,
        header_type: i16,
        version: u16,
        plugin_name: &str,
        group: [u8; 4],
        id: [u8; 4],
        payload: &[u8],
    ) {
        use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
        let data_offset = (SBMonoHeader::SIZE + SBTagHeader::SIZE) as i32;
        let total_size = data_offset as u32 + payload.len() as u32;
        let mono = SBMonoHeader {
            r#type: header_type,
            version,
            name: encode_c_string::<32>(plugin_name),
            description: encode_c_string::<64>(""),
            entry_tag_count: 0,
            tag_list_count: 1,
            checksum: [0xc0, 0xcb, 0x22, 0x9b],
            flags: 0,
            size: total_size,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: SBMonoHeader::SIG_DNG2,
        };
        let tag = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string::<32>("observer physics constants"),
            tag_type: FourCC::new(group),
            tag_id: FourCC::new(id),
            tag_data_offset: data_offset,
            tag_data_size: payload.len() as i32,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index: -1,
            signature: SBTagHeader::SIGNATURE,
        };
        let mut bytes = Vec::with_capacity(total_size as usize);
        mono.write(&mut bytes).unwrap();
        tag.write(&mut bytes).unwrap();
        bytes.extend_from_slice(payload);
        std::fs::write(path, bytes).unwrap();
    }

    fn write_loose_tag(path: &Path, name: &str, group: [u8; 4], id: [u8; 4], payload: &[u8]) {
        use mandrake_tag::header::{SBTagHeader, encode_c_string};
        let tag = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string::<32>(name),
            tag_type: FourCC::new(group),
            tag_id: FourCC::new(id),
            tag_data_offset: SBTagHeader::SIZE as i32,
            tag_data_size: 0,
            user_data: u32::MAX,
            version: 1,
            destination: 0,
            owner_index: -1,
            signature: SBTagHeader::SIGNATURE,
        };
        let mut bytes = Vec::with_capacity(SBTagHeader::SIZE + payload.len());
        tag.write(&mut bytes).unwrap();
        bytes.extend_from_slice(payload);
        std::fs::write(path, bytes).unwrap();
    }

    fn modern_camera_constants() -> ObserverPhysicsConstants {
        use mandrake_view::camera::myth_observer::AxisConstants;
        let sym = |max, acc, dec| AxisConstants {
            negative_max: max,
            negative_acceleration: acc,
            negative_deceleration: dec,
            positive_max: max,
            positive_acceleration: acc,
            positive_deceleration: dec,
        };
        ObserverPhysicsConstants {
            forward: sym(295, 59, 32),
            strafe: sym(295, 59, 32),
            turn: sym(654, 163, 163),
            orbit: sym(654, 197, 163),
            unknown_0x60: sym(17, 5, 5),
            unknown_0x78: sym(34, 34, 34),
            zoom: sym(8192, 1310, 1310),
        }
    }

    #[test]
    fn type6_camera_addon_overrides_base_archive_obpc_and_respects_precedence() {
        let root = std::env::temp_dir().join(format!("m2-camera-addon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();

        let base_constants = ObserverPhysicsConstants::BUILT_IN;
        let base_archive_path = tags_dir.join("small install");
        write_monolith_with_single_tag(
            &base_archive_path,
            0,
            1,
            "small install",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&base_constants),
        );
        let base_archive = TagArchive::open(
            mandrake_common::game_vfs(),
            &base_archive_path.to_string_lossy(),
        )
        .unwrap();

        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            base_constants,
            "without a camera add-on, uses the base archive obpc tag"
        );

        let modern = modern_camera_constants();
        write_monolith_with_single_tag(
            &plugins_dir.join("Modern Camera Addon"),
            mandrake_tag::tag_files::TYPE_ADDON,
            100,
            "Modern Camera Addon",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&modern),
        );
        write_monolith_with_single_tag(
            &plugins_dir.join("Magma - HD Megapack 1of2"),
            mandrake_tag::tag_files::TYPE_ADDON,
            101,
            "Magma - HD Megapack 1of2",
            *b"dmap",
            *b"test",
            &[0u8; 16],
        );

        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            modern,
            "type-6 Modern Camera Addon overrides the base archive obpc tag"
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Stock,
                true,
                &base_archive,
            ),
            base_constants,
            "stock camera choice ignores installed camera add-on"
        );

        let explicit_unrelated =
            crate::map_load::explicit_addon_names(&["Magma - HD Megapack 1of2".to_owned()], &[]);
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &explicit_unrelated,
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            modern,
            "explicit graphics pack without obpc still picks up auto-discovered camera add-on"
        );

        let mut turbo = modern;
        turbo.forward.positive_max = 400;
        turbo.forward.negative_max = 400;
        write_monolith_with_single_tag(
            &plugins_dir.join("Turbo Camera Addon"),
            mandrake_tag::tag_files::TYPE_ADDON,
            105,
            "Turbo Camera Addon",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&turbo),
        );

        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            turbo,
            "higher-version type-6 camera add-on wins by default"
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Named("Modern Camera Addon".to_owned()),
                true,
                &base_archive,
            ),
            modern,
            "named camera add-on selects exact pack over higher-version add-on"
        );

        let explicit_modern =
            crate::map_load::explicit_addon_names(&[], &["Modern Camera Addon".to_owned()]);
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &explicit_modern,
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            modern,
            "explicit --plugin / --enhancement-packs selection overrides default add-on order"
        );

        write_monolith_with_single_tag(
            &plugins_dir.join("Broken Camera Addon"),
            mandrake_tag::tag_files::TYPE_ADDON,
            200,
            "Broken Camera Addon",
            *b"obpc",
            *b"obpc",
            &[0u8; 16],
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            base_constants,
            "truncated obpc tag in highest-precedence add-on falls back to base archive"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_observer_constants_override_addons_and_respect_flags() {
        let root = std::env::temp_dir().join(format!("m2-camera-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        let local_obpc_dir = root.join("local/observer constants");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&local_obpc_dir).unwrap();

        let base_constants = ObserverPhysicsConstants::BUILT_IN;
        let base_archive_path = tags_dir.join("small install");
        write_monolith_with_single_tag(
            &base_archive_path,
            0,
            1,
            "small install",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&base_constants),
        );
        let base_archive = TagArchive::open(
            mandrake_common::game_vfs(),
            &base_archive_path.to_string_lossy(),
        )
        .unwrap();

        let addon_constants = modern_camera_constants();
        write_monolith_with_single_tag(
            &plugins_dir.join("Modern Camera Addon"),
            mandrake_tag::tag_files::TYPE_ADDON,
            100,
            "Modern Camera Addon",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&addon_constants),
        );

        let mut local_constants = addon_constants;
        local_constants.forward.positive_max = 512;
        local_constants.forward.negative_max = 512;
        let loose_path = local_obpc_dir.join("observer constants");
        write_loose_tag(
            &loose_path,
            "observer constants",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&local_constants),
        );

        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            local_constants,
            "local/observer constants overrides both add-ons and base archive in auto mode"
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                false,
                &base_archive,
            ),
            addon_constants,
            "--no-local skips local/observer constants and falls back to add-on"
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Stock,
                true,
                &base_archive,
            ),
            base_constants,
            "stock camera choice skips local/observer constants"
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Named("Modern Camera Addon".to_owned()),
                true,
                &base_archive,
            ),
            addon_constants,
            "named camera add-on skips local/observer constants"
        );

        write_loose_tag(
            &loose_path,
            "observer constants",
            *b"obpc",
            *b"obpc",
            &[0u8; 16],
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            addon_constants,
            "truncated loose obpc tag falls back to camera add-on"
        );

        std::fs::remove_file(plugins_dir.join("Modern Camera Addon")).unwrap();
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &base_archive,
            ),
            base_constants,
            "truncated loose obpc tag falls back to base archive when no add-on is installed"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_obpc_in_addons_and_archive_falls_back_to_shipped_tag() {
        let root =
            std::env::temp_dir().join(format!("m2-camera-addon-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        std::fs::create_dir_all(&tags_dir).unwrap();
        let archive_path = tags_dir.join("small install");
        write_monolith_with_single_tag(
            &archive_path,
            0,
            1,
            "small install",
            *b"stli",
            *b"none",
            &[0u8; 8],
        );
        let archive =
            TagArchive::open(mandrake_common::game_vfs(), &archive_path.to_string_lossy()).unwrap();

        assert_eq!(
            load_observer_physics_constants_with_addons(
                &archive_path,
                &[],
                &mandrake_conf::AddonChoice::Auto,
                true,
                &archive,
            ),
            ObserverPhysicsConstants::SHIPPED_TAG
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stock_camera_choice_bypasses_local_merged_archive_obpc() {
        let root = std::env::temp_dir().join(format!(
            "m2-camera-stock-bypass-local-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tags_dir = root.join("tags");
        let local_obpc_dir = root.join("local/observer constants");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&local_obpc_dir).unwrap();

        let stock_constants = ObserverPhysicsConstants::BUILT_IN;
        let base_archive_path = tags_dir.join("small install");
        write_monolith_with_single_tag(
            &base_archive_path,
            0,
            1,
            "small install",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&stock_constants),
        );

        let mut local_constants = modern_camera_constants();
        local_constants.forward.positive_max = 512;
        local_constants.forward.negative_max = 512;
        write_loose_tag(
            &local_obpc_dir.join("observer constants"),
            "observer constants",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&local_constants),
        );

        let merged_archive_path = tags_dir.join("local merged");
        write_monolith_with_single_tag(
            &merged_archive_path,
            0,
            1,
            "local merged",
            *b"obpc",
            *b"obpc",
            &encode_obpc_tag(&local_constants),
        );
        let merged_archive = TagArchive::open(
            mandrake_common::game_vfs(),
            &merged_archive_path.to_string_lossy(),
        )
        .unwrap();

        assert_eq!(
            load_observer_physics_constants(&merged_archive),
            local_constants
        );
        assert_eq!(
            load_observer_physics_constants_with_addons(
                &base_archive_path,
                &[],
                &mandrake_conf::AddonChoice::Stock,
                true,
                &merged_archive,
            ),
            stock_constants,
            "stock camera choice reads stock obpc from archive_path instead of local/-merged archive"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
