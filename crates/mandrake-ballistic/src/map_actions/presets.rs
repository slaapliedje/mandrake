#[derive(Clone, Copy, Debug)]
pub struct KnownActionType {
    pub tag: u32,
    pub code: &'static str,
    pub label: &'static str,
}

pub(super) const fn fcc_u32(b: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*b)
}

pub const KNOWN_ACTION_TYPES: &[KnownActionType] = &[
    KnownActionType {
        tag: u32::MAX,
        code: "none",
        label: "Container",
    },
    KnownActionType {
        tag: fcc_u32(b"acli"),
        code: "acli",
        label: "Action List",
    },
    KnownActionType {
        tag: fcc_u32(b"assa"),
        code: "assa",
        label: "Assassinate",
    },
    KnownActionType {
        tag: fcc_u32(b"atta"),
        code: "atta",
        label: "Attack",
    },
    KnownActionType {
        tag: fcc_u32(b"chic"),
        code: "chic",
        label: "Chicken",
    },
    KnownActionType {
        tag: fcc_u32(b"ctrl"),
        code: "ctrl",
        label: "Unit Control",
    },
    KnownActionType {
        tag: fcc_u32(b"deer"),
        code: "deer",
        label: "Deer",
    },
    KnownActionType {
        tag: fcc_u32(b"endg"),
        code: "endg",
        label: "End Game",
    },
    KnownActionType {
        tag: fcc_u32(b"fade"),
        code: "fade",
        label: "Fade",
    },
    KnownActionType {
        tag: fcc_u32(b"foll"),
        code: "foll",
        label: "Follow",
    },
    KnownActionType {
        tag: fcc_u32(b"gene"),
        code: "gene",
        label: "General Action",
    },
    KnownActionType {
        tag: fcc_u32(b"geom"),
        code: "geom",
        label: "Geometry Filter",
    },
    KnownActionType {
        tag: fcc_u32(b"girl"),
        code: "girl",
        label: "Guerrilla",
    },
    KnownActionType {
        tag: fcc_u32(b"guar"),
        code: "guar",
        label: "Guard",
    },
    KnownActionType {
        tag: fcc_u32(b"legi"),
        code: "legi",
        label: "Legion",
    },
    KnownActionType {
        tag: fcc_u32(b"lock"),
        code: "lock",
        label: "Lock",
    },
    KnownActionType {
        tag: fcc_u32(b"look"),
        code: "look",
        label: "Look",
    },
    KnownActionType {
        tag: fcc_u32(b"mean"),
        code: "mean",
        label: "Melee Attack Nearby",
    },
    KnownActionType {
        tag: fcc_u32(b"mece"),
        code: "mece",
        label: "Mesh Cell",
    },
    KnownActionType {
        tag: fcc_u32(b"mele"),
        code: "mele",
        label: "Melee",
    },
    KnownActionType {
        tag: fcc_u32(b"moma"),
        code: "moma",
        label: "Move Marker",
    },
    KnownActionType {
        tag: fcc_u32(b"move"),
        code: "move",
        label: "Move",
    },
    KnownActionType {
        tag: fcc_u32(b"mung"),
        code: "mung",
        label: "Munger",
    },
    KnownActionType {
        tag: fcc_u32(b"obac"),
        code: "obac",
        label: "Object Action",
    },
    KnownActionType {
        tag: fcc_u32(b"obco"),
        code: "obco",
        label: "Object Control",
    },
    KnownActionType {
        tag: fcc_u32(b"obmo"),
        code: "obmo",
        label: "Observer Movement",
    },
    KnownActionType {
        tag: fcc_u32(b"part"),
        code: "part",
        label: "Particle System",
    },
    KnownActionType {
        tag: fcc_u32(b"plat"),
        code: "plat",
        label: "Platoon",
    },
    KnownActionType {
        tag: fcc_u32(b"plmo"),
        code: "plmo",
        label: "Platoon Movement",
    },
    KnownActionType {
        tag: fcc_u32(b"skan"),
        code: "skan",
        label: "Skeletal Animation",
    },
    KnownActionType {
        tag: fcc_u32(b"snif"),
        code: "snif",
        label: "Sniff",
    },
    KnownActionType {
        tag: fcc_u32(b"soar"),
        code: "soar",
        label: "Soar",
    },
    KnownActionType {
        tag: fcc_u32(b"soun"),
        code: "soun",
        label: "Sound",
    },
    KnownActionType {
        tag: fcc_u32(b"spwn"),
        code: "spwn",
        label: "Spawn",
    },
    KnownActionType {
        tag: fcc_u32(b"squa"),
        code: "squa",
        label: "Squad",
    },
    KnownActionType {
        tag: fcc_u32(b"suic"),
        code: "suic",
        label: "Suicide",
    },
    KnownActionType {
        tag: fcc_u32(b"surr"),
        code: "surr",
        label: "Surround",
    },
    KnownActionType {
        tag: fcc_u32(b"swsc"),
        code: "swsc",
        label: "Switch Scenery",
    },
    KnownActionType {
        tag: fcc_u32(b"tuni"),
        code: "tuni",
        label: "Test Unit",
    },
    KnownActionType {
        tag: fcc_u32(b"wand"),
        code: "wand",
        label: "Wander",
    },
];

