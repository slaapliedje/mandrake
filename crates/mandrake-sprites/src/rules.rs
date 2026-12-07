//! How a game draws its objects: sprite scale and bobbing, which objects are seen, the pass
//! order (Myth II or The Fallen Lords).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassRule {
    Myth2,
    Tfl,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClientRules {
    pub sprite_scale: f32,
    pub sprites_bob: bool,
    pub sight: ObjectSight,
    pub water_only_flag: u32,
    pub water_cells: u8,
    pub reflect_cells: u8,
    pub bucket_depth: bool,
    pub lightning_first: bool,
    pub pass: PassRule,
}

impl ClientRules {
    pub const MYTH2: Self = Self {
        sprite_scale: 1.0,
        sprites_bob: true,
        sight: ObjectSight::All,
        water_only_flag: 0,
        water_cells: 0,
        reflect_cells: 0,
        bucket_depth: false,
        lightning_first: false,
        pass: PassRule::Myth2,
    };
    pub const TFL: Self = Self {
        sprite_scale: 7.0 / 10.0,
        sprites_bob: false,
        sight: ObjectSight::Tfl,
        water_only_flag: 0x4000,
        water_cells: 0x18,
        reflect_cells: 0x38,
        bucket_depth: true,
        lightning_first: true,
        pass: PassRule::Tfl,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectSight {
    All,
    Tfl,
}

impl ObjectSight {
    pub fn rule(self, flags: u32, bits: u8, explored: bool) -> Option<bool> {
        match self {
            Self::All => Some(true),
            Self::Tfl => {
                if flags & 0x200 != 0 || !explored {
                    return None;
                }
                if flags & 0x100 != 0 && flags & 0x400_0000 == 0 {
                    return Some(true);
                }
                (bits & 1 != 0).then_some(bits & 2 != 0 && flags & 0x1000_0000 == 0)
            }
        }
    }
}
