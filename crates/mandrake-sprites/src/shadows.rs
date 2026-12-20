//! Object shadows (the original's shadow sprites placed under an object) and the overlay a local
//! projectile leaves on the landscape.

use crate::media;
use crate::unit_anim::ShadowSprite;
use mandrake_tag::MeshTag;
use mandrake_view::landscape::{
    OverlayMode, ShadeOverlay, map_overlay_intensity, map_overlay_intensity_of,
};

pub const DEFAULT_BAKED_SHADOW_SCALE_256: u16 = 256;
pub const SUN_BAKED_SHADOW_MAX_ATTENUATION: f32 = 0.84;
pub const SUN_BAKED_SHADOW_FULL_AT_STRENGTH: f32 = 0.32;

pub fn baked_shadow_scale_for_sun(sun_shadow_strength: Option<f32>) -> u16 {
    let s = sun_shadow_strength
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let t = (s / SUN_BAKED_SHADOW_FULL_AT_STRENGTH).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    ((1.0 - SUN_BAKED_SHADOW_MAX_ATTENUATION * smooth) * 256.0)
        .round()
        .clamp(0.0, 256.0) as u16
}

pub fn scale_darken_overlay(mut ov: ShadeOverlay<'_>, darken_scale_256: u16) -> ShadeOverlay<'_> {
    if ov.mode == OverlayMode::Darken && darken_scale_256 < DEFAULT_BAKED_SHADOW_SCALE_256 {
        ov.intensity = ((u32::from(ov.intensity) * u32::from(darken_scale_256)) >> 8) as u16;
    }
    ov
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ObjectShadow {
    pub x: i32,
    pub y: i32,
    pub intensity: u16,
    pub shadow: ShadowSprite,
}

impl ObjectShadow {
    pub fn same_shadow(&self, other: &Self) -> bool {
        self.x == other.x
            && self.y == other.y
            && self.intensity == other.intensity
            && self.shadow.flags == other.shadow.flags
            && self.shadow.offset_x == other.shadow.offset_x
            && self.shadow.offset_y == other.shadow.offset_y
            && self.shadow.width == other.shadow.width
            && self.shadow.height == other.shadow.height
            && (std::sync::Arc::ptr_eq(&self.shadow.pixels, &other.shadow.pixels)
                || self.shadow.pixels == other.shadow.pixels)
    }

    pub fn is_lighten(&self) -> bool {
        OverlayMode::from_descriptor_flags(self.shadow.flags) == OverlayMode::Lighten
    }

    pub fn overlay_scaled(&self, darken_scale_256: u16) -> ShadeOverlay<'_> {
        scale_darken_overlay(self.overlay(), darken_scale_256)
    }

    /// The `--sprite-log` record: every field, the pixels included.
    pub fn log_bytes(&self, b: &mut Vec<u8>) {
        let s = &self.shadow;
        for v in [self.x, self.y, s.offset_x, s.offset_y] {
            b.extend(v.to_le_bytes());
        }
        b.extend(s.flags.to_le_bytes());
        for v in [self.intensity, s.width, s.height] {
            b.extend(v.to_le_bytes());
        }
        b.extend((s.pixels.len() as u32).to_le_bytes());
        b.extend_from_slice(&s.pixels);
    }

    pub fn origin(&self) -> (i32, i32) {
        (
            self.x + (self.shadow.offset_x >> 10),
            self.y + (self.shadow.offset_y >> 10),
        )
    }

    pub fn overlay(&self) -> ShadeOverlay<'_> {
        ShadeOverlay {
            x: self.x,
            y: self.y,
            pixels: &self.shadow.pixels,
            width: self.shadow.width as i16,
            height: self.shadow.height as i16,
            row_bytes: self.shadow.width as i16,
            intensity: self.intensity,
            mode: OverlayMode::from_descriptor_flags(self.shadow.flags),
        }
    }
}

pub fn object_shadow(
    mesh_tag: &MeshTag,
    map_media: Option<&media::MapMedia>,
    shadow: &ShadowSprite,
    (x, y, z): (i32, i32, i32),
    top: i32,
) -> Option<ObjectShadow> {
    if let Some(surface) = map_media.and_then(|m| m.submerged_surface(x, y))
        && z + top <= i32::from(surface)
    {
        return None;
    }
    placed_shadow(mesh_tag, shadow, (x, y, z), (0, 0))
}

pub fn placed_shadow(
    mesh_tag: &MeshTag,
    shadow: &ShadowSprite,
    (x, y, z): (i32, i32, i32),
    (mode, phase): (i8, i16),
) -> Option<ObjectShadow> {
    let height = z - mesh_tag.mesh_height(x, y, mandrake_tag::MeshHeightMode::Surface);
    ObjectShadow::above_ground(shadow, (x, y), height, (mode, phase))
}

impl ObjectShadow {
    pub fn above_ground(
        shadow: &ShadowSprite,
        (x, y): (i32, i32),
        height: i32,
        (mode, phase): (i8, i16),
    ) -> Option<Self> {
        let (intensity, shift) = map_overlay_intensity(height, shadow.flags & 1 != 0, mode, phase)?;
        Some(Self::at((x + shift, y + shift), intensity, shadow))
    }

    pub fn at((x, y): (i32, i32), intensity: u16, shadow: &ShadowSprite) -> Self {
        Self {
            x: x - (shadow.offset_x >> 10),
            y: y - (shadow.offset_y >> 10),
            intensity,
            shadow: shadow.clone(),
        }
    }
}

pub fn local_projectile_overlay(
    shadow: &ShadowSprite,
    (x, y): (i32, i32),
    height: i32,
    opacity: u16,
) -> Option<ObjectShadow> {
    let (intensity, shift) =
        map_overlay_intensity_of(opacity, height, shadow.flags & 1 != 0, 0, 0)?;
    Some(ObjectShadow {
        x: x + shift - (shadow.offset_x >> 10),
        y: y + shift - (shadow.offset_y >> 10),
        intensity,
        shadow: shadow.clone(),
    })
}