pub const DEACTIVATES_OPTIONS: &[(i16, &str)] = &[
    (0, "On Trigger (0)"),
    (1, "On Execution (1)"),
    (2, "On Success (2)"),
    (3, "Never (3)"),
    (4, "On Failure (4)"),
];

pub const KNOWN_FORMATIONS: &[(i32, &str)] = &[
    (0, "Short Line"),
    (1, "Long Line"),
    (2, "Loose Line"),
    (3, "Staggered Line"),
    (4, "Tight Box"),
    (5, "Rabble"),
    (6, "Shallow Encirclement"),
    (7, "Deep Encirclement"),
    (8, "Vanguard"),
    (9, "Circle"),
];

#[derive(Clone, Copy, Debug)]
pub struct ParamPreset {
    pub field: [u8; 4],
    pub kind: i16,
    pub label: &'static str,
}

pub const CHAINING_PARAM_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"acos",
        kind: 3,
        label: "Activate on Success",
    },
    ParamPreset {
        field: *b"acof",
        kind: 3,
        label: "Activate on Failure",
    },
    ParamPreset {
        field: *b"acot",
        kind: 3,
        label: "Activate on Trigger",
    },
    ParamPreset {
        field: *b"acoa",
        kind: 3,
        label: "Activate on Execution",
    },
    ParamPreset {
        field: *b"acod",
        kind: 3,
        label: "Activate on Deactivate",
    },
    ParamPreset {
        field: *b"acoe",
        kind: 3,
        label: "Activate on End",
    },
    ParamPreset {
        field: *b"deos",
        kind: 3,
        label: "Deactivate on Success",
    },
    ParamPreset {
        field: *b"deoa",
        kind: 3,
        label: "Deactivate on Execution",
    },
    ParamPreset {
        field: *b"deod",
        kind: 3,
        label: "Deactivate on Deactivate",
    },
    ParamPreset {
        field: *b"deof",
        kind: 3,
        label: "Deactivate on Failure",
    },
    ParamPreset {
        field: *b"inhi",
        kind: 3,
        label: "Inhibit Actions",
    },
    ParamPreset {
        field: *b"link",
        kind: 3,
        label: "Link Parameters From",
    },
    ParamPreset {
        field: *b"prer",
        kind: 3,
        label: "Prerequisite Actions",
    },
];

const MOVE_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"wayp",
        kind: 13,
        label: "Waypoints",
    },
    ParamPreset {
        field: *b"dest",
        kind: 13,
        label: "Destination",
    },
    ParamPreset {
        field: *b"form",
        kind: 5,
        label: "Formation",
    },
    ParamPreset {
        field: *b"faci",
        kind: 4,
        label: "Facing Angle",
    },
    ParamPreset {
        field: *b"mora",
        kind: 6,
        label: "Movement Radius",
    },
    ParamPreset {
        field: *b"retu",
        kind: 0,
        label: "Return Flag",
    },
];

const ATTA_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"targ",
        kind: 2,
        label: "Target Monsters",
    },
    ParamPreset {
        field: *b"obje",
        kind: 2,
        label: "Object Targets",
    },
    ParamPreset {
        field: *b"wayp",
        kind: 13,
        label: "Waypoints",
    },
    ParamPreset {
        field: *b"form",
        kind: 5,
        label: "Formation",
    },
    ParamPreset {
        field: *b"atgr",
        kind: 0,
        label: "Attack Ground",
    },
];

