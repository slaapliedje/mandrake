mod grsp;
mod lighting;
mod math;
mod ragdoll;
mod skinning;
mod terrain;
mod water;

pub use grsp::*;
pub use lighting::*;
pub use math::{
    m3_bone_matrix_yup, m3_mat4_mul, m3_model_matrix, m3_model_matrix_angles, m3_model_matrix_ypr,
};
pub use ragdoll::*;
pub use skinning::*;
pub use terrain::*;
pub use water::*;

const MAX_M3_LANDSCAPE_BYTES: usize = 256 * 1024 * 1024;
const MAX_M3_DETAIL_MASK_BYTES: usize = 256 * 1024 * 1024;
const MAX_M3_SINGLE_TEX_BYTES: usize = 64 * 1024 * 1024;

#[cfg(test)]
mod tests {

    use super::*;
    use mandrake_tag::m3::{GlliTag, GrspSlot, LoliTag, SkmdBone, SkmdPart};

    #[test]
    fn glli_lighting_converts_colors_and_directions() {
        let glli = GlliTag {
            colors: [
                [6553, 6553, 6553, 0],
                [13107, 19660, 16384, 0],
                [58981, 58981, 32112, 0],
                [13107, 19660, 30801, 0],
            ],
            vectors: [131072, 131072, -196608, -131072, -163840, 262144],
            extension: None,
        };
        let light = M3GlobalLight::from_glli(&glli);
        assert!(light.sun_dir[1] > 0.5, "sun should shine from above");
        assert!(
            light.fill_dir[1] < -0.5,
            "upward fill vector shines from below"
        );
        let len =
            (light.sun_dir[0].powi(2) + light.sun_dir[1].powi(2) + light.sun_dir[2].powi(2)).sqrt();
        assert!((len - 1.0).abs() < 1e-4);
        let shaded = light.shade_normal([0.0, 1.0, 0.0]);
        assert!(shaded[0] > light.ambient_color[0]);
        assert!(shaded[1] > light.ambient_color[1]);
        // Flat ground should not receive underside fill light.
        assert!(
            (shaded[2] - (light.ambient_color[2] + light.sun_color[2] * light.sun_dir[1])).abs()
                < 1e-4
        );
    }

    #[test]
    fn glli_sun_and_fill_directions_match_original_axis_mapping_and_z_sign() {
        let fixed = |v: f32| (v * 65536.0).round() as i32;
        let from_vecs = |sun: [f32; 3], fill: [f32; 3]| {
            M3GlobalLight::from_glli(&GlliTag {
                colors: [[0; 4]; 4],
                vectors: [
                    fixed(sun[0]),
                    fixed(sun[1]),
                    fixed(sun[2]),
                    fixed(fill[0]),
                    fixed(fill[1]),
                    fixed(fill[2]),
                ],
                extension: None,
            })
        };

        // Downward Z-up sun vectors map to (+vx, -vz, -vy) toward the sun in Y-up client space.
        let dire = from_vecs([2.0, 2.0, -3.0], [-2.0, -2.5, 4.0]);
        let dire_len = (2.0f32 * 2.0 + 2.0 * 2.0 + 3.0 * 3.0).sqrt();
        assert!((dire.sun_dir[0] - 2.0 / dire_len).abs() < 1e-5);
        assert!((dire.sun_dir[1] - 3.0 / dire_len).abs() < 1e-5);
        assert!((dire.sun_dir[2] + 2.0 / dire_len).abs() < 1e-5);
        let fill_len = (2.0f32 * 2.0 + 2.5 * 2.5 + 4.0 * 4.0).sqrt();
        assert!((dire.fill_dir[0] + 2.0 / fill_len).abs() < 1e-5);
        assert!((dire.fill_dir[1] + 4.0 / fill_len).abs() < 1e-5);
        assert!((dire.fill_dir[2] - 2.5 / fill_len).abs() < 1e-5);

        // Positive-Z sun vectors negate in Z-up so the sun still shines from above.
        let pos_z = from_vecs([2.0, 2.0, 3.0], [0.0, 0.0, 1.0]);
        assert!((pos_z.sun_dir[0] + 2.0 / dire_len).abs() < 1e-5);
        assert!((pos_z.sun_dir[1] - 3.0 / dire_len).abs() < 1e-5);
        assert!((pos_z.sun_dir[2] - 2.0 / dire_len).abs() < 1e-5);

        // Horizon sun (vz == 0) does not negate, matching the vz <= 0 branch.
        let horizon = from_vecs([1.0, 1.0, 0.0], [-1.0, -1.0, 0.0]);
        let h_inv = std::f32::consts::FRAC_1_SQRT_2;
        assert!((horizon.sun_dir[0] - h_inv).abs() < 1e-5);
        assert!(horizon.sun_dir[1].abs() < 1e-5);
        assert!((horizon.sun_dir[2] + h_inv).abs() < 1e-5);

        // Verify representative map vectors keep expected quadrant and elevation.
        for (sun, exp_sx, exp_sz) in [
            ([4.0, 2.0, -1.0], 4.0, -2.0),
            ([0.5, 0.5, -0.4], 1.25, -1.25),
            ([2.0, 1.0, -2.3], 2.0 / 2.3, -1.0 / 2.3),
            ([2.5, 2.0, -1.0], 2.5, -2.0),
        ] {
            let l = from_vecs(sun, [-1.0, 1.0, -0.2]);
            assert!((l.sun_dir[0] / l.sun_dir[1] - exp_sx).abs() < 1e-4);
            assert!((l.sun_dir[2] / l.sun_dir[1] - exp_sz).abs() < 1e-4);
        }
    }

