use std::collections::HashMap;
use std::sync::Arc;

use mandrake_common::{FourCC, LocalRandom};
use mandrake_session::MenuTrack;
use mandrake_tag::font::{self, FontFamily, RgbColor, TextLocale};
use mandrake_tag::interface::{
    INTERFACE_FONT_COUNT, InterfaceDefinition, STANDARD_INTERFACE_DEFINITION,
};
use mandrake_tag::{DialogDefinition, TagLookup};
use mandrake_view::interface_bitmap::InterfaceArt;

pub const BAIE: FourCC = FourCC(*b"baie");
const DIALOG_COLORS_SEQUENCE: i32 = 13;

pub const M3_FONT_COUNT: usize = 6;
pub const M3_FONT_IDS: [FourCC; M3_FONT_COUNT] = [
    FourCC(*b"m3s1"),
    FourCC(*b"m3s2"),
    FourCC(*b"m3s3"),
    FourCC(*b"m3s4"),
    FourCC(*b"m3s5"),
    FourCC(*b"m3s6"),
];

type TagSource = Box<dyn Fn(FourCC, FourCC) -> Option<Vec<u8>>>;
type BesideSource = Box<dyn Fn(FourCC, FourCC, (FourCC, FourCC)) -> Option<Vec<u8>>>;
type BesideArt = HashMap<(FourCC, (FourCC, FourCC)), Option<Arc<InterfaceArt>>>;
pub type CampaignArtSource = Box<dyn Fn(&[String], FourCC) -> Option<Vec<u8>>>;
pub type WallClockSource = Box<dyn Fn() -> i64>;

pub struct Resources {
    source: TagSource,
    beside: Option<BesideSource>,
    beside_art: BesideArt,
    campaign_art: Option<CampaignArtSource>,
    plugin_art: HashMap<(Vec<String>, FourCC), Option<Arc<InterfaceArt>>>,
    art: HashMap<FourCC, Option<Arc<InterfaceArt>>>,
    strings: HashMap<FourCC, Vec<Vec<u8>>>,
    raw_strings: HashMap<FourCC, Vec<Vec<u8>>>,
    fonts: [Option<Arc<FontFamily>>; INTERFACE_FONT_COUNT],
    m3_fonts: [Option<Arc<FontFamily>>; M3_FONT_COUNT],
    locale: TextLocale,
    random: LocalRandom,
    last_track: Option<FourCC>,
    edit_ring: Option<RgbColor>,
    wall_clock: Option<WallClockSource>,
}

impl std::fmt::Debug for Resources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resources")
            .field("art", &self.art.len())
            .finish_non_exhaustive()
    }
}

impl Resources {
    pub fn new(tags: TagLookup) -> Self {
        let tags = Arc::new(tags);
        let beside = tags.clone();
        let mut res = Self::from_source(move |group, id| tags.get(group, id));
        res.beside = Some(Box::new(move |group, id, near| {
            beside.get_beside(group, id, near)
        }));
        res
    }

    pub fn from_source(source: impl Fn(FourCC, FourCC) -> Option<Vec<u8>> + 'static) -> Self {
        let inte = source(FourCC(*b"inte"), STANDARD_INTERFACE_DEFINITION)
            .and_then(|d| InterfaceDefinition::from_bytes(&d).ok());
        let fonts = std::array::from_fn(|i| {
            let id = inte.as_ref()?.font(i)?;
            let mut family = FontFamily::load(id, |id| source(FourCC(*b"font"), id)).ok()?;
            if i == 0 {
                family.adjust_line_height(-2);
            }
            Some(Arc::new(family))
        });
        let m3_fonts = std::array::from_fn(|i| {
            FontFamily::load(M3_FONT_IDS[i], |id| source(FourCC(*b"font"), id))
                .ok()
                .map(Arc::new)
        });
        let locale = source(FourCC(*b"stli"), font::TEXT_LOCALE_ID).map_or_else(
            || TextLocale::from_stli_bytes(&[]),
            |d| TextLocale::from_stli_bytes(&d),
        );
        Self {
            source: Box::new(source),
            beside: None,
            beside_art: HashMap::new(),
            campaign_art: None,
            plugin_art: HashMap::new(),
            art: HashMap::new(),
            strings: HashMap::new(),
            raw_strings: HashMap::new(),
            fonts,
            m3_fonts,
            locale,
            random: LocalRandom::new(0),
            last_track: None,
            edit_ring: None,
            wall_clock: None,
        }
    }

    pub fn set_random_seed(&mut self, seed: u32) {
        self.random = LocalRandom::new(seed);
    }