const CTRL_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"visi",
        kind: 0,
        label: "Visible",
    },
    ParamPreset {
        field: *b"invi",
        kind: 0,
        label: "Invisible",
    },
    ParamPreset {
        field: *b"cont",
        kind: 0,
        label: "Controllable",
    },
    ParamPreset {
        field: *b"unco",
        kind: 0,
        label: "Uncontrollable",
    },
    ParamPreset {
        field: *b"heal",
        kind: 8,
        label: "Health Fraction",
    },
    ParamPreset {
        field: *b"team",
        kind: 5,
        label: "Team Index",
    },
    ParamPreset {
        field: *b"dest",
        kind: 13,
        label: "Teleport Point",
    },
    ParamPreset {
        field: *b"faci",
        kind: 4,
        label: "Facing Angle",
    },
    ParamPreset {
        field: *b"stne",
        kind: 0,
        label: "Stone",
    },
];

const TUNI_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"coun",
        kind: 5,
        label: "Count",
    },
    ParamPreset {
        field: *b"minc",
        kind: 5,
        label: "Minimum Count",
    },
    ParamPreset {
        field: *b"maxc",
        kind: 5,
        label: "Maximum Count",
    },
    ParamPreset {
        field: *b"dead",
        kind: 0,
        label: "Dead",
    },
    ParamPreset {
        field: *b"aliv",
        kind: 0,
        label: "Alive",
    },
    ParamPreset {
        field: *b"heal",
        kind: 8,
        label: "Health Fraction",
    },
    ParamPreset {
        field: *b"cent",
        kind: 13,
        label: "Center Point",
    },
    ParamPreset {
        field: *b"radi",
        kind: 6,
        label: "Radius",
    },
];

const GEOM_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"cent",
        kind: 13,
        label: "Center Point",
    },
    ParamPreset {
        field: *b"radi",
        kind: 6,
        label: "Radius",
    },
    ParamPreset {
        field: *b"poly",
        kind: 13,
        label: "Polygon Points",
    },
    ParamPreset {
        field: *b"clpo",
        kind: 0,
        label: "Closed Polygon",
    },
    ParamPreset {
        field: *b"team",
        kind: 5,
        label: "Team Index",
    },
    ParamPreset {
        field: *b"minc",
        kind: 5,
        label: "Min Count",
    },
    ParamPreset {
        field: *b"maxc",
        kind: 5,
        label: "Max Count",
    },
    ParamPreset {
        field: *b"resu",
        kind: 7,
        label: "Results Param Name",
    },
    ParamPreset {
        field: *b"inlo",
        kind: 7,
        label: "Input Location Field",
    },
];

const ACLI_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"acti",
        kind: 3,
        label: "Actions",
    },
    ParamPreset {
        field: *b"rand",
        kind: 0,
        label: "Random",
    },
    ParamPreset {
        field: *b"chan",
        kind: 8,
        label: "Chance",
    },
    ParamPreset {
        field: *b"coun",
        kind: 5,
        label: "Count",
    },
];

const SPWN_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Template Monsters",
    },
    ParamPreset {
        field: *b"dest",
        kind: 13,
        label: "Spawn Point",
    },
    ParamPreset {
        field: *b"cent",
        kind: 13,
        label: "Center Point",
    },
    ParamPreset {
        field: *b"radi",
        kind: 6,
        label: "Radius",
    },
    ParamPreset {
        field: *b"faci",
        kind: 4,
        label: "Facing Angle",
    },
    ParamPreset {
        field: *b"coun",
        kind: 5,
        label: "Spawn Count",
    },
];

const SOUN_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"soun",
        kind: 11,
        label: "Sound Tag",
    },
    ParamPreset {
        field: *b"cent",
        kind: 13,
        label: "Position",
    },
    ParamPreset {
        field: *b"radi",
        kind: 6,
        label: "Radius",
    },
    ParamPreset {
        field: *b"volu",
        kind: 8,
        label: "Volume",
    },
    ParamPreset {
        field: *b"soso",
        kind: 17,
        label: "Sound Source Marker",
    },
];

const ENDG_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"vict",
        kind: 0,
        label: "Victory",
    },
    ParamPreset {
        field: *b"defe",
        kind: 0,
        label: "Defeat",
    },
    ParamPreset {
        field: *b"stli",
        kind: 10,
        label: "Subtitle String List",
    },
    ParamPreset {
        field: *b"soun",
        kind: 11,
        label: "Sound Tag",
    },
];

const FADE_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"fain",
        kind: 0,
        label: "Fade In",
    },
    ParamPreset {
        field: *b"faou",
        kind: 0,
        label: "Fade Out",
    },
    ParamPreset {
        field: *b"dura",
        kind: 8,
        label: "Duration",
    },
    ParamPreset {
        field: *b"colo",
        kind: 5,
        label: "Color",
    },
];