    #[test]
    fn loli_local_light_decodes_radius_and_color() {
        let mut words = [0u16; 22];
        words[3] = 2560;
        words[4] = 65535;
        words[5] = 32768;
        words[6] = 0;
        let loli = LoliTag {
            flags: 0xf,
            words,
            extension: None,
        };
        let params = M3LocalLightParams::from_loli(&loli);
        assert!((params.radius_cells - 5.0).abs() < 1e-4);
        assert!((params.color[0] - 1.0).abs() < 1e-4);
        assert!((params.color[1] - 0.5).abs() < 1e-3);
        assert_eq!(params.color[2], 0.0);
    }

    #[test]
    fn m3_detail_uv_transform_handles_default_and_explicit_basis() {
        let (basis, offset) = m3_detail_uv_transform([0, 0, 0]);
        assert_eq!(basis, [0.25, 0.0, 0.0, 0.25]);
        assert_eq!(offset, [0.0, 0.0]);

        let meta = [((4096u32) << 16) | 4096u32, (16384u32) << 16, 16384u32];
        let (basis, offset) = m3_detail_uv_transform(meta);
        assert!((offset[0] - 4.0).abs() < 1e-5);
        assert!((offset[1] - 4.0).abs() < 1e-5);
        assert!((basis[0] - 1.0 / 16.0).abs() < 1e-5);
        assert!((basis[1]).abs() < 1e-5);
        assert!((basis[2]).abs() < 1e-5);
        assert!((basis[3] - 1.0 / 16.0).abs() < 1e-5);
    }

    #[test]
    fn landscape_and_detail_masks_flip_tiles_horizontally() {
        use mandrake_tag::m3::{TxstFormat, TxstStack, TxstTag, TxstTexture};

        let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
        raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
        let mesh = mandrake_tag::m3::M3MeshTag::from_bytes(&raw_mesh)
            .expect("valid mesh")
            .mesh;

        // 1x1 submesh -> 2x2 terrain tiles; stack 0 is rightmost (tx=1), stack 1 is leftmost (tx=0).
        let make_tile = |px0: [u8; 3], px1: [u8; 3], m0: u8, m1: u8| TxstStack {
            flags: 0,
            textures: vec![
                TxstTexture {
                    format: TxstFormat::RawRgb24,
                    flags: 0,
                    width: 2,
                    height: 1,
                    metadata: [0; 3],
                    data: vec![px0[0], px0[1], px0[2], px1[0], px1[1], px1[2]],
                },
                TxstTexture {
                    format: TxstFormat::Raw8,
                    flags: 0x0100,
                    width: 2,
                    height: 1,
                    metadata: [0; 3],
                    data: vec![m0, m1],
                },
            ],
        };
        let terrain_txst = TxstTag {
            stacks: vec![
                make_tile([10, 0, 0], [20, 0, 0], 10, 20),
                make_tile([30, 0, 0], [40, 0, 0], 30, 40),
                make_tile([50, 0, 0], [60, 0, 0], 50, 60),
                make_tile([70, 0, 0], [80, 0, 0], 70, 80),
            ],
        };
        let detail_txst = TxstTag {
            stacks: vec![TxstStack {
                flags: 0,
                textures: vec![TxstTexture {
                    format: TxstFormat::RawRgb24,
                    flags: 0,
                    width: 1,
                    height: 1,
                    metadata: [0; 3],
                    data: vec![128, 128, 128],
                }],
            }],
        };

        let (w, h, rgba) =
            build_m3_landscape_rgba(&mesh, &terrain_txst, None).expect("landscape rgba");
        assert_eq!((w, h), (4, 2));
        // Row 0: tx=0 uses stack 1 flipped ([40, 30]), tx=1 uses stack 0 flipped ([20, 10]).
        let row0_r: Vec<u8> = (0..4).map(|x| rgba[x * 4]).collect();
        let row1_r: Vec<u8> = (0..4).map(|x| rgba[(4 + x) * 4]).collect();
        assert_eq!(row0_r, vec![40, 30, 20, 10]);
        assert_eq!(row1_r, vec![80, 70, 60, 50]);

        let detail = build_m3_detail_map(&mesh, &terrain_txst, &detail_txst).expect("detail map");
        assert_eq!((detail.mask_width, detail.mask_height), (4, 2));
        assert_eq!(detail.masks[0], vec![40, 30, 20, 10, 80, 70, 60, 50]);
    }