    pub fn next_menu_track(&mut self, tracks: &[MenuTrack]) -> Option<FourCC> {
        let roll = self.random.next_u16();
        let tag = pick_menu_track(tracks, self.last_track, roll)?;
        self.last_track = Some(tag);
        Some(tag)
    }

    pub fn art(&mut self, id: FourCC) -> Option<Arc<InterfaceArt>> {
        let source = &self.source;
        self.art
            .entry(id)
            .or_insert_with(|| {
                let art = source(FourCC(*b".256"), id)
                    .and_then(InterfaceArt::from_bytes)
                    .map(Arc::new);
                if art.is_none() {
                    tracing::warn!(%id, "dialogs: no .256 tag");
                }
                art
            })
            .clone()
    }

    /// Drops the decoded pictures (each read again when next drawn). The caches only grow, by
    /// every level's briefing and debriefing art; a memory-tight host (the Apollo V4) empties
    /// them when a level starts.
    pub fn forget_art(&mut self) {
        self.art.clear();
        self.beside_art.clear();
        self.plugin_art.clear();
    }

    pub fn art_beside(&mut self, id: FourCC, near: (FourCC, FourCC)) -> Option<Arc<InterfaceArt>> {
        let Some(beside) = &self.beside else {
            return self.art(id);
        };
        self.beside_art
            .entry((id, near))
            .or_insert_with(|| {
                beside(FourCC(*b".256"), id, near)
                    .and_then(InterfaceArt::from_bytes)
                    .map(Arc::new)
            })
            .clone()
    }

    pub fn set_campaign_art(&mut self, source: CampaignArtSource) {
        self.campaign_art = Some(source);
    }

    pub fn invalidate_plugin_art_cache(&mut self) {
        self.plugin_art.clear();
    }

    pub fn art_of_plugins(&mut self, plugins: &[String], id: FourCC) -> Option<Arc<InterfaceArt>> {
        if plugins.is_empty() {
            return self.art(id);
        }
        let Some(source) = &self.campaign_art else {
            return self.art(id);
        };
        self.plugin_art
            .entry((plugins.to_vec(), id))
            .or_insert_with(|| {
                source(plugins, id)
                    .and_then(InterfaceArt::from_bytes)
                    .map(Arc::new)
            })
            .clone()
    }

    pub fn dialog(&self, id: FourCC) -> Option<DialogDefinition> {
        let Some(bytes) = (self.source)(FourCC(*b"bina"), id) else {
            tracing::warn!(%id, "dialogs: no bina tag");
            return None;
        };
        let mut def = match DialogDefinition::from_bytes(&bytes) {
            Ok(def) => def,
            Err(e) => {
                tracing::warn!(%id, "dialogs: {e}");
                return None;
            }
        };
        if let Some(ditl) = (self.source)(FourCC(*b"ditl"), id) {
            def.apply_ditl(&ditl);
        }
        let mut stli_cache: HashMap<FourCC, Vec<Vec<u8>>> = HashMap::new();
        def.resolve_stli_refs(|stli_id, index| {
            let lines = stli_cache.entry(stli_id).or_insert_with(|| {
                (self.source)(FourCC(*b"stli"), stli_id)
                    .map(|d| mandrake_tag::dialog::parse_stli_lines_raw(&d))
                    .unwrap_or_default()
            });
            lines.get(index).cloned()
        });
        Some(def)
    }

    pub fn tag(&self, group: FourCC, id: FourCC) -> Option<Vec<u8>> {
        (self.source)(group, id)
    }

    pub fn tag_beside(&self, group: FourCC, id: FourCC, near: (FourCC, FourCC)) -> Option<Vec<u8>> {
        if let Some(beside) = &self.beside
            && let Some(bytes) = beside(group, id, near)
        {
            return Some(bytes);
        }
        (self.source)(group, id)
    }

    pub fn string_list_beside(&mut self, id: FourCC, near: (FourCC, FourCC)) -> Vec<Vec<u8>> {
        self.tag_beside(FourCC(*b"stli"), id, near)
            .map(|d| mandrake_tag::mesh_links::string_list_lines(&d))
            .unwrap_or_default()
    }

    pub fn string_list(&mut self, id: FourCC) -> &[Vec<u8>] {
        let source = &self.source;
        self.strings
            .entry(id)
            .or_insert_with(|| {
                source(FourCC(*b"stli"), id)
                    .map(|d| mandrake_tag::mesh_links::string_list_lines(&d))
                    .unwrap_or_default()
            })
            .as_slice()
    }