const MUNG_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"acti",
        kind: 3,
        label: "Target Actions",
    },
    ParamPreset {
        field: *b"deac",
        kind: 3,
        label: "Deactivate Actions",
    },
    ParamPreset {
        field: *b"dele",
        kind: 3,
        label: "Delete Actions",
    },
    ParamPreset {
        field: *b"repl",
        kind: 3,
        label: "Replace Actions",
    },
    ParamPreset {
        field: *b"para",
        kind: 7,
        label: "Parameter Name",
    },
    ParamPreset {
        field: *b"nopa",
        kind: 0,
        label: "No Params Flag",
    },
];

const SWSC_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"scid",
        kind: 21,
        label: "Scenery Markers",
    },
    ParamPreset {
        field: *b"scen",
        kind: 22,
        label: "Scenery Tag",
    },
];

const OBMO_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"dest",
        kind: 18,
        label: "3D Camera Destination",
    },
    ParamPreset {
        field: *b"wayp",
        kind: 13,
        label: "2D Waypoints",
    },
    ParamPreset {
        field: *b"faci",
        kind: 4,
        label: "Facing Angle",
    },
    ParamPreset {
        field: *b"dura",
        kind: 8,
        label: "Duration",
    },
    ParamPreset {
        field: *b"stli",
        kind: 10,
        label: "Subtitle String List",
    },
];

const PART_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"cent",
        kind: 13,
        label: "Center Point",
    },
    ParamPreset {
        field: *b"radi",
        kind: 6,
        label: "Radius",
    },
    ParamPreset {
        field: *b"prgr",
        kind: 9,
        label: "Projectile Group",
    },
    ParamPreset {
        field: *b"lpgr",
        kind: 19,
        label: "Local Proj Group Marker",
    },
];

const OBAC_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"obje",
        kind: 15,
        label: "Object Markers",
    },
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"dest",
        kind: 13,
        label: "Destination",
    },
    ParamPreset {
        field: *b"proj",
        kind: 12,
        label: "Projectile Tag",
    },
    ParamPreset {
        field: *b"prgr",
        kind: 9,
        label: "Projectile Group",
    },
    ParamPreset {
        field: *b"visi",
        kind: 0,
        label: "Visible",
    },
];

const SKAN_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"mode",
        kind: 16,
        label: "Model Markers",
    },
    ParamPreset {
        field: *b"moan",
        kind: 20,
        label: "Model Anim Markers",
    },
    ParamPreset {
        field: *b"loop",
        kind: 0,
        label: "Loop Flag",
    },
];

const DEFAULT_PRESETS: &[ParamPreset] = &[
    ParamPreset {
        field: *b"subj",
        kind: 2,
        label: "Subject Monsters",
    },
    ParamPreset {
        field: *b"targ",
        kind: 2,
        label: "Target Monsters",
    },
    ParamPreset {
        field: *b"cent",
        kind: 13,
        label: "Center Point",
    },
    ParamPreset {
        field: *b"radi",
        kind: 6,
        label: "Radius",
    },
    ParamPreset {
        field: *b"wayp",
        kind: 13,
        label: "Waypoints",
    },
    ParamPreset {
        field: *b"acti",
        kind: 3,
        label: "Actions",
    },
    ParamPreset {
        field: *b"rect",
        kind: 14,
        label: "World Rectangle",
    },
];

pub fn action_type_presets(tag: u32) -> &'static [ParamPreset] {
    match tag {
        t if t == fcc_u32(b"move") => MOVE_PRESETS,
        t if t == fcc_u32(b"atta") => ATTA_PRESETS,
        t if t == fcc_u32(b"ctrl") => CTRL_PRESETS,
        t if t == fcc_u32(b"tuni") => TUNI_PRESETS,
        t if t == fcc_u32(b"geom") => GEOM_PRESETS,
        t if t == fcc_u32(b"acli") => ACLI_PRESETS,
        t if t == fcc_u32(b"spwn") => SPWN_PRESETS,
        t if t == fcc_u32(b"soun") => SOUN_PRESETS,
        t if t == fcc_u32(b"endg") => ENDG_PRESETS,
        t if t == fcc_u32(b"fade") => FADE_PRESETS,
        t if t == fcc_u32(b"mung") => MUNG_PRESETS,
        t if t == fcc_u32(b"swsc") => SWSC_PRESETS,
        t if t == fcc_u32(b"obmo") => OBMO_PRESETS,
        t if t == fcc_u32(b"part") => PART_PRESETS,
        t if t == fcc_u32(b"obac") || t == fcc_u32(b"obco") => OBAC_PRESETS,
        t if t == fcc_u32(b"skan") => SKAN_PRESETS,
        _ => DEFAULT_PRESETS,
    }
}