    #[test]
    fn m3_model_matrix_matches_myth3_yaw_pitch_and_handedness() {
        let m0 = m3_model_matrix([1.0, 2.0, 3.0], 0, 1.0);
        // facing = 0 (+col) maps model forward (+Z_local) to -X_mandrake.
        assert!((m0[2][0] - (-1.0)).abs() < 1e-5);
        assert!(m0[2][1].abs() < 1e-5);
        assert!(m0[2][2].abs() < 1e-5);
        // Proper right-handed rotation (det = +1).
        let det = m0[0][0] * (m0[1][1] * m0[2][2] - m0[1][2] * m0[2][1])
            - m0[1][0] * (m0[0][1] * m0[2][2] - m0[0][2] * m0[2][1])
            + m0[2][0] * (m0[0][1] * m0[1][2] - m0[0][2] * m0[1][1]);
        assert!((det - 1.0).abs() < 1e-5, "expected det +1, got {det}");

        // facing = 0x4000 (+row) maps model forward (+Z_local) to +Z_mandrake.
        let m90 = m3_model_matrix([0.0; 3], 0x4000, 1.0);
        assert!(m90[2][0].abs() < 1e-5);
        assert!((m90[2][2] - 1.0).abs() < 1e-5);

        // Positive pitch tilts model forward (+Z_local) upward (+Y_mandrake).
        let mp = m3_model_matrix_ypr([0.0; 3], 0.0, std::f32::consts::FRAC_PI_4, 0.0, 2.0);
        let s = std::f32::consts::FRAC_1_SQRT_2 * 2.0;
        assert!((mp[2][0] - (-s)).abs() < 1e-5);
        assert!((mp[2][1] - s).abs() < 1e-5);
        assert!(mp[2][2].abs() < 1e-5);

        let r_pos = m3_model_matrix_angles([0.0; 3], 0, 0, 16384, 1.0);
        assert!(r_pos[1][0].abs() < 1e-5);
        assert!(r_pos[1][1].abs() < 1e-5);
        assert!((r_pos[1][2] - (-1.0)).abs() < 1e-5);

        let r_neg = m3_model_matrix_angles([0.0; 3], 0, 0, -16384, 1.0);
        assert!(r_neg[1][0].abs() < 1e-5);
        assert!(r_neg[1][1].abs() < 1e-5);
        assert!((r_neg[1][2] - 1.0).abs() < 1e-5);

        let r_opp = m3_model_matrix_angles([0.0; 3], 0x8000, 0, 16384, 1.0);
        assert!(r_opp[1][0].abs() < 1e-5);
        assert!(r_opp[1][1].abs() < 1e-5);
        assert!((r_opp[1][2] - 1.0).abs() < 1e-5);

        let (yaw_u, pitch_i, roll_i) = (0x3456u16, 2731i16, -4100i16);
        let comb = m3_model_matrix_angles([1.0, 2.0, 3.0], yaw_u, pitch_i, roll_i, 1.0);
        let det_c = comb[0][0] * (comb[1][1] * comb[2][2] - comb[1][2] * comb[2][1])
            - comb[1][0] * (comb[0][1] * comb[2][2] - comb[0][2] * comb[2][1])
            + comb[2][0] * (comb[0][1] * comb[1][2] - comb[0][2] * comb[1][1]);
        assert!(
            (det_c - 1.0).abs() < 1e-5,
            "expected det +1 for combined YPR, got {det_c}"
        );
        let to_rad = std::f32::consts::TAU / 65536.0;
        let (sy, cy) = (f32::from(yaw_u) * to_rad).sin_cos();
        let (sp, cp) = (f32::from(pitch_i) * to_rad).sin_cos();
        let (sr, cr) = (f32::from(roll_i) * to_rad).sin_cos();
        let z0 = [-sr, sp * cr, cp * cr];
        let wz = [-sy * z0[0] - cy * z0[1], cy * z0[0] - sy * z0[1], z0[2]];
        let expected_col1 = [-wz[0], wz[2], wz[1]];
        for row in 0..3 {
            assert!(
                (comb[1][row] - expected_col1[row]).abs() < 1e-5,
                "combined YPR col1[{row}] mismatch: got {}, expected {}",
                comb[1][row],
                expected_col1[row]
            );
        }
    }