    pub fn string_line(&mut self, id: FourCC, index: usize) -> &[u8] {
        self.string_list(id).get(index).map_or(&[], Vec::as_slice)
    }

    pub fn raw_string_list(&mut self, id: FourCC) -> &[Vec<u8>] {
        let source = &self.source;
        self.raw_strings
            .entry(id)
            .or_insert_with(|| {
                source(FourCC(*b"stli"), id)
                    .map(|d| mandrake_tag::dialog::parse_stli_lines_raw(&d))
                    .unwrap_or_default()
            })
            .as_slice()
    }

    pub fn raw_string_line(&mut self, id: FourCC, index: usize) -> &[u8] {
        self.raw_string_list(id)
            .get(index)
            .map_or(&[], Vec::as_slice)
    }

    pub fn resolve_stli_name(&mut self, name: &[u8]) -> Vec<u8> {
        if let Some((stli_id, index)) = mandrake_tag::dialog::parse_stli_ref(name)
            && let Some(line) = self.raw_string_list(stli_id).get(index)
        {
            return line.clone();
        }
        name.to_vec()
    }

    pub fn set_wall_clock(&mut self, clock: WallClockSource) {
        self.wall_clock = Some(clock);
    }

    pub fn unix_secs(&self, fallback_ms: u64) -> i64 {
        if let Some(clock) = &self.wall_clock {
            return clock();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = fallback_ms;
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64)
        }
        #[cfg(target_arch = "wasm32")]
        {
            (fallback_ms / 1000) as i64
        }
    }

    pub fn font(&self, index: usize) -> Option<&Arc<FontFamily>> {
        self.fonts.get(index)?.as_ref()
    }

    pub fn m3_font(&self, index: usize) -> Option<&Arc<FontFamily>> {
        self.m3_fonts.get(index)?.as_ref()
    }

    pub fn locale(&self) -> &TextLocale {
        &self.locale
    }

    pub fn dialog_color(&mut self, entry: i32) -> RgbColor {
        self.art(BAIE).map_or([0xffff; 3], |a| {
            mandrake_tag::hud::rgb_color_from_sequence(
                &a.raw,
                &a.coll,
                DIALOG_COLORS_SEQUENCE,
                entry,
            )
        })
    }

    pub fn edit_ring(&mut self) -> RgbColor {
        self.edit_ring.unwrap_or_else(|| self.dialog_color(9))
    }

    pub fn set_edit_ring(&mut self, color: RgbColor) {
        self.edit_ring = Some(color);
    }
}

