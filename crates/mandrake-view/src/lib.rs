pub const WORLD_UNITS_PER_CELL: f32 = 512.0;

/// `x as i32`, with the same result for every input, but the range check done on the float's
/// bits. On the 68080 the saturating `as` cast compiles to float compares and branches at about
/// 15 cycles each; the view region and particles convert several floats per vertex.
#[inline(always)]
pub fn f32_to_i32(x: f32) -> i32 {
    // An exponent below 31 means |x| < 2^31: in range, and not NaN or infinite.
    if (x.to_bits() >> 23) & 0xff < 127 + 31 {
        // SAFETY: |x| < 2^31, so truncation fits an i32.
        unsafe { x.to_int_unchecked() }
    } else {
        x as i32
    }
}

#[cfg(test)]
mod f32_to_i32_tests {
    #[test]
    fn matches_as_cast() {
        let mut xs = vec![
            0.0f32,
            -0.0,
            0.5,
            -0.5,
            0.99999994,
            -1.5,
            1.0e9,
            -1.0e9,
            2147483520.0,
            -2147483648.0,
            2147483648.0,
            -2147483904.0,
            1.0e20,
            -1.0e20,
            f32::MAX,
            f32::MIN,
            f32::MIN_POSITIVE,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            -f32::NAN,
        ];
        let mut bits = 0x1234_5678u32;
        for _ in 0..100_000 {
            bits ^= bits << 13;
            bits ^= bits >> 17;
            bits ^= bits << 5;
            xs.push(f32::from_bits(bits));
        }
        for x in xs {
            assert_eq!(super::f32_to_i32(x), x as i32, "{x:?}");
        }
    }
}

pub mod billboard;
pub mod camera;
pub mod canvas_fit;
pub mod connector;
pub mod interface_bitmap;
pub mod interface_picture;
pub mod landscape;
pub mod landscape_mesh;
pub mod m3;
pub mod media;
pub mod mesh_pick;
pub mod model;
pub mod model_surfaces;
pub mod projectile;
pub mod rotation;
pub mod selection;
#[cfg(test)]
#[path = "../../mandrake-common/tests/support/require_data.rs"]
pub(crate) mod test_data;
pub mod view_region;
pub mod water;