    #[test]
    fn m3_water_params_parse_depth_spec_and_layers() {
        let mut raw = vec![0u8; 256];
        let write_be_i16 = |buf: &mut [u8], off: usize, v: i16| {
            buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
        };
        let write_be_u16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
        };
        write_be_i16(&mut raw, 0x7a, 51);
        write_be_i16(&mut raw, 0x7c, 205);
        write_be_i16(&mut raw, 0x7e, 1024);
        write_be_u16(&mut raw, 0x80, 32768);
        write_be_u16(&mut raw, 0x82, 65535);
        for (i, v) in [77i16, 26, 26, 26, -14, 26].into_iter().enumerate() {
            write_be_i16(&mut raw, 0x86 + i * 2, v);
        }

        let p = M3WaterParams::from_medi_bytes(&raw).expect("water params");
        assert!((p.min_alpha - 51.0 / 256.0).abs() < 1e-6);
        assert!((p.max_alpha - 205.0 / 256.0).abs() < 1e-6);
        assert!((p.max_depth_cells - 4.0).abs() < 1e-6);
        assert!((p.spec_min - 0.5).abs() < 1e-6);
        assert!((p.spec_max - 65535.0 / 65536.0).abs() < 1e-6);
        assert_eq!(p.layers[0].seed, 19.0);
        assert!((p.layers[0].scale_u - 26.0 / 256.0).abs() < 1e-6);
        assert!((p.layers[0].wobble_speed - 52.0).abs() < 1e-6);
        assert!((p.layers[0].wobble_amp - (77.0 / 512.0) * (26.0 / 256.0)).abs() < 1e-6);
        assert!((p.layers[0].scroll_u_speed - (-14.0 / 256.0) * (26.0 / 256.0)).abs() < 1e-6);
    }

    #[test]
    fn malformed_m3_view_inputs_do_not_panic() {
        use mandrake_tag::m3::{TxstFormat, TxstStack, TxstTag, TxstTexture};

        let overflow_txst = TxstTag {
            stacks: vec![TxstStack {
                flags: 0,
                textures: vec![TxstTexture {
                    format: TxstFormat::Raw8,
                    flags: 0,
                    width: u16::MAX,
                    height: u16::MAX,
                    metadata: [0; 3],
                    data: Vec::new(),
                }],
            }],
        };
        assert!(decode_m3_shadow_blob(&overflow_txst, [0.1, 0.1, 0.1]).is_none());

        let mut rgba = [0u8; 16];
        apply_m3_team_colors(
            &overflow_txst,
            Some([255, 0, 0]),
            None,
            &mut rgba,
            u32::MAX,
            u32::MAX,
        );

        let mut raw_mesh = vec![0u8; mandrake_tag::m3::M3MeshTag::HEADER_SIZE + 32 * 32 * 32];
        raw_mesh[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw_mesh[0x18..0x1c]
            .copy_from_slice(&(mandrake_tag::m3::M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw_mesh[0x1c..0x20].copy_from_slice(&((32 * 32 * 32) as u32).to_be_bytes());
        let mut mesh = mandrake_tag::m3::M3MeshTag::from_bytes(&raw_mesh)
            .expect("valid mesh")
            .mesh;
        assert!(build_m3_landscape_rgba(&mesh, &overflow_txst, None).is_none());

        mesh.cells.truncate(4);
        let grsp_slot = GrspSlot {
            sprite_or_model_tag: None,
            mask_filename: String::new(),
            density: 100,
            mask_jfif: vec![0xff, 0xd8, 0xff, 0xd9],
        };
        assert!(scatter_grsp_slot(&mesh, &grsp_slot, 0, 64).is_empty());

        let bad_part = SkmdPart {
            name: String::new(),
            texture_stack: None,
            flags: 0,
            quad_count: 0,
            uv_count: 1,
            vertex_count: 1,
            group_count: (SkmdPart::MAX_GROUPS + 1) as u16,
            bone_count: 1,
            scale: 1.0,
            bones: vec![SkmdBone {
                name: "root".to_owned(),
                flags: 0,
                parent_index: -1,
                bind_rotation: [0.0, 0.0, 0.0, 1.0],
                bind_position: [0.0, 0.0, 0.0],
                skmd_tag: None,
                loli_tag: None,
                lpgr_tag: None,
            }],
            groups: Vec::new(),
            raw_data: vec![0u8; SkmdPart::HEADER_SIZE + SkmdBone::SIZE + 64],
        };
        assert!(PreparedSkmdPart::from_part(&bad_part).is_none());
    }
}