pub fn pick_menu_track(tracks: &[MenuTrack], last: Option<FourCC>, roll: u16) -> Option<FourCC> {
    let candidates = || tracks.iter().filter(|t| Some(t.tag) != last);
    let total: i32 = candidates().map(|t| i32::from(t.weight)).sum();
    if total <= 0 {
        return tracks.first().map(|t| t.tag);
    }
    let mut pick = (total * i32::from(roll)) >> 16;
    for track in candidates() {
        pick -= i32::from(track.weight);
        if pick < 0 {
            return Some(track.tag);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACKS: [MenuTrack; 4] = [
        MenuTrack {
            tag: FourCC(*b"mamm"),
            weight: 20,
        },
        MenuTrack {
            tag: FourCC(*b"mamn"),
            weight: 20,
        },
        MenuTrack {
            tag: FourCC(*b"mamo"),
            weight: 10,
        },
        MenuTrack {
            tag: FourCC(*b"mamp"),
            weight: 20,
        },
    ];

    fn tag(t: &[u8; 4]) -> Option<FourCC> {
        Some(FourCC(*t))
    }

    #[test]
    fn the_pick_goes_by_weight_and_never_repeats() {
        let roll = |at: i32, total: i32| ((at << 16) / total + 1) as u16;
        assert_eq!(pick_menu_track(&TRACKS, None, 0), tag(b"mamm"));
        assert_eq!(pick_menu_track(&TRACKS, None, roll(20, 70)), tag(b"mamn"));
        assert_eq!(pick_menu_track(&TRACKS, None, roll(40, 70)), tag(b"mamo"));
        assert_eq!(pick_menu_track(&TRACKS, None, roll(50, 70)), tag(b"mamp"));
        assert_eq!(pick_menu_track(&TRACKS, None, u16::MAX), tag(b"mamp"));
        assert_eq!(pick_menu_track(&TRACKS, tag(b"mamm"), 0), tag(b"mamn"));
        assert_eq!(
            pick_menu_track(&TRACKS, tag(b"mamm"), roll(20, 50)),
            tag(b"mamo")
        );
        assert_eq!(
            pick_menu_track(&TRACKS, tag(b"mamo"), roll(40, 60)),
            tag(b"mamp")
        );
        let mut res = Resources::from_source(|_, _| None);
        res.set_random_seed(0x1234_5678);
        let mut last = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            let next = res.next_menu_track(&TRACKS);
            assert_ne!(next, last, "never the last");
            seen.insert(next);
            last = next;
        }
        assert_eq!(seen.len(), 4, "all of them come up");
    }

    #[test]
    fn one_track_plays_again_and_none_plays_nothing() {
        let one = &TRACKS[..1];
        assert_eq!(pick_menu_track(one, tag(b"mamm"), 0), tag(b"mamm"));
        assert_eq!(pick_menu_track(&[], None, 0), None);
    }

    #[test]
    fn string_lists_are_cached_after_first_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let mut res = Resources::from_source(move |group, id| {
            if group == FourCC(*b"stli") && id == FourCC(*b"inmn") {
                counter.fetch_add(1, Ordering::Relaxed);
                return Some(b"first\rsecond\0".to_vec());
            }
            None
        });
        for _ in 0..100 {
            assert_eq!(res.string_line(FourCC(*b"inmn"), 0), b"first");
            assert_eq!(res.string_line(FourCC(*b"inmn"), 1), b"second");
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn forgotten_art_is_read_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let mut res = Resources::from_source(move |group, _| {
            if group == FourCC(*b".256") {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            None
        });
        let id = FourCC(*b"brf1");
        res.art(id);
        res.art(id);
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        res.forget_art();
        res.art(id);
        assert_eq!(reads.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn wall_clock_hook_overrides_unix_secs() {
        let mut res = Resources::from_source(|_, _| None);
        res.set_wall_clock(Box::new(|| 1_700_000_000));
        assert_eq!(res.unix_secs(12_345), 1_700_000_000);
    }

    #[test]
    fn dialog_expands_stli_refs_and_caches_raw_string_lists() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();

        let mut bina = vec![0, 1, 0, 2, 0, 0, 0, 0, 0, 100, 0, 100];
        for id in [1u8, 2] {
            bina.extend_from_slice(b"butt");
            bina.extend_from_slice(&[0, 0, 0, id, 0, 0, 0, 0, 0, 0, 0, 0]);
            bina.extend_from_slice(&[0, 0, 0, 0, 0, 20, 0, 50]);
        }
        bina.extend_from_slice(b";newg;2\0;mult;2\0");

        let mut res = Resources::from_source(move |group, id| {
            if group == FourCC(*b"bina") && id == FourCC(*b"newr") {
                return Some(bina.clone());
            }
            if group == FourCC(*b"stli") && id == FourCC(*b"newg") {
                counter.fetch_add(1, Ordering::Relaxed);
                return Some(b"New Game\nEPISODE NAMES:\n\nDIFFICULTY:\n".to_vec());
            }
            if group == FourCC(*b"stli") && id == FourCC(*b"mult") {
                return Some(b"A\r\rC\r".to_vec());
            }
            None
        });

        let def = res.dialog(FourCC(*b"newr")).unwrap();
        assert_eq!(def.items[0].name, b"DIFFICULTY:");
        assert_eq!(def.items[1].name, b"C");

        assert_eq!(res.raw_string_line(FourCC(*b"newg"), 2), b"DIFFICULTY:");
        assert_eq!(res.resolve_stli_name(b";newg;1"), b"EPISODE NAMES:");
        assert_eq!(res.resolve_stli_name(b"Literal"), b"Literal");
        assert_eq!(reads.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn m3_fonts_load_into_slots_when_present() {
        let mut minimal_font = vec![0u8; 0x40];
        minimal_font[0x04..0x06].copy_from_slice(&10i16.to_be_bytes());
        minimal_font[0x06..0x08].copy_from_slice(&2i16.to_be_bytes());
        minimal_font[0x10..0x14].copy_from_slice(&0x40u32.to_be_bytes());
        for i in 0..4 {
            minimal_font[0x18 + i * 4..0x1c + i * 4].copy_from_slice(&[0xff; 4]);
        }
        let res = Resources::from_source(move |group, id| {
            if group == FourCC(*b"font") && M3_FONT_IDS.contains(&id) {
                return Some(minimal_font.clone());
            }
            None
        });
        for i in 0..M3_FONT_COUNT {
            assert!(res.m3_font(i).is_some(), "missing m3 font slot {i}");
        }
        assert!(res.m3_font(M3_FONT_COUNT).is_none());
    }
}
