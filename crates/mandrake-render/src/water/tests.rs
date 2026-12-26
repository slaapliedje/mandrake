use super::*;
use mandrake_view::water::synthetic_mesh;

// Microsoft WARP's ARM64 JIT compiler thread overflows its fixed stack when compiling the full water shader.
fn is_windows_arm64_warp(adapter: &wgpu::Adapter) -> bool {
    cfg!(all(target_os = "windows", target_arch = "aarch64"))
        && adapter.get_info().device_type == wgpu::DeviceType::Cpu
}

#[test]
fn water_shader_parses_and_validates() {
    let module = naga::front::wgsl::parse_str(WaterShading::SHADER_SRC)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::SHADER_SRC)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .expect("water.wgsl validates");

    let refl_module = naga::front::wgsl::parse_str(WaterShading::REFL_HALF_SHADER_SRC)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::REFL_HALF_SHADER_SRC)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&refl_module)
    .expect("water_refl_half.wgsl validates");

    let bed_src = include_str!("../../shaders/water_bed.wgsl");
    let surface_src = include_str!("../../shaders/water_surface.wgsl");
    let refl_half_src = include_str!("../../shaders/water_refl_half.wgsl");
    assert!(
        !bed_src.contains("normalize(cross("),
        "water_bed.wgsl must use guarded terrain_surface_normal"
    );
    assert!(
        !surface_src.contains("normalize(cross("),
        "water_surface.wgsl must use guarded terrain_surface_normal"
    );
    assert!(
        !surface_src.contains("grid_info("),
        "water_surface.wgsl must not perform Rgba32Float grid_info loads"
    );
    assert!(
        !refl_half_src.contains("grid_info("),
        "water_refl_half.wgsl must sample Rgba16Float t_floor_fast instead of grid_info"
    );
    assert_eq!(
        bed_src.matches("eval_terrain_lighting(").count(),
        1,
        "bed_color must evaluate terrain lighting once and reuse across shore blend"
    );
}

#[test]
fn water_shaders_translate_to_webgl2_glsl_es_300() {
    use naga::back::glsl;
    for (name, src) in [
        ("water", WaterShading::SHADER_SRC),
        ("water_refl_half", WaterShading::REFL_HALF_SHADER_SRC),
        ("water_category4", WaterCategory4::SHADER_SRC),
        ("water_fft", crate::water::fft::SHADER_SRC),
        ("water_ssr", crate::water::ssr::SHADER_SRC),
        ("water_ripples", crate::water::ripples::SHADER_SRC),
        ("water_low_vs_surface", pipelines::VS_LOW_SURFACE_SHADER_SRC),
        ("water_low_surface", pipelines::FS_LOW_SURFACE_SHADER_SRC),
        (
            "water_low_bed_under",
            pipelines::FS_LOW_BED_UNDER_SHADER_SRC,
        ),
    ] {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let (module, info) = naga::back::pipeline_constants::process_overrides(
            &module,
            &info,
            None,
            &naga::back::PipelineConstants::default(),
        )
        .unwrap_or_else(|e| panic!("{name} overrides: {e:?}"));
        let options = glsl::Options {
            version: glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            ..Default::default()
        };
        for ep in &module.entry_points {
            let pipeline = glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            };
            let mut out = String::new();
            glsl::Writer::new(
                &mut out,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .and_then(|mut w| w.write().map(|_| ()))
            .unwrap_or_else(|e| panic!("{name} {}: {e:?}", ep.name));
            assert!(out.starts_with("#version 300 es"), "{name} {}", ep.name);
        }
    }
}

#[test]
fn water_uniforms_size_matches_wgsl_and_live_updates_phase1_optics() {
    let module = naga::front::wgsl::parse_str(WaterShading::SHADER_SRC)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::SHADER_SRC)));
    let (_, ty) = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some("WaterUniforms"))
        .expect("WaterUniforms in water.wgsl");
    let naga::TypeInner::Struct { span, .. } = ty.inner else {
        panic!("WaterUniforms must be a struct");
    };
    assert_eq!(span as usize, std::mem::size_of::<WaterUniforms>());
    assert_eq!(std::mem::size_of::<WaterUniforms>() % 16, 0);

    let mesh = synthetic_mesh(4, 4, |_, _| 0);
    let wobble = MediaWobble::default();
    let defaults = WaterSettings::default();
    assert!((defaults.ripple_calm - 2.8).abs() < 1e-6);
    assert!((defaults.ripple_max_wavelength - 16.0).abs() < 1e-6);
    assert!(defaults.caustics);
    assert!((defaults.caustics_strength - 0.5).abs() < 1e-6);
    assert!((defaults.subsurface_scattering - 0.45).abs() < 1e-6);
    assert!(defaults.ssr);
    assert!((defaults.ssr_strength - 1.0).abs() < 1e-6);
    assert!((defaults.choppiness - 1.15).abs() < 1e-6);
    assert!((defaults.swell_height - 0.16).abs() < 1e-6);
    assert!((defaults.swell_wavelength - 11.5).abs() < 1e-6);
    assert!((defaults.swell_steepness - 0.45).abs() < 1e-6);
    assert!((defaults.shore_waves - 1.0).abs() < 1e-6);
    assert!(defaults.foam);
    assert!((defaults.foam_strength - 1.0).abs() < 1e-6);
    assert!(defaults.flow);
    assert!((defaults.flow_speed - 0.35).abs() < 1e-6);

    let u0 = build_uniforms(
        &mesh,
        1.0,
        &wobble,
        &defaults,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    assert!((u0.optics[0] - 0.5).abs() < 1e-6);
    assert!((u0.optics[1] - 0.45).abs() < 1e-6);
    assert_eq!(u0.optics[2], 0.0);
    assert!((u0.optics[3] - defaults.specular).abs() < 1e-6);
    assert!((u0.reflection[0] - 1.0).abs() < 1e-6);
    assert!((u0.fft[2] - 1.15).abs() < 1e-6);
    assert!((u0.flow_foam[0] - 0.35 / defaults.meters_per_cell).abs() < 1e-6);
    assert!((u0.flow_foam[1] - 0.35).abs() < 1e-6);
    assert!((u0.flow_foam[2] - 1.0).abs() < 1e-6);
    assert!((u0.flow_foam[3] - 1.0).abs() < 1e-6);
    assert!((u0.swell_wave[0] - 0.16).abs() < 1e-6);
    assert!((u0.swell_wave[1] - 11.5).abs() < 1e-6);
    assert!((u0.swell_wave[2] - 0.45).abs() < 1e-6);
    assert!((u0.swell_wave[3] - 32.0_f32.to_radians()).abs() < 1e-6);

    let ripples_off = WaterSettings {
        wind_ripples: false,
        swell_height: 0.4,
        swell_wavelength: 0.5,
        swell_steepness: 2.0,
        ..defaults
    };
    let u_off = build_uniforms(
        &mesh,
        1.0,
        &wobble,
        &ripples_off,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    assert_eq!(u_off.swell_wave[0], 0.0);
    assert_eq!(u_off.swell_wave[1], 2.0);
    assert_eq!(u_off.swell_wave[2], 1.0);
    assert_eq!(u_off.flow_foam[3], 0.0);

    let mut low = defaults;
    low.apply_low_quality();
    assert!(low.low_quality);
    assert!(!low.ssr);
    assert!(!low.ripples);
    assert!(!low.wind_ripples);
    assert!(!low.caustics);
    assert!(!low.refraction);
    assert!(!low.foam);
    assert!(!low.wet_sand);
    assert!(!low.gusts);
    assert!(!low.shelter);
    assert_eq!(low.bed_blur, 0.0);
    assert_eq!(low.glint_sparkle, 0.0);
    assert_eq!(low.shore_swash, 0.0);
    let u_low = build_uniforms(
        &mesh,
        1.0,
        &wobble,
        &low,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    assert_eq!(u_low.fft[0], 0.0);
    assert_eq!(u_low.reflection[0], 0.0);
    assert_eq!(u_low.optics[0], 0.0);
    assert_eq!(u_low.flow_foam[2], 0.0);
    assert!((u_low.flow_foam[3] - 1.0).abs() < 1e-6);

    let sun_aligned = WaterSettings {
        light_direction: Some([0.3, 0.8, -0.5]),
        sun_aligned_light: true,
        ..defaults
    };
    let u_sun = build_uniforms(
        &mesh,
        1.0,
        &wobble,
        &sun_aligned,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    assert_eq!(u_sun.optics[2], 0.0);

    let explicit = WaterSettings {
        light_direction: Some([0.3, 0.8, -0.5]),
        sun_aligned_light: false,
        caustics: false,
        subsurface_scattering: 0.9,
        ..defaults
    };
    let u_exp = build_uniforms(
        &mesh,
        1.0,
        &wobble,
        &explicit,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    assert_eq!(u_exp.optics[0], 0.0);
    assert!((u_exp.optics[1] - 0.9).abs() < 1e-6);
    assert_eq!(u_exp.optics[2], 1.0);
}

#[test]
fn water_detail_entry_points_match_group2_bindings() {
    let module = naga::front::wgsl::parse_str(WaterShading::SHADER_SRC)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::SHADER_SRC)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .expect("water.wgsl validates");

    let uses_group2 = |name: &str| -> bool {
        let (ep_idx, _) = module
            .entry_points
            .iter()
            .enumerate()
            .find(|(_, ep)| ep.name == name)
            .unwrap_or_else(|| panic!("missing entry point {name}"));
        let ep_info = info.get_entry_point(ep_idx);
        module.global_variables.iter().any(|(handle, var)| {
            !ep_info[handle].is_empty() && var.binding.as_ref().is_some_and(|b| b.group == 2)
        })
    };

    assert!(!uses_group2("vs_bed"));
    assert!(!uses_group2("vs_bed_detail"));
    assert!(!uses_group2("fs_bed_media"));
    assert!(!uses_group2("fs_bed_dry"));
    assert!(!uses_group2("fs_bed_under"));
    assert!(uses_group2("fs_bed_media_detail"));
    assert!(uses_group2("fs_bed_under_detail"));

    let low_bed_mod = naga::front::wgsl::parse_str(pipelines::FS_LOW_BED_UNDER_SHADER_SRC)
        .unwrap_or_else(|e| {
            panic!(
                "{}",
                e.emit_to_string(pipelines::FS_LOW_BED_UNDER_SHADER_SRC)
            )
        });
    let low_bed_info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&low_bed_mod)
    .expect("fs_low_bed_under validates");
    let low_uses_group2 = |name: &str| -> bool {
        let (ep_idx, _) = low_bed_mod
            .entry_points
            .iter()
            .enumerate()
            .find(|(_, ep)| ep.name == name)
            .unwrap_or_else(|| panic!("missing entry point {name}"));
        let ep_info = low_bed_info.get_entry_point(ep_idx);
        low_bed_mod.global_variables.iter().any(|(handle, var)| {
            !ep_info[handle].is_empty() && var.binding.as_ref().is_some_and(|b| b.group == 2)
        })
    };
    assert!(!low_uses_group2("fs_low_bed_under"));
    assert!(low_uses_group2("fs_low_bed_under_detail"));
}

#[test]
fn phase_steps_wrap_to_the_nearest_alias() {
    assert_eq!(wrapped_step(0x179 * 10), 3770.0);
    assert_eq!(wrapped_step(0x8000), -32768.0);
    assert_eq!(wrapped_step(0x10000 + 5), 5.0);
    assert_eq!(wrapped_step(0xffff), -1.0);
}

#[test]
fn light_fit_recovers_a_lambert_light() {
    let mesh = synthetic_mesh(32, 32, |c, r| {
        (300.0 * ((c as f32) * 0.5).sin() + 250.0 * ((r as f32) * 0.37).cos()) as i16
    });
    let light = normalized([0.5, 0.6, -0.4]);
    let (w, h) = (128u32, 128u32);
    let mut shade = vec![0u8; (w * h) as usize];
    let height = |c: usize, r: usize| {
        f32::from(mesh.cell_at(c.min(31), r.min(31)).unwrap().physical_height) / 512.0
    };
    for r in 0..32 {
        for c in 0..32 {
            let dcol =
                (height(c + 1, r) + height(c + 1, r + 1) - height(c, r) - height(c, r + 1)) * 0.5;
            let drow =
                (height(c, r + 1) + height(c + 1, r + 1) - height(c, r) - height(c + 1, r)) * 0.5;
            let len = (dcol * dcol + drow * drow + 1.0).sqrt();
            let n = [dcol / len, 1.0 / len, -drow / len];
            let lambert = n[0] * light[0] + n[1] * light[1] + n[2] * light[2];
            let v = (60.0 + 150.0 * lambert).round().clamp(0.0, 255.0) as u8;
            for y in r * 4..r * 4 + 4 {
                for x in c * 4..c * 4 + 4 {
                    shade[y * w as usize + x] = v;
                }
            }
        }
    }
    let fit = fit_light(&mesh, &shade, (w, h)).expect("a fit");
    assert!(fit.r2 > 0.95, "{fit:?}");
    let dot: f32 = (0..3).map(|i| fit.direction[i] * light[i]).sum();
    assert!(dot > 0.98, "{fit:?} vs {light:?}");
}
fn physical_bed_mirror(bed: [f32; 3], light: f32, tint: [f32; 3], depth: f32, mu: f32) -> [f32; 3] {
    let s = WaterSettings::default();
    let per = s.meters_per_cell;
    let lin = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let enc = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let mu = mu.max(0.05);
    let path = depth / mu;
    let shared = s.light_fallback.expect("fallback");
    let l_dir = light_from_angles(shared.0, shared.1);
    let l_y = l_dir[1].max(0.22);
    let s_sun = depth / l_y;
    let eta = 1.0 / WATER_IOR;
    let sin2_t = eta * eta * (1.0 - l_dir[1] * l_dir[1]).max(0.0);
    let l_down_y = (1.0 - sin2_t).max(0.0).sqrt().max(0.35);
    let cos_scatter = (l_down_y * mu).clamp(-1.0, 1.0);
    let g_hg = 0.42f32;
    let hg_denom = (1.0 + g_hg * g_hg - 2.0 * g_hg * cos_scatter).max(0.08);
    let ph_hg = ((1.0 - g_hg * g_hg) / (hg_denom * hg_denom.sqrt())).min(1.65);
    let sss_boost = 0.42 + 0.48 * s.subsurface_scattering.min(1.5);
    std::array::from_fn(|k| {
        let a_sel = (s.pure_absorption[k] + s.dissolved_absorption[k]) * per;
        let a = a_sel + s.turbidity * s.turbidity_absorption * per;
        let b = (PURE_BACKSCATTER[k] + s.turbidity * s.backscatter_ratio * tint[k]) * per;
        let c_up = (a + b).max(1e-5);
        let t_up = (-c_up * path).exp();
        let t_down = (-a_sel * 0.40 * s_sun).exp();
        let t_bed = t_up * t_down;
        let k_amb = c_up * (1.0 + 0.65 * mu);
        let in_amb = light * 0.58 * (b * 0.5 / k_amb) * (1.0 - (-k_amb * path).exp());
        let k_sun = c_up + (a_sel * 0.42 + b) * (mu / l_down_y);
        let in_sun = light * sss_boost * ph_hg * (b * 0.5 / k_sun) * (1.0 - (-k_sun * path).exp());
        enc(lin(bed[k]) * t_bed + in_amb + in_sun)
    })
}

#[test]
fn the_physical_bed_is_the_dry_terrain_at_the_waterline_and_never_lighter() {
    let sand = [0.76, 0.66, 0.48];
    let tint = {
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let w = [0.06f32, 0.12, 0.14].map(lin);
        let m = w[0].max(w[1]).max(w[2]);
        w.map(|v| v / m)
    };
    let at = |d: f32| physical_bed_mirror(sand, 0.71, tint, d, 0.7);
    let zero = at(0.0);
    for k in 0..3 {
        assert!((zero[k] - sand[k]).abs() < 1e-5, "{zero:?}");
    }
    let mut last = zero;
    for d in [0.01, 0.05, 0.1, 0.3, 1.0, 5.0] {
        let c = at(d);
        for k in 0..3 {
            assert!(
                c[k] <= last[k] + 1e-6,
                "lighter at depth {d}: {c:?} after {last:?}"
            );
        }
        last = c;
    }
}
#[test]
fn the_fetch_is_short_in_the_lee_and_long_downwind() {
    let (w, h) = (25u32, 5u32);
    let info: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            if i % w == 0 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                [-1.0, 0.0, 1.0, 1.0]
            }
        })
        .collect();
    let map = ShelterMap::new(&info, (w, h), 1.589);
    let fetch_at = |f: &[u8], c: u32| ShelterMap::decode(f[((w + c) * 4) as usize]);
    let f = map.fetch(std::f64::consts::PI, 1.0);
    assert_eq!(f[(w * 4) as usize], 0, "dry");
    let (near, mid, far) = (fetch_at(&f, 1), fetch_at(&f, 4), fetch_at(&f, 12));
    assert!((near - 0.5 * 1.589).abs() < 0.2, "{near}");
    assert!(near < mid && mid < far, "{near} {mid} {far}");
    let g = map.fetch(0.0, 1.0);
    assert!(fetch_at(&g, 1) > 200.0);
    let n = map.fetch(0.0, 0.0);
    assert!(
        (fetch_at(&n, 3) - 3.0 * 1.589).abs() < 0.5,
        "{}",
        fetch_at(&n, 3)
    );
}
#[test]
fn the_fetch_sweep_is_the_march() {
    let (w, h) = (70u32, 50u32);
    let info: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let (c, r) = ((i % w) as f32, (i / w) as f32);
            let lake = ((c - 35.0) / 30.0).powi(2) + ((r - 25.0) / 20.0).powi(2) < 1.0;
            let channel = (r - 25.0).abs() < 3.0 && c > 50.0;
            let island = ((c - 30.0).powi(2) + (r - 20.0).powi(2)) < 16.0
                || ((c * 7.0 + r * 13.0) as u32).is_multiple_of(97);
            let spit = (c - 45.0).abs() < 1.0 && r > 30.0;
            if (lake || channel) && !island && !spit {
                [-1.0, 0.0, 1.0, 1.0]
            } else {
                [0.0, 0.0, 0.0, 0.0]
            }
        })
        .collect();
    let map = ShelterMap::new(&info, (w, h), 1.589);
    let march = |direction: f64, windiness: f64| {
        let reach = FETCH_MAX / map.meters_per_cell;
        let rays = ShelterMap::rays(direction);
        let total: f32 = rays.iter().map(|r| r.2).sum();
        let mut cells = vec![0.0f32; (w * h) as usize];
        for (i, cell) in cells.iter_mut().enumerate() {
            if !map.wet[i] {
                continue;
            }
            let (c, r) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
            for &(dc, dr, weight) in &rays {
                let (mut k, mut n) = (0.0f32, 0.0f32);
                while n < reach {
                    k += 1.0;
                    let x = c + (k * dc + 0.5).floor();
                    let y = r + (k * dr + 0.5).floor();
                    if x < 0.0 || y < 0.0 || x >= w as f32 || y >= h as f32 {
                        n = reach;
                        break;
                    }
                    if !map.wet[(y as u32 * w + x as u32) as usize] {
                        break;
                    }
                    n += 1.0;
                }
                *cell += weight * n / total;
            }
        }
        map.encode(&cells, windiness)
    };
    let (mut off, mut wet) = (0usize, 0usize);
    for step in 0..72 {
        let direction = f64::from(step) * 5.0_f64.to_radians() + 0.01;
        for windiness in [1.0, 0.4] {
            let sweep = map.fetch(direction, windiness);
            assert!(
                sweep == march(direction, windiness),
                "{} deg, windiness {windiness}",
                step * 5
            );
            let old = map.fetch_march(direction, windiness);
            off += (0..sweep.len() / 4)
                .filter(|&i| sweep[i * 4] != old[i * 4])
                .count();
            wet += map.wet.iter().filter(|&&x| x).count();
        }
    }
    assert!(off * 200 < wet, "{off} of {wet}");
}
#[test]
fn squared_distance_is_exact() {
    let (w, h) = (23usize, 17usize);
    let seed: Vec<bool> = (0..w * h).map(|i| i % 37 == 5 || i == 200).collect();
    let d = squared_distance(&seed, (w, h));
    for (i, &got) in d.iter().enumerate() {
        let (c, r) = ((i % w) as f32, (i / w) as f32);
        let want = (0..w * h)
            .filter(|&j| seed[j])
            .map(|j| ((j % w) as f32 - c).powi(2) + ((j / w) as f32 - r).powi(2))
            .fold(f32::MAX, f32::min);
        assert_eq!(got, want, "{i}");
    }
}
#[test]
fn the_shared_light_is_near_every_fit() {
    let shared = WaterSettings::default().light_fallback.expect("a fallback");
    let d = light_from_angles(shared.0, shared.1);
    for fit in [
        [0.573f32, 0.553, -0.604],
        [0.621, 0.520, -0.587],
        [0.652, 0.264, -0.711],
    ] {
        let f = normalized(fit);
        let dot: f32 = (0..3).map(|i| d[i] * f[i]).sum();
        assert!(dot > 0.95, "{d:?} vs {f:?}: {dot}");
    }
    let g = light_from_angles(31.3, -136.6);
    assert!(
        (g[0] - 0.621).abs() < 0.01 && (g[2] + 0.587).abs() < 0.01,
        "{g:?}"
    );
}
#[test]
fn coverage_is_the_signed_distance_to_the_drawn_edge() {
    let info: Vec<[f32; 4]> = (0..9)
        .map(|i| {
            if i < 5 {
                [-1.0, 0.0, 1.0, 0.0]
            } else {
                [0.0, 0.0, 0.0, 0.0]
            }
        })
        .collect();
    let mesh = synthetic_mesh(8, 1, |_, _| 0);
    let sd: Vec<f32> = coverage(&info, (9, 1), &mesh)
        .iter()
        .map(|&g| f32::from(g) / 255.0 * 16.0 - 8.0)
        .collect();
    for (i, want) in [5.0, 4.0, 3.0, 2.0, 1.0, -1.0, -2.0, -3.0, -4.0]
        .iter()
        .enumerate()
    {
        assert!((sd[i] - want).abs() < 0.05, "{i}: {} vs {want}", sd[i]);
    }
}
#[test]
fn water_category4_shader_parses_and_validates() {
    let src = WaterCategory4::SHADER_SRC;
    let module =
        naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .expect("water_billboard.wgsl validates");
}

#[test]
fn water_vertex_shaders_only_use_group3_bindings_0_and_1() {
    let module = naga::front::wgsl::parse_str(WaterShading::SHADER_SRC)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::SHADER_SRC)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .expect("water.wgsl validates");
    for (ep_idx, ep) in module.entry_points.iter().enumerate() {
        if ep.stage != naga::ShaderStage::Vertex {
            continue;
        }
        let ep_info = info.get_entry_point(ep_idx);
        for (handle, var) in module.global_variables.iter() {
            if ep_info[handle].is_empty() {
                continue;
            }
            if let Some(binding) = &var.binding {
                assert!(
                    binding.group == 0 || binding.group == 3,
                    "vertex entry {} uses group {} binding {}",
                    ep.name,
                    binding.group,
                    binding.binding
                );
                if binding.group == 3 {
                    let allowed = if ep.name == "vs_surface" {
                        matches!(binding.binding, 0 | 1 | 4 | 5 | 6 | 7 | 11 | 12)
                    } else {
                        binding.binding <= 1
                    };
                    assert!(
                        allowed,
                        "vertex entry {} uses disallowed group 3 binding {}",
                        ep.name, binding.binding
                    );
                }
            }
        }
    }
}

#[test]
fn shelter_map_bounds_allocation_on_tiny_or_nan_meters_per_cell() {
    let (w, h) = (32u32, 24u32);
    let info: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            if i % w == 0 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                [-1.0, 0.0, 1.0, 1.0]
            }
        })
        .collect();
    for mpc in [0.0f32, -1.0, 1e-6, f32::NAN, f32::INFINITY] {
        let map = ShelterMap::new(&info, (w, h), mpc);
        let max_expected = ((w as f64).hypot(h as f64).ceil() as usize) + 1;
        assert!(
            map.samples <= max_expected,
            "mpc={mpc}: samples={}",
            map.samples
        );
        assert!(
            map.padded.len() < 100_000,
            "mpc={mpc}: padded={}",
            map.padded.len()
        );
        let fetch = map.fetch(0.0, 1.0);
        assert_eq!(fetch.len(), (w * h * 4) as usize);
        assert_eq!(fetch[0], 0);
        assert!(fetch[4] > 0);
    }
}

#[test]
fn map_water_colors_fills_out_of_radius_cells_from_nearest_computed() {
    let mut mesh = synthetic_mesh(8, 6, |_, _| -512);
    let (cw, ch) = (8usize, 6usize);
    mesh.cells[cw + 1].flags = 0x0800;
    mesh.cells[cw + 1].media_height = 0;
    mesh.cells[cw + 6].flags = 0x1000;
    mesh.cells[cw + 6].media_height = 0;
    let mut rgba = vec![0u8; cw * ch * 4];
    for c in 0..cw {
        for r in 0..ch {
            let o = (r * cw + c) * 4;
            if (c, r) == (1, 1) {
                rgba[o..o + 4].copy_from_slice(&[20, 80, 160, 255]);
            } else if (c, r) == (6, 1) {
                rgba[o..o + 4].copy_from_slice(&[40, 140, 220, 255]);
            } else {
                rgba[o..o + 4].copy_from_slice(&[200, 180, 120, 255]);
            }
        }
    }
    let out = map_water_colors(&mesh, 0, &rgba, (cw as u32, ch as u32), 1.0).expect("colors");
    for r in 0..ch {
        for c in 0..cw {
            let o = (r * cw + c) * 4;
            assert_eq!(out[o + 3], 255, "unfilled cell ({c}, {r})");
            assert!(out[o..o + 3] != [0, 0, 0], "black cell ({c}, {r})");
        }
    }
    assert_eq!(&out[(cw + 3) * 4..(cw + 3) * 4 + 3], &[20, 80, 160]);
    assert_eq!(&out[(cw + 4) * 4..(cw + 4) * 4 + 3], &[40, 140, 220]);
    assert_eq!(&out[(5 * cw + 1) * 4..(5 * cw + 1) * 4 + 3], &[20, 80, 160]);
    assert_eq!(
        &out[(5 * cw + 6) * 4..(5 * cw + 6) * 4 + 3],
        &[40, 140, 220]
    );

    let dry = synthetic_mesh(4, 4, |_, _| 0);
    let dry_rgba = vec![128u8; 4 * 4 * 4];
    let dry_out = map_water_colors(&dry, 0, &dry_rgba, (4, 4), 1.0).expect("dry colors");
    assert!(dry_out.iter().all(|&b| b == 0));
}

#[test]
fn triangle_near_water_excludes_far_dry_triangles() {
    let (w, h) = (10u32, 10u32);
    let mut info = vec![[0.0f32; 4]; (w * h) as usize];
    info[w as usize + 1] = [-1.0, 0.0, 1.0, 1.0];
    let v = |c: u32, r: u32| TerrainVertex {
        position: [0.0; 3],
        uv: [c as f32 / (w - 1) as f32, r as f32 / (h - 1) as f32],
        cell_flags: 0,
    };
    let verts = [v(0, 0), v(1, 1), v(2, 2), v(7, 7), v(8, 7), v(8, 8)];
    assert!(triangle_near_water([0, 1, 2], &verts, (w, h), &info));
    assert!(!triangle_near_water([3, 4, 5], &verts, (w, h), &info));
}

fn f16_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exp = (h >> 10) & 0x1f;
    let frac = u32::from(h & 0x03ff);
    let bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut m = frac;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x03ff) << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (frac << 13)
    } else {
        sign | ((u32::from(exp) + 127 - 15) << 23) | (frac << 13)
    };
    f32::from_bits(bits)
}

fn catmull_rom_reference(w: usize, h: usize, floor: &[[f32; 4]], cx: f32, cy: f32) -> f32 {
    let weights = |t: f32| {
        let t2 = t * t;
        let t3 = t2 * t;
        [
            -0.5 * t + t2 - 0.5 * t3,
            1.0 - 2.5 * t2 + 1.5 * t3,
            0.5 * t + 2.0 * t2 - 1.5 * t3,
            -0.5 * t2 + 0.5 * t3,
        ]
    };
    let last_c = (w - 1) as i32;
    let last_r = (h - 1) as i32;
    let cx = cx.clamp(0.0, last_c as f32);
    let cy = cy.clamp(0.0, last_r as f32);
    let bx = cx.floor();
    let by = cy.floor();
    let wx = weights(cx - bx);
    let wy = weights(cy - by);
    let fx = bx as i32 - 1;
    let fy = by as i32 - 1;
    let mut sum = 0.0;
    for (j, &wj) in wy.iter().enumerate() {
        let r = (fy + j as i32).clamp(0, last_r) as usize;
        for (i, &wi) in wx.iter().enumerate() {
            let c = (fx + i as i32).clamp(0, last_c) as usize;
            sum += wi * wj * floor[r * w + c][0];
        }
    }
    sum
}

fn sample_smooth_floor_bilinear(sw: usize, sh: usize, smooth: &[u16], cx: f32, cy: f32) -> f32 {
    let sx = (cx * SMOOTH_FLOOR_SCALE as f32).clamp(0.0, (sw - 1) as f32);
    let sy = (cy * SMOOTH_FLOOR_SCALE as f32).clamp(0.0, (sh - 1) as f32);
    let x0 = sx.floor() as usize;
    let y0 = sy.floor() as usize;
    let x1 = (x0 + 1).min(sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let h00 = f16_to_f32(smooth[y0 * sw + x0]);
    let h10 = f16_to_f32(smooth[y0 * sw + x1]);
    let h01 = f16_to_f32(smooth[y1 * sw + x0]);
    let h11 = f16_to_f32(smooth[y1 * sw + x1]);
    let top = h00 + (h10 - h00) * fx;
    let bot = h01 + (h11 - h01) * fx;
    top + (bot - top) * fy
}

#[test]
fn smooth_floor_upsample_matches_catmull_rom_on_grid_and_subcells() {
    let (w, h) = (17u32, 13u32);
    let floor: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let (c, r) = ((i % w) as f32, (i / w) as f32);
            let height = 2.5 * (c * 0.45).sin() * (r * 0.35).cos() + 0.15 * c - 0.1 * r - 1.2;
            [height, 0.0, 1.0, 1.0]
        })
        .collect();
    let (sw, sh) = smooth_floor_dims(w, h);
    assert_eq!((sw, sh), ((w - 1) * 4 + 1, (h - 1) * 4 + 1));
    let smooth = upsample_smooth_floor(w, h, &floor);
    assert_eq!(smooth.len(), (sw * sh) as usize);

    let mut max_grid_err = 0.0f32;
    let mut max_quarter_err = 0.0f32;
    let mut max_subcell_err = 0.0f32;

    for r in 0..h {
        for c in 0..w {
            let want = catmull_rom_reference(w as usize, h as usize, &floor, c as f32, r as f32);
            let got =
                sample_smooth_floor_bilinear(sw as usize, sh as usize, &smooth, c as f32, r as f32);
            max_grid_err = max_grid_err.max((got - want).abs());
        }
    }
    for sy in 0..sh {
        for sx in 0..sw {
            let cx = sx as f32 * 0.25;
            let cy = sy as f32 * 0.25;
            let want = catmull_rom_reference(w as usize, h as usize, &floor, cx, cy);
            let got = sample_smooth_floor_bilinear(sw as usize, sh as usize, &smooth, cx, cy);
            max_quarter_err = max_quarter_err.max((got - want).abs());
        }
    }
    for r in 0..h - 1 {
        for c in 0..w - 1 {
            for &dy in &[0.125f32, 0.33, 0.625, 0.875] {
                for &dx in &[0.125f32, 0.37, 0.625, 0.875] {
                    let cx = c as f32 + dx;
                    let cy = r as f32 + dy;
                    let want = catmull_rom_reference(w as usize, h as usize, &floor, cx, cy);
                    let got =
                        sample_smooth_floor_bilinear(sw as usize, sh as usize, &smooth, cx, cy);
                    max_subcell_err = max_subcell_err.max((got - want).abs());
                }
            }
        }
    }
    for &(cx, cy) in &[(-1.5, -0.5), (w as f32 + 2.0, h as f32 + 1.0), (-0.1, 3.3)] {
        let want = catmull_rom_reference(w as usize, h as usize, &floor, cx, cy);
        let got = sample_smooth_floor_bilinear(sw as usize, sh as usize, &smooth, cx, cy);
        assert!(
            (got - want).abs() < 0.005,
            "clamp ({cx}, {cy}): {got} vs {want}"
        );
    }

    assert!(
        max_grid_err < 0.002,
        "grid vertex max error too large: {max_grid_err}"
    );
    assert!(
        max_quarter_err < 0.002,
        "quarter-cell max error too large: {max_quarter_err}"
    );
    assert!(
        max_subcell_err < 0.02,
        "sub-cell max error too large: {max_subcell_err}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn update_floor_updates_smooth_floor_texture() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    if is_windows_arm64_warp(&adapter) {
        return;
    }
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let mut mesh = synthetic_mesh(6, 6, |_, _| -512);
    mesh.cells[6 + 2].flags = 0x0800;
    mesh.cells[6 + 2].media_height = 0;

    let config = crate::pipeline::RenderPipelineConfig {
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        width: 64,
        height: 64,
    };
    let terrain = TerrainRenderer::new(&device, &queue, &config);
    let billboards = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let surface = MediaSurface {
        mesh_flags: 0,
        wobble: MediaWobble::default(),
    };
    let settings = WaterSettings {
        wind_ripples: false,
        ripples: false,
        ..Default::default()
    };
    let water = WaterShading::new(
        &device,
        &queue,
        &terrain,
        &mesh,
        1.0,
        surface,
        &settings,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards,
    );

    let read_smooth_texel_0 = |water: &WaterShading| -> f32 {
        let (sw, sh) = (
            water.smooth_floor_texture.width(),
            water.smooth_floor_texture.height(),
        );
        let padded_bpr = (sw * 8).div_ceil(256) * 256;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Smooth Floor Readback"),
            size: u64::from(padded_bpr * sh),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &water.smooth_floor_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(sh),
                },
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let bits = u16::from_le_bytes([data[0], data[1]]);
        drop(data);
        staging.unmap();
        f16_to_f32(bits)
    };

    assert!((read_smooth_texel_0(&water) - (-1.0)).abs() < 1e-3);
    mesh.cells[0].physical_height = 1024;
    water.update_floor(&queue, &mesh);
    assert!((read_smooth_texel_0(&water) - 2.0).abs() < 1e-3);
}

fn sample_sub_band_lut_linear(lut: &[u16; SUB_BAND_LUT_LEN], r: f32) -> f32 {
    let x = r.clamp(0.0, 1.0) * (SUB_BAND_LUT_LEN - 1) as f32;
    let i0 = (x.floor() as usize).min(SUB_BAND_LUT_LEN - 1);
    let i1 = (i0 + 1).min(SUB_BAND_LUT_LEN - 1);
    let f = x - i0 as f32;
    let v0 = f16_to_f32(lut[i0]);
    let v1 = f16_to_f32(lut[i1]);
    v0 + (v1 - v0) * f
}

#[test]
fn sub_band_variance_lut_matches_analytical_formula() {
    let lowest = crate::water::fft::band(crate::water::fft::CASCADES - 1).1 as f32;
    let configs = [
        (0.03f32, 16.0f32),
        (0.03, 6.0),
        (0.015, 10.0),
        (0.05, 4.0),
        (0.5, 6.0),
    ];
    let winds = [0.0f64, 0.1, 0.5, 1.0, 1.5, 3.0, 6.0, 12.0, 25.0];
    let mut max_texel_abs_err = 0.0f32;
    let mut max_texel_rel_err = 0.0f32;
    let mut max_interp_abs_err = 0.0f32;
    let mut max_roughness_err = 0.0f32;

    for &(min_wl, max_wl) in &configs {
        let k_lo = std::f64::consts::TAU / f64::from(max_wl);
        let k_hi = std::f64::consts::TAU / f64::from(min_wl);
        let k_hi_f32 = k_hi as f32;
        for &u in &winds {
            let developed = crate::water::fft::developed_peak(u) as f32;
            let saturation = crate::water::fft::saturation(u, k_lo, k_hi) as f32;
            let u_f32 = u as f32;
            let lut = build_sub_band_lut(u_f32, developed, saturation, lowest, k_hi_f32);

            if 4.0 * k_hi_f32 <= lowest {
                assert!(
                    lut.iter().all(|&bits| bits == 0),
                    "expected zero LUT when 4*k_hi <= lowest (min_wl={min_wl}, u={u})"
                );
                assert_eq!(
                    sub_band_variance(developed, lowest, k_hi_f32, saturation),
                    0.0
                );
                continue;
            }

            for (i, &bits) in lut.iter().enumerate() {
                let r = i as f32 / (SUB_BAND_LUT_LEN - 1) as f32;
                let k_p = fetch_peak_for_r(r, u_f32, developed);
                let exact = sub_band_variance(k_p, lowest, k_hi_f32, saturation);
                let got = f16_to_f32(bits);
                let err = (got - exact).abs();
                max_texel_abs_err = max_texel_abs_err.max(err);
                if exact > 1e-4 {
                    max_texel_rel_err = max_texel_rel_err.max(err / exact);
                }
            }

            let mut prev = 0.0f32;
            for step in 0..=1024 {
                let r = step as f32 / 1024.0;
                let k_p = fetch_peak_for_r(r, u_f32, developed);
                let exact = sub_band_variance(k_p, lowest, k_hi_f32, saturation);
                let got = sample_sub_band_lut_linear(&lut, r);
                let abs_err = (got - exact).abs();
                max_interp_abs_err = max_interp_abs_err.max(abs_err);
                let toksvig_err = (1.0 / (1.0 + 64.0 * got) - 1.0 / (1.0 + 64.0 * exact)).abs();
                max_roughness_err = max_roughness_err.max(toksvig_err);
                assert!(
                    got + 1e-5 >= prev,
                    "LUT should be monotone non-decreasing with fetch (min_wl={min_wl}, u={u}, r={r}: {got} < {prev})"
                );
                prev = got;
            }
            let open_val = f16_to_f32(lut[SUB_BAND_LUT_LEN - 1]);
            let dev_val = sub_band_variance(developed, lowest, k_hi_f32, saturation);
            assert!(
                open_val <= dev_val + 1e-4,
                "fetch-limited variance must not exceed developed variance: {open_val} > {dev_val}"
            );
        }
    }

    assert!(
        max_texel_abs_err < 5e-5,
        "LUT texel max abs error too large: {max_texel_abs_err}"
    );
    assert!(
        max_texel_rel_err < 1e-3,
        "LUT texel max rel error too large: {max_texel_rel_err}"
    );
    assert!(
        max_interp_abs_err < 2e-4,
        "LUT interpolated max abs error too large: {max_interp_abs_err}"
    );
    assert!(
        max_roughness_err < 1e-2,
        "Toksvig roughness factor error too large: {max_roughness_err}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn set_wind_updates_sub_band_lut_for_shelter_on_and_off() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    if is_windows_arm64_warp(&adapter) {
        return;
    }
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let read_lut = |water: &WaterShading| -> [u16; SUB_BAND_LUT_LEN] {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Sub-Band LUT Readback"),
            size: (SUB_BAND_LUT_LEN * 2) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &water.sub_band_lut,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((SUB_BAND_LUT_LEN * 2) as u32),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: SUB_BAND_LUT_LEN as u32,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let out = std::array::from_fn(|i| u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]));
        drop(data);
        staging.unmap();
        out
    };

    let mut mesh = synthetic_mesh(8, 8, |_, _| -512);
    mesh.cells[8 + 2].flags = 0x0800;
    mesh.cells[8 + 2].media_height = 0;
    let config = crate::pipeline::RenderPipelineConfig {
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        width: 64,
        height: 64,
    };
    let terrain = TerrainRenderer::new(&device, &queue, &config);
    let billboards = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let surface = MediaSurface {
        mesh_flags: 0,
        wobble: MediaWobble::default(),
    };

    let shelter_on = WaterSettings {
        wind_ripples: true,
        shelter: true,
        ripples: false,
        ..Default::default()
    };
    let mut water_on = WaterShading::new(
        &device,
        &queue,
        &terrain,
        &mesh,
        1.0,
        surface,
        &shelter_on,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards,
    );
    assert!(read_lut(&water_on).iter().all(|&b| b == 0));

    water_on.set_wind(&queue, 0.0, Some([4 * 65536, 0, 0]));
    let expected_1 = build_sub_band_lut(
        water_on.uniforms.fetch[1],
        water_on.uniforms.spectrum[0],
        water_on.uniforms.spectrum[1],
        water_on.uniforms.spectrum[2],
        water_on.uniforms.spectrum[3],
    );
    assert_eq!(read_lut(&water_on), expected_1);
    let key_1 = water_on.sub_band_key;
    assert!(water_on.uniforms.fft[1] > 0.0);

    water_on.set_wind(&queue, 0.1, Some([0, 4 * 65536, 0]));
    assert_eq!(water_on.sub_band_key, key_1);

    water_on.set_wind(&queue, 0.2, Some([24 * 65536, 0, 0]));
    assert_ne!(water_on.sub_band_key, key_1);
    let expected_2 = build_sub_band_lut(
        water_on.uniforms.fetch[1],
        water_on.uniforms.spectrum[0],
        water_on.uniforms.spectrum[1],
        water_on.uniforms.spectrum[2],
        water_on.uniforms.spectrum[3],
    );
    assert_ne!(expected_1, expected_2);
    assert_eq!(read_lut(&water_on), expected_2);

    let shelter_off = WaterSettings {
        wind_ripples: true,
        shelter: false,
        ripples: false,
        ..Default::default()
    };
    let mut water_off = WaterShading::new(
        &device,
        &queue,
        &terrain,
        &mesh,
        1.0,
        surface,
        &shelter_off,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards,
    );
    water_off.set_wind(&queue, 0.0, None);
    assert!((water_off.uniforms.swell_wave[3] - 32.0_f32.to_radians()).abs() < 1e-5);
    water_off.set_wind(&queue, 0.0, Some([10 * 65536, 0, 0]));
    assert!((water_off.uniforms.swell_wave[3].abs() - std::f32::consts::PI).abs() < 1e-5);
    let wind_dir_before = water_off.uniforms.swell_wave[3];
    let expected_scalar = sub_band_variance(
        water_off.uniforms.spectrum[0],
        water_off.uniforms.spectrum[2],
        water_off.uniforms.spectrum[3],
        water_off.uniforms.spectrum[1],
    );
    assert_eq!(water_off.uniforms.fft[1], expected_scalar);
    assert!(expected_scalar > 0.0);
    assert!(read_lut(&water_off).iter().all(|&b| b == 0));

    let live_next = WaterSettings {
        caustics: false,
        caustics_strength: 0.9,
        subsurface_scattering: 0.8,
        foam: true,
        foam_strength: 1.35,
        flow: false,
        flow_speed: 0.65,
        swell_height: 0.34,
        swell_wavelength: 18.0,
        swell_steepness: 0.62,
        shore_waves: 0.35,
        ..shelter_off
    };
    assert!(!water_off.requires_rebuild_for(&live_next, 1.0));
    assert!(water_off.update_settings(&queue, &mesh, 1.0, &live_next));
    assert_eq!(water_off.uniforms.optics[0], 0.0);
    assert!((water_off.uniforms.optics[1] - 0.8).abs() < 1e-6);
    assert_eq!(water_off.uniforms.flow_foam[0], 0.0);
    assert_eq!(water_off.uniforms.flow_foam[1], 0.0);
    assert!((water_off.uniforms.flow_foam[2] - 1.35).abs() < 1e-6);
    assert!((water_off.uniforms.flow_foam[3] - 0.35).abs() < 1e-6);
    assert!((water_off.uniforms.falloff[3] - 1.0).abs() < 1e-6);
    assert!((water_off.uniforms.swell_wave[0] - 0.34).abs() < 1e-6);
    assert!((water_off.uniforms.swell_wave[1] - 18.0).abs() < 1e-6);
    assert!((water_off.uniforms.swell_wave[2] - 0.62).abs() < 1e-6);
    assert_eq!(water_off.uniforms.swell_wave[3], wind_dir_before);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn enhanced_water_init_fits_in_1mb_stack() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    assert!(
        std::mem::size_of::<WaterShading>() <= 2048,
        "WaterShading grew to {} bytes",
        std::mem::size_of::<WaterShading>()
    );

    let handle = std::thread::Builder::new()
        .name("water-1mb-stack".into())
        .stack_size(1024 * 1024)
        .spawn(|| {
            let module = naga::front::wgsl::parse_str(WaterShading::SHADER_SRC)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::SHADER_SRC)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::default(),
            )
            .validate(&module)
            .expect("water shader validates");

            let mut synth = synthetic_mesh(96, 96, |c, r| {
                if (20..76).contains(&c) && (20..76).contains(&r) {
                    -512
                } else {
                    256
                }
            });
            for r in 20..76 {
                for c in 20..76 {
                    let cell = &mut synth.cells[r * 96 + c];
                    cell.flags = 0x0800 | 0x1000;
                    cell.media_height = 0;
                }
            }

            let mut meshes = vec![("synthetic".to_string(), synth)];
            for (name, id) in [("willow_creek", b"00tm"), ("salvation", b"cr01")] {
                if let Some((mesh, _, _)) = mandrake_view::water::bed::stock_map(id) {
                    meshes.push((name.to_string(), mesh));
                }
            }

            for (name, mesh) in &meshes {
                let (w, h, info) = grid_info(mesh, 0);
                let cov = coverage(&info, (w as usize, h as usize), mesh);
                assert_eq!(cov.len(), (w * h) as usize, "{name}");
                let shelter =
                    ShelterMap::new(&info, (w, h), WaterSettings::default().meters_per_cell);
                let fetch = shelter.fetch(0.5, 0.8);
                assert_eq!(fetch.len(), (w * h * 4) as usize, "{name}");
                let smooth = upsample_smooth_floor(w, h, &info);
                let (sw, sh) = smooth_floor_dims(w, h);
                assert_eq!(smooth.len(), (sw * sh) as usize, "{name}");
            }

            let instance = wgpu::Instance::default();
            let Ok(adapter) =
                block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            else {
                return;
            };
            if is_windows_arm64_warp(&adapter) {
                return;
            }
            let Ok((device, queue)) =
                block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            else {
                return;
            };
            let config = crate::pipeline::RenderPipelineConfig {
                target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
                depth_format: Some(wgpu::TextureFormat::Depth32Float),
                width: 64,
                height: 64,
            };
            let terrain = TerrainRenderer::new(&device, &queue, &config);
            let billboards = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
            let surface = MediaSurface {
                mesh_flags: 0,
                wobble: MediaWobble::default(),
            };
            let settings = WaterSettings::default();
            for (_name, mesh) in &meshes {
                let mut water = WaterShading::new(
                    &device,
                    &queue,
                    &terrain,
                    mesh,
                    1.0,
                    surface,
                    &settings,
                    wgpu::TextureFormat::Rgba8Unorm,
                    &billboards,
                );
                water.set_wind(&queue, 0.0, Some([10 * 65536, 0, 0]));
                water.flush_waves(&queue);
            }
        })
        .expect("spawn 1 MB stack thread");
    handle
        .join()
        .expect("enhanced water init overflowed 1 MB stack");
}

fn f16_to_f32_test(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = i32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let val = (mant as f32) * 2.0f32.powi(-24);
        return if sign != 0 { -val } else { val };
    }
    if exp == 31 {
        return f32::from_bits(sign | 0x7f80_0000 | (mant << 13));
    }
    let f_exp = ((exp - 15 + 127) as u32) << 23;
    f32::from_bits(sign | f_exp | (mant << 13))
}

#[test]
fn subdivided_surface_mesh_preserves_area_and_shares_edge_vertices() {
    let verts = vec![
        TerrainVertex::new([2.0, 0.0, -2.0], [0.0, 0.0], 0),
        TerrainVertex::new([1.0, 0.0, -2.0], [1.0, 0.0], 0),
        TerrainVertex::new([1.0, 0.0, -1.0], [1.0, 1.0], 0),
        TerrainVertex::new([2.0, 0.0, -1.0], [0.0, 1.0], 0),
    ];
    let info = vec![[-1.0, 0.0, 1.0, 1.0]; 4];
    let indices = vec![0, 1, 2, 0, 2, 3];
    let (sub_v, sub_i, k) = build_subdivided_surface_mesh(&verts, &indices, (2, 2), &info);
    assert_eq!(k, 3);
    assert_eq!(sub_i.len(), 2 * 9 * 3);
    assert_eq!(sub_v.len(), 16);
}

#[test]
fn subdivided_surface_mesh_excludes_dry_triangles_and_subdivides_wet() {
    let (w, h) = (5u32, 2u32);
    let mut verts = Vec::with_capacity((w * h) as usize);
    let mut info = Vec::with_capacity((w * h) as usize);
    for r in 0..h {
        for c in 0..w {
            verts.push(TerrainVertex::new(
                [-(c as f32), 0.0, r as f32],
                [c as f32 / (w - 1) as f32, r as f32 / (h - 1) as f32],
                0,
            ));
            if c <= 1 {
                info.push([-1.0, 0.0, 1.0, 1.0]);
            } else if c == 2 {
                info.push([1.0, 0.0, 1.0, 0.45]);
            } else {
                info.push([2.0, 2.0, 0.0, 0.0]);
            }
        }
    }
    let mut all_indices = Vec::new();
    for cell_c in 0..(w - 1) {
        let i00 = cell_c;
        let i10 = cell_c + 1;
        let i01 = w + cell_c;
        let i11 = w + cell_c + 1;
        all_indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
    }
    assert_eq!(all_indices.len(), 4 * 2 * 3);

    let (sub_v, sub_i, k) = build_subdivided_surface_mesh(&verts, &all_indices, (w, h), &info);
    assert_eq!(k, 3);
    assert_eq!(sub_i.len(), 4 * 9 * 3);
    assert!(!sub_v.is_empty());
    for v in &sub_v {
        assert!(
            v.uv[0] <= 0.5 + 1.0e-5,
            "dry cells at c >= 2..4 must be excluded: uv={:?}",
            v.uv
        );
    }

    let dry_only = &all_indices[4 * 3..];
    let (dry_v, dry_i, dry_k) = build_subdivided_surface_mesh(&verts, dry_only, (w, h), &info);
    assert_eq!(dry_k, 1);
    assert!(dry_v.is_empty() && dry_i.is_empty());

    let wet_tri = [0u32, 1, w + 1];
    let mut medium_wet = Vec::with_capacity(20_000 * 3);
    for _ in 0..20_000 {
        medium_wet.extend_from_slice(&wet_tri);
    }
    let (_, _, k_med) = build_subdivided_surface_mesh(&verts, &medium_wet, (w, h), &info);
    assert_eq!(k_med, 2);
}

#[test]
fn water_and_refl_half_shaders_respect_16_sampled_textures_per_stage() {
    for (name, src, max_frag) in [
        ("water", WaterShading::SHADER_SRC, 16usize),
        (
            "water_refl_half",
            WaterShading::REFL_HALF_SHADER_SRC,
            11usize,
        ),
    ] {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));

        let total_declared_textures = module
            .global_variables
            .iter()
            .filter(|(_, var)| matches!(module.types[var.ty].inner, naga::TypeInner::Image { .. }))
            .count();
        if name == "water_refl_half" {
            assert!(
                total_declared_textures <= 12,
                "REFL_HALF_SHADER_SRC declared {total_declared_textures} total images"
            );
        }

        for (ep_idx, ep) in module.entry_points.iter().enumerate() {
            let ep_info = info.get_entry_point(ep_idx);
            let used_textures = module
                .global_variables
                .iter()
                .filter(|&(handle, var)| {
                    !ep_info[handle].is_empty()
                        && matches!(module.types[var.ty].inner, naga::TypeInner::Image { .. })
                })
                .count();
            let limit = if ep.stage == naga::ShaderStage::Fragment {
                max_frag
            } else {
                16
            };
            assert!(
                used_textures <= limit,
                "{name} entry point {} ({:?}) uses {used_textures} textures > {limit}",
                ep.name,
                ep.stage
            );
        }
    }
}

#[test]
fn floor_fast_sliding_window_max_matches_42_cell_chebyshev_reference() {
    for (w, h) in [(9u32, 7u32), (85, 85), (108, 94)] {
        let (wu, hu) = (w as usize, h as usize);
        let floor: Vec<[f32; 4]> = (0..wu * hu)
            .map(|i| {
                let (c, r) = (i % wu, i / wu);
                let in_lake = c >= 8 && c + 8 < wu && r >= 6 && r + 6 < hu;
                if in_lake {
                    [-1.5, 0.0, 1.0, 1.0]
                } else {
                    let hill = ((c as f32 * 0.23).sin() + (r as f32 * 0.31).cos()) * 1.75 + 0.5;
                    [hill, hill, 0.0, 0.0]
                }
            })
            .collect();
        let fast = build_floor_fast(w, h, &floor);
        assert_eq!(fast.len(), wu * hu);
        for r in 0..hu {
            for c in 0..wu {
                let idx = r * wu + c;
                let got_r = f16_to_f32_test(fast[idx][0]);
                let got_g = f16_to_f32_test(fast[idx][1]);
                let got_b = f16_to_f32_test(fast[idx][2]);
                assert!((got_r - floor[idx][0]).abs() < 5.0e-3);
                let want_g = if floor[idx][2] > 0.5 {
                    floor[idx][1]
                } else {
                    FLOOR_FAST_NEG_INF
                };
                assert!((got_g - want_g).abs() < 1.0);

                let r0 = r.saturating_sub(FLOOR_FAST_DRY_RADIUS);
                let r1 = (r + FLOOR_FAST_DRY_RADIUS).min(hu - 1);
                let c0 = c.saturating_sub(FLOOR_FAST_DRY_RADIUS);
                let c1 = (c + FLOOR_FAST_DRY_RADIUS).min(wu - 1);
                let mut ref_max = FLOOR_FAST_NEG_INF;
                for rr in r0..=r1 {
                    for cc in c0..=c1 {
                        let inf = floor[rr * wu + cc];
                        let dy = if inf[2] <= 0.5 || inf[0] > inf[1] + 0.01 {
                            inf[0]
                        } else {
                            FLOOR_FAST_NEG_INF
                        };
                        ref_max = ref_max.max(dy);
                    }
                }
                let want_b = f16_to_f32_test(crate::rife46::f32_to_f16(ref_max));
                assert_eq!(
                    got_b.to_bits(),
                    want_b.to_bits(),
                    "mismatch at ({c}, {r}) on {w}x{h}: got {got_b} vs {want_b}"
                );
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_stockham_128_fft_and_ssr_pack_produce_valid_fields() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let settings = crate::water::fft::FftSettings {
        min_wavelength: 0.03,
        max_wavelength: 16.0,
        choppiness: 1.15,
    };
    let mut fft = crate::water::fft::FftWaves::new(&device, settings);
    fft.update(&queue, 1.25, 4.2, 0.85, 0.6);

    let mut cpu_spec = crate::water::fft::Spectrum::new(settings);
    cpu_spec.weigh(4.2, 0.85, 0.6);
    let expected_mss = cpu_spec.mean_square_slope() as f32;

    let side = crate::water::fft::N as u32;
    let row_bytes = (side * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let read_layer = |layer: u32| -> Vec<[f32; 4]> {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("FFT Readback"),
            size: u64::from(row_bytes * side),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: fft.texture(),
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(side),
                },
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(enc.finish()));
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mapped = slice.get_mapped_range().expect("mapped");
        let mut out = Vec::with_capacity((side * side) as usize);
        for y in 0..side as usize {
            let row = &mapped[y * row_bytes as usize..y * row_bytes as usize + side as usize * 8];
            for px in row.as_chunks::<8>().0 {
                let c0 = f16_to_f32_test(u16::from_le_bytes([px[0], px[1]]));
                let c1 = f16_to_f32_test(u16::from_le_bytes([px[2], px[3]]));
                let c2 = f16_to_f32_test(u16::from_le_bytes([px[4], px[5]]));
                let c3 = f16_to_f32_test(u16::from_le_bytes([px[6], px[7]]));
                out.push([c0, c1, c2, c3]);
            }
        }
        drop(mapped);
        staging.unmap();
        out
    };

    let mut total_gpu_mss = 0.0f32;
    let mut crest_j_sum = 0.0f64;
    let mut crest_div_sum = 0.0f64;
    let mut crest_n = 0usize;
    let mut trough_j_sum = 0.0f64;
    let mut trough_div_sum = 0.0f64;
    let mut trough_n = 0usize;
    for c in 0..crate::water::fft::CASCADES as u32 {
        let waves = read_layer(c);
        let choppy = read_layer(c + crate::water::fft::CASCADES as u32);
        let mss_c: f32 = waves.iter().map(|v| v[2]).sum::<f32>() / (waves.len() as f32);
        total_gpu_mss += mss_c;
        let mean_j: f32 = choppy.iter().map(|v| v[2]).sum::<f32>() / (choppy.len() as f32);
        let mean_div: f32 = choppy.iter().map(|v| v[3]).sum::<f32>() / (choppy.len() as f32);
        let max_abs_div: f32 = choppy.iter().map(|v| v[3].abs()).fold(0.0f32, f32::max);
        assert!(
            (mean_j - 1.0).abs() < 0.05,
            "cascade {c} mean Jacobian {mean_j} should be near 1.0"
        );
        assert!(
            max_abs_div > 0.01 && mean_div.abs() < 0.25,
            "cascade {c} slope divergence must be non-zero (max={max_abs_div}) and zero-mean (mean={mean_div})"
        );
        for (w, ch) in waves.iter().zip(&choppy) {
            assert!(w[0].is_finite() && w[3].is_finite() && ch[2].is_finite() && ch[3].is_finite());
            if c == 1 {
                if w[3] > 0.015 {
                    crest_j_sum += f64::from(ch[2]);
                    crest_div_sum += f64::from(ch[3]);
                    crest_n += 1;
                } else if w[3] < -0.015 {
                    trough_j_sum += f64::from(ch[2]);
                    trough_div_sum += f64::from(ch[3]);
                    trough_n += 1;
                }
            }
        }
    }
    assert!(
        total_gpu_mss > expected_mss * 0.45 && total_gpu_mss < expected_mss * 1.65,
        "GPU Stockham MSS {total_gpu_mss:.4} out of range for expected {expected_mss:.4}"
    );
    if crest_n > 10 && trough_n > 10 {
        let crest_j = crest_j_sum / (crest_n as f64);
        let trough_j = trough_j_sum / (trough_n as f64);
        let crest_div = crest_div_sum / (crest_n as f64);
        let trough_div = trough_div_sum / (trough_n as f64);
        assert!(
            crest_j < 1.0 && trough_j > 1.0 && crest_j < trough_j,
            "crests must pinch (J={crest_j:.3}) while troughs broaden (J={trough_j:.3})"
        );
        assert!(
            crest_div < 0.0 && trough_div > 0.0,
            "crests must converge caustics (div={crest_div:.3}) while troughs diverge (div={trough_div:.3})"
        );
    }

    let mut ssr = WaterSsr::new(&device, &queue);
    let _ = ssr.ensure_target(&device, (4, 4), true);
    let src_color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SSR Test Color"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut rgba = [0u8; 4 * 4 * 4];
    for y in 0..2 {
        for x in 0..4 {
            let o = (y * 4 + x) * 4;
            rgba[o..o + 4].copy_from_slice(&[200, 150, 100, 255]);
        }
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &src_color,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(16),
            rows_per_image: Some(4),
        },
        wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
    );
    let src_depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SSR Test Depth"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = src_depth.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let _p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Clear Depth 0.45"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.45),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    ssr.capture(
        Some(&device),
        Some(&queue),
        &mut enc,
        Some(&src_color),
        &depth_view,
        true,
    );
    let half_tex = ssr.half_texture().expect("half tex");
    let ssr_row = 256u32;
    let ssr_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("SSR Readback"),
        size: u64::from(ssr_row * 2),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: half_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &ssr_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ssr_row),
                rows_per_image: Some(2),
            },
        },
        wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(enc.finish()));
    let slice = ssr_buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mapped = slice.get_mapped_range().expect("mapped");
    let dry_a = f16_to_f32_test(u16::from_le_bytes([mapped[6], mapped[7]]));
    let dry_r = f16_to_f32_test(u16::from_le_bytes([mapped[0], mapped[1]]));
    let wet_a = f16_to_f32_test(u16::from_le_bytes([
        mapped[ssr_row as usize + 6],
        mapped[ssr_row as usize + 7],
    ]));
    assert!(!ssr.used_direct_source());
    assert!((dry_a - 0.55).abs() < 0.01, "dry inv_depth={dry_a}");
    assert!(dry_r > 0.4, "dry linear r={dry_r}");
    assert_eq!(wet_a, -1.0, "underwater pixels must be flagged -1.0");
    drop(mapped);
    ssr_buf.unmap();

    let direct_color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SSR Direct Texture"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &direct_color,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(16),
            rows_per_image: Some(4),
        },
        wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
    );
    let mut enc_direct = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    ssr.capture(
        Some(&device),
        Some(&queue),
        &mut enc_direct,
        Some(&direct_color),
        &depth_view,
        true,
    );
    assert!(
        ssr.used_direct_source(),
        "TEXTURE_BINDING color source must bind directly without color_copy"
    );
    assert!(ssr.refl_half_texture().is_some());
    queue.submit(std::iter::once(enc_direct.finish()));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn half_res_reflection_trace_and_deferred_fft_execute_without_attachment_hazards() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    if is_windows_arm64_warp(&adapter) {
        return;
    }
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let (cw, ch) = (24u16, 24u16);
    let mut mesh = synthetic_mesh(cw, ch, |c, r| {
        if (4..20).contains(&c) && (4..20).contains(&r) {
            -512
        } else {
            2048
        }
    });
    for r in 4..20usize {
        for c in 4..20usize {
            let cell = &mut mesh.cells[r * usize::from(cw) + c];
            cell.flags = 0x1900;
            cell.media_height = 0;
        }
    }

    let size = (64u32, 64u32);
    let config = crate::pipeline::RenderPipelineConfig {
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        width: size.0,
        height: size.1,
    };
    let terrain = TerrainRenderer::new(&device, &queue, &config);
    let camera = crate::camera::Camera {
        target: [0.0, 0.0, 0.0],
        distance: 9.0,
        pitch: 0.45,
        ..Default::default()
    };
    let scene_u =
        crate::uniforms::SceneUniforms::from_camera(&camera, 1.0).with_viewport(size.0, size.1);
    terrain.update_uniforms(&queue, &scene_u);

    let billboards = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let surface = MediaSurface {
        mesh_flags: 0,
        wobble: MediaWobble::default(),
    };
    let terrain_mesh =
        crate::mesh::TerrainMesh::from_mesh_tag(&device, &mesh, 1.0, Some(surface), None);
    let settings = WaterSettings::default();
    let mut water = WaterShading::new(
        &device,
        &queue,
        &terrain,
        &mesh,
        1.0,
        surface,
        &settings,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards,
    );
    water.update_terrain(&device, &queue, &mesh, &terrain_mesh);
    water.ensure_reflection_layer(&device, size);
    water.set_wind(&queue, 0.0, Some([6 * 65536, 0, 0]));
    water.set_wind(&queue, 0.1, Some([6 * 65536, 0, 0]));

    let scene_color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Refl Test Scene Color"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let scene_color_view = scene_color.create_view(&Default::default());
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Refl Test Depth"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&Default::default());
    let under_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Refl Test Under Color"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let under_view = under_tex.create_view(&Default::default());

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Refl Test Scene Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &scene_color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        water.render_bed(&mut pass, &terrain, &terrain_mesh, None);
        water.render_dry(&mut pass, &terrain, &terrain_mesh, None);
    }
    water.capture_ssr_scene(
        Some(&device),
        Some(&queue),
        &mut encoder,
        Some(&scene_color),
        &depth_view,
    );
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Refl Test Under Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &under_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        water.render_under(&mut pass, &terrain, &terrain_mesh, None);
    }

    queue.submit([encoder.finish()]);

    let refl_tex = water.ssr.refl_half_texture().expect("refl half tex");
    let row_bytes = 256u32;
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Refl Half Readback"),
        size: u64::from(row_bytes * 32),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut read_encoder = device.create_command_encoder(&Default::default());
    read_encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: refl_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &read_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: Some(32),
            },
        },
        wgpu::Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([read_encoder.finish()]);

    let slice = read_buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mapped = slice.get_mapped_range().expect("mapped");
    let mut max_alpha = 0.0f32;
    for y in 0..32usize {
        let row = &mapped[y * row_bytes as usize..y * row_bytes as usize + 32 * 8];
        for px in row.as_chunks::<8>().0 {
            let a = f16_to_f32_test(u16::from_le_bytes([px[6], px[7]]));
            assert!(a.is_finite());
            max_alpha = max_alpha.max(a);
        }
    }
    drop(mapped);
    read_buf.unmap();
    let info = adapter.get_info();
    let adapter_name = &info.name;
    // Windows software rasterizers and Apple's paravirtual GPU run the pass cleanly but trace no hits.
    let software_or_virtual = (cfg!(target_os = "windows")
        && info.device_type == wgpu::DeviceType::Cpu)
        || info.name.contains("Paravirtual");
    assert!(
        software_or_virtual || max_alpha > 0.05,
        "half-res reflection trace must hit the raised shoreline bank on {adapter_name}: max_alpha={max_alpha}"
    );
}

#[test]
fn shelter_texels_preserves_coverage_and_flow_channels() {
    let (w, h) = (12u32, 8u32);
    let info: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let r = i / w;
            if (2..=5).contains(&r) {
                [-1.0, 0.0, 1.0, 1.0]
            } else {
                [1.0, 1.0, 0.0, 0.0]
            }
        })
        .collect();
    let mut mesh = synthetic_mesh(w as u16 - 1, h as u16 - 1, |_, r| {
        if (2..=5).contains(&r) { -512 } else { 512 }
    });
    for r in 2..=5usize {
        for c in 0..(w as usize - 1) {
            mesh.cells[r * (w as usize - 1) + c].flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
        }
    }
    let cov = coverage(&info, (w as usize, h as usize), &mesh);
    let flow = flow_field(&info, (w as usize, h as usize), &mesh);
    let gba: Vec<[u8; 3]> = cov
        .iter()
        .zip(&flow)
        .map(|(&g, &[b, a])| [g, b, a])
        .collect();
    let map = ShelterMap::new(&info, (w, h), 1.589);
    let texels = shelter_texels(&map, &gba, (1, 0.4, 0.8));
    for (i, px) in texels.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(px[1], gba[i][0]);
        assert_eq!(px[2], gba[i][1]);
        assert_eq!(px[3], gba[i][2]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ripple_field_rgba16_velocity_dipole_wake_and_churn_decay() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let (cw, ch) = (16u16, 16u16);
    let mut mesh = synthetic_mesh(cw, ch, |c, r| {
        if (2..=13).contains(&c) && (2..=13).contains(&r) {
            -512
        } else {
            512
        }
    });
    for r in 2..=13usize {
        for c in 2..=13usize {
            let cell = &mut mesh.cells[r * usize::from(cw) + c];
            cell.flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
            cell.media_height = 0;
        }
    }
    let (w, h, info) = grid_info(&mesh, 0);
    let floor_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Ripple Test Floor"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &floor_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(&info),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 16),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    let floor_view = floor_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let grid = [f32::from(cw) * 0.5, f32::from(ch) * 0.5, 1.0];
    let mut field = crate::water::ripples::RippleField::new(
        &device,
        &queue,
        &floor_view,
        (w, h),
        &info,
        grid,
        1.589,
        1.0,
        0.8,
    )
    .expect("ripple field");

    let read_state = |field: &crate::water::ripples::RippleField| -> (u32, u32, Vec<[f32; 4]>) {
        let tex = field.current_texture();
        let (tw, th) = (tex.width(), tex.height());
        let row_bytes = (tw * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Ripple Readback"),
            size: u64::from(row_bytes * th),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(th),
                },
            },
            wgpu::Extent3d {
                width: tw,
                height: th,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(enc.finish()));
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mapped = slice.get_mapped_range().expect("mapped");
        let mut out = Vec::with_capacity((tw * th) as usize);
        for y in 0..th as usize {
            let row = &mapped[y * row_bytes as usize..y * row_bytes as usize + tw as usize * 8];
            for px in row.as_chunks::<8>().0 {
                out.push([
                    f16_to_f32_test(u16::from_le_bytes([px[0], px[1]])),
                    f16_to_f32_test(u16::from_le_bytes([px[2], px[3]])),
                    f16_to_f32_test(u16::from_le_bytes([px[4], px[5]])),
                    f16_to_f32_test(u16::from_le_bytes([px[6], px[7]])),
                ]);
            }
        }
        drop(mapped);
        staging.unmap();
        (tw, th, out)
    };

    // Unit at map center (x=0, z=0 -> c=8, r=8) moving toward +x (bow at x>0 -> c<8, stern at x<0 -> c>8).
    let dist = crate::water::ripples::Disturbance {
        position: [0.0, 0.0, 0.0],
        velocity: [0.25, 0.0],
        amount: 0.20,
        radius: 0.80,
        churn: 0.90,
    };
    let dt = 1.0 / crate::water::ripples::STEP_HZ;
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    field.step(&queue, &mut enc, dt + 1.0e-4, &[dist]);
    queue.submit(std::iter::once(enc.finish()));

    let (tw, _th, step1) = read_state(&field);
    let [c0, r0, tpc] = field.region();
    let sample_at_cr = |state: &[[f32; 4]], c: f32, r: f32| -> [f32; 4] {
        let px = ((c - c0) * tpc).floor() as usize;
        let py = ((r - r0) * tpc).floor() as usize;
        state[py * tw as usize + px]
    };
    let bow = sample_at_cr(&step1, 7.6, 8.0);
    let stern = sample_at_cr(&step1, 8.4, 8.0);
    let dry_corner = step1[0];
    assert!(
        bow[0] > 0.01 && stern[0] < -0.01,
        "velocity dipole must raise bow crest ({bow:?}) and depress stern trough ({stern:?})"
    );
    assert!(
        stern[2] > bow[2] && stern[2] > 0.1,
        "churn (.b) must deposit strongly behind the moving unit: bow={bow:?}, stern={stern:?}"
    );
    assert_eq!(
        dry_corner,
        [0.0, 0.0, 0.0, 0.0],
        "dry texels must stay zero"
    );

    let peak_churn_1 = step1.iter().map(|v| v[2]).fold(0.0f32, f32::max);
    for _ in 0..8 {
        let mut enc2 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        field.step(&queue, &mut enc2, 4.0 * dt, &[]);
        queue.submit(std::iter::once(enc2.finish()));
    }
    let (_, _, later) = read_state(&field);
    let peak_churn_later = later.iter().map(|v| v[2]).fold(0.0f32, f32::max);
    assert!(
        peak_churn_later > 0.01 && peak_churn_later < peak_churn_1,
        "churn must persist and decay smoothly over time: {peak_churn_1} -> {peak_churn_later}"
    );
}

#[test]
fn gerstner_swell_frequency_is_depth_invariant_and_crest_sss_has_no_plateau() {
    let module = naga::front::wgsl::parse_str(WaterShading::SHADER_SRC)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(WaterShading::SHADER_SRC)));
    let (_, gerstner_fn) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("add_gerstner_component"))
        .expect("add_gerstner_component in water.wgsl");
    assert_eq!(gerstner_fn.arguments.len(), 8);
    assert!(
        !gerstner_fn
            .arguments
            .iter()
            .any(|a| a.name.as_deref().is_some_and(|n| n.contains("depth"))),
        "add_gerstner_component must not accept local depth"
    );
    assert!(
        !gerstner_fn.expressions.iter().any(|(_, expr)| matches!(
            expr,
            naga::Expression::Math {
                fun: naga::MathFunction::Tanh,
                ..
            }
        )),
        "add_gerstner_component must use spatially constant deep-water omega without tanh(k * depth)"
    );
    assert!(
        gerstner_fn.expressions.iter().any(|(_, expr)| matches!(
            expr,
            naga::Expression::Math {
                fun: naga::MathFunction::Fract,
                ..
            }
        )),
        "add_gerstner_component must wrap temporal phase with fract"
    );

    let surface_src = include_str!("../../shaders/water_surface.wgsl");
    assert!(
        surface_src.contains("clamp(sample.wave_height, -0.06, 0.06) * per_cell * 4.5"),
        "surf_phase must clamp wave_height phase modulation"
    );
    assert!(
        surface_src.contains("min(abs(sample.wave_height), 0.08) * per_cell"),
        "rock_collar wave_hit must clamp wave_height"
    );
    assert!(
        surface_src.contains("let crest_top = 0.045 + 0.85 * max(water.swell_wave.x, 0.0);"),
        "whitecap crest_top must scale with swell_wave.x"
    );

    let smoothstep = |e0: f32, e1: f32, x: f32| -> f32 {
        let u = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    };
    let eval_swell_mirror = |pos_m: [f32; 2], depth_m: f32, t: f32| -> ([f32; 3], [f32; 2], f32) {
        let tau = std::f32::consts::TAU;
        let g = 9.81_f32;
        let swell_h = 0.16_f32;
        let l0 = 11.5_f32;
        let steepness = 0.45_f32;
        let theta = 32.0_f32.to_radians();
        let depth_env = smoothstep(0.04, 0.55, depth_m);
        let amp_m = swell_h * depth_env;
        let mut dy_m = 0.0_f32;
        let mut dxz_m = [0.0_f32; 2];
        let mut slope_num = [0.0_f32; 2];
        let mut jac_h = 1.0_f32;
        for (wavelength_m, ang, weight) in [
            (l0, theta, 0.55_f32),
            (l0 * 0.63, theta + 0.34, 0.30),
            (l0 * 0.41, theta - 0.42, 0.22),
        ] {
            let d = [ang.cos(), ang.sin()];
            let k = tau / wavelength_m;
            let omega = (g * k).sqrt();
            let a = amp_m * weight;
            let q_h = (steepness * a).min(0.26 / k);
            let phase_t = (t * (omega / tau)).fract() * tau;
            let phi = k * (d[0] * pos_m[0] + d[1] * pos_m[1]) - phase_t;
            let (s, c) = phi.sin_cos();
            dy_m += a * s;
            dxz_m[0] += d[0] * (q_h * c);
            dxz_m[1] += d[1] * (q_h * c);
            slope_num[0] += d[0] * (k * a * c);
            slope_num[1] += d[1] * (k * a * c);
            jac_h -= k * q_h * s;
        }
        let denom = jac_h.max(0.35);
        (
            [dxz_m[0], dy_m, dxz_m[1]],
            [slope_num[0] / denom, slope_num[1] / denom],
            depth_env,
        )
    };

    for t in [0.0_f32, 60.0, 120.0, 1800.0, 86_400.0] {
        for pos_m in [[14.3_f32, -8.7], [42.1, 19.6], [-23.5, 31.2]] {
            let (ref_disp, ref_slope, _) = eval_swell_mirror(pos_m, 0.65, t);
            for depth_m in [0.95_f32, 1.80, 3.40, 6.00] {
                let (disp, slope, _) = eval_swell_mirror(pos_m, depth_m, t);
                assert_eq!(
                    disp, ref_disp,
                    "open-water swell displacement must not vary across bathymetry at t={t}"
                );
                assert_eq!(
                    slope, ref_slope,
                    "open-water swell slope must not vary across bathymetry at t={t}"
                );
            }
            for shoal_depth_m in [0.18_f32, 0.36] {
                let (disp, _, env) = eval_swell_mirror(pos_m, shoal_depth_m, t);
                assert!(
                    (disp[1] / env - ref_disp[1]).abs() < 1.0e-6,
                    "shoaling envelope must scale amplitude without shifting phase at t={t}"
                );
            }
        }
    }

    let crest_curve = |wave_height: f32, swell_x: f32| -> f32 {
        let crest_ref = 0.055 + 1.35 * swell_x.max(0.0);
        let h_norm = (wave_height / crest_ref).clamp(0.0, 1.35);
        h_norm * h_norm * smoothstep(0.08, 1.05, h_norm)
    };
    let c045 = crest_curve(0.045, 0.16);
    let c090 = crest_curve(0.090, 0.16);
    let c160 = crest_curve(0.160, 0.16);
    let c240 = crest_curve(0.240, 0.16);
    assert!(c045 < 0.01, "4.5 cm must not saturate 16 cm swell: {c045}");
    assert!(
        c045 < c090 && c090 < c160 && c160 < c240,
        "crest SSS curve must increase smoothly without a step plateau: {c045} {c090} {c160} {c240}"
    );

    let phase_curve = |v: [f32; 3], n: [f32; 3], light_dir: [f32; 3]| -> f32 {
        let v_dot_neg_l = -(v[0] * light_dir[0] + v[1] * light_dir[1] + v[2] * light_dir[2]);
        let n_dot_v = (n[0] * v[0] + n[1] * v[1] + n[2] * v[2]).clamp(0.0, 1.0);
        let back_cos = (v_dot_neg_l + 0.18).clamp(0.0, 1.0);
        let grazing = (1.0 - n_dot_v).powi(2);
        let slope_thin = smoothstep(0.015, 0.18, 1.0 - n[1].clamp(0.0, 1.0));
        (back_cos * back_cos) * (0.18 * grazing + 0.82 * slope_thin)
    };
    let sun_dir = normalized([0.6, 0.5, -0.6245]);
    let v_with_sun = normalized([0.6, 0.4, -0.6928]);
    let v_against_sun = normalized([-0.6, 0.35, 0.7194]);
    let n_sloped = normalized([0.28, 0.92, -0.275]);
    assert_eq!(
        phase_curve(v_with_sun, n_sloped, sun_dir),
        0.0,
        "front-lit waves must have zero backlit SSS glow"
    );
    assert_eq!(
        phase_curve([0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0]),
        0.0,
        "flat overhead water must have zero constant SSS floor"
    );
    assert!(
        phase_curve(v_against_sun, n_sloped, sun_dir) > 0.15,
        "genuinely backlit sloped wave crests must transmit subsurface light"
    );
}

#[test]
fn ripple_direction_slew_limits_reversals_and_swell_omits_gust_pumping() {
    let water_src = include_str!("../../shaders/water.wgsl");
    assert!(
        !water_src.contains("wind_scale"),
        "eval_gerstner_swell must not scale swell amplitude by transient gust speed"
    );

    let ang_diff = |a: f64, b: f64| -> f64 {
        (a - b + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
    };

    let mut state = None;
    let d0 = step_ripple_direction(&mut state, 0.0, std::f64::consts::PI);
    assert!((ang_diff(d0, std::f64::consts::PI)).abs() < 1.0e-12);

    let d1 = step_ripple_direction(&mut state, 0.1, 0.0);
    let step_180 = ang_diff(d1, d0).abs();
    assert!(
        step_180 <= 0.14 * 0.1 + 1.0e-12 && step_180 > 0.01,
        "180 deg reversal over 0.1 s must be slew-limited to <= 0.014 rad, got {step_180}"
    );

    let mut prev_err = ang_diff(0.0, d1).abs();
    let mut t = 0.1;
    for _ in 0..600 {
        t += 0.1;
        let d = step_ripple_direction(&mut state, t, 0.0);
        let err = ang_diff(0.0, d).abs();
        assert!(
            err <= prev_err + 1.0e-12,
            "sustained wind relaxation must converge monotonically: {err} > {prev_err}"
        );
        prev_err = err;
    }
    assert!(
        prev_err < 0.03,
        "sustained wind must converge near target direction, remaining err={prev_err}"
    );

    let mut wrap_state = Some((1.0, 3.10));
    let wrapped = step_ripple_direction(&mut wrap_state, 1.5, -3.10);
    let wrap_delta = ang_diff(wrapped, 3.10);
    assert!(
        wrap_delta > 0.0 && wrap_delta <= 0.14 * 0.5 + 1.0e-12,
        "must turn across +/-PI branch cut along shortest positive arc, got delta={wrap_delta}"
    );

    let snapped_same_t = step_ripple_direction(&mut state, t, 1.25);
    assert!((ang_diff(snapped_same_t, 1.25)).abs() < 1.0e-12);

    let snapped_jump = step_ripple_direction(&mut state, t + 5.1, -1.75);
    assert!((ang_diff(snapped_jump, -1.75)).abs() < 1.0e-12);

    let snapped_seek = step_ripple_direction(&mut state, t + 2.0, 0.5);
    assert!((ang_diff(snapped_seek, 0.5)).abs() < 1.0e-12);
}

#[test]
fn split_water_stage_shaders_validate_wgsl_webgl2_and_stay_minimal() {
    use naga::back::glsl;

    let stages: &[(&str, &str, usize, usize)] = &[
        ("vs_bed", pipelines::VS_BED_SHADER_SRC, 10, 200),
        ("vs_surface", pipelines::VS_SURFACE_SHADER_SRC, 20, 450),
        ("fs_simple", pipelines::FS_SIMPLE_SHADER_SRC, 5, 70),
        ("fs_bed_media", pipelines::FS_BED_MEDIA_SHADER_SRC, 42, 1200),
        (
            "fs_bed_under",
            pipelines::FS_BED_UNDER_SHADER_SRC,
            105,
            2550,
        ),
        ("fs_surface", pipelines::FS_SURFACE_SHADER_SRC, 85, 2200),
        ("fs_wet", pipelines::FS_WET_SHADER_SRC, 65, 1350),
        ("fs_refl_half", pipelines::FS_REFL_HALF_SHADER_SRC, 45, 1100),
        (
            "fs_non_physical",
            pipelines::FS_NON_PHYSICAL_SHADER_SRC,
            108,
            2750,
        ),
        (
            "vs_low_surface",
            pipelines::VS_LOW_SURFACE_SHADER_SRC,
            10,
            180,
        ),
        (
            "fs_low_surface",
            pipelines::FS_LOW_SURFACE_SHADER_SRC,
            22,
            420,
        ),
        (
            "fs_low_bed_under",
            pipelines::FS_LOW_BED_UNDER_SHADER_SRC,
            65,
            1650,
        ),
    ];

    for &(name, src, max_fns, max_lines) in stages {
        let lines = src.lines().count();
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        assert!(
            lines <= max_lines,
            "{name} grew to {lines} lines (limit {max_lines})"
        );
        assert!(
            module.functions.len() <= max_fns,
            "{name} has {} helper functions (limit {max_fns})",
            module.functions.len()
        );
        assert!(
            !module.entry_points.is_empty(),
            "{name} must declare at least one entry point"
        );
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name} validate: {e:?}"));
        let (proc_mod, proc_info) = naga::back::pipeline_constants::process_overrides(
            &module,
            &info,
            None,
            &naga::back::PipelineConstants::default(),
        )
        .unwrap_or_else(|e| panic!("{name} overrides: {e:?}"));
        let options = glsl::Options {
            version: glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            ..Default::default()
        };
        for ep in &proc_mod.entry_points {
            let pipeline = glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            };
            let mut out = String::new();
            glsl::Writer::new(
                &mut out,
                &proc_mod,
                &proc_info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .and_then(|mut w| w.write().map(|_| ()))
            .unwrap_or_else(|e| panic!("{name} {} glsl: {e:?}", ep.name));
            assert!(out.starts_with("#version 300 es"), "{name} {}", ep.name);
        }
    }

    let refl_mod = naga::front::wgsl::parse_str(pipelines::FS_REFL_HALF_SHADER_SRC).unwrap();
    for forbidden in [
        "sun_shadow_visibility",
        "sun_shadow_visibility_biased",
        "point_light_shadow_visibility",
        "eval_terrain_lighting",
        "catmull_rom",
    ] {
        assert!(
            !refl_mod
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some(forbidden)),
            "fs_refl_half must not include {forbidden}"
        );
    }

    let surf_mod = naga::front::wgsl::parse_str(pipelines::FS_SURFACE_SHADER_SRC).unwrap();
    for forbidden in [
        "eval_terrain_lighting",
        "catmull_rom",
        "prepare_water_column_surface",
        "caustic_multiplier",
    ] {
        assert!(
            !surf_mod
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some(forbidden)),
            "fs_surface must not include {forbidden}"
        );
    }

    let surface_file = include_str!("../../shaders/water_surface.wgsl");
    assert_eq!(
        surface_file
            .matches("point_light_shadow_visibility(")
            .count(),
        1,
        "water_surface.wgsl must evaluate point_light_shadow_visibility in a single unified loop"
    );
    assert_eq!(
        surface_file.matches("eval_gerstner_swell(").count(),
        0,
        "water_surface.wgsl must reuse unshoaled swell dy instead of re-evaluating full Gerstner swell"
    );

    let wet_file = include_str!("../../shaders/water_wet.wgsl");
    assert_eq!(
        wet_file.matches("water_sun_visibility(").count(),
        1,
        "fs_wet must evaluate directional sun shadow visibility once"
    );

    let low_surf_mod = naga::front::wgsl::parse_str(pipelines::FS_LOW_SURFACE_SHADER_SRC).unwrap();
    for forbidden in [
        "sun_shadow_visibility",
        "sun_shadow_visibility_biased",
        "point_light_shadow_visibility",
        "eval_terrain_lighting",
        "catmull_rom",
        "eval_gerstner_swell",
    ] {
        assert!(
            !low_surf_mod
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some(forbidden)),
            "fs_low_surface must not include {forbidden}"
        );
    }
    let low_surface_file = include_str!("../../shaders/water_low_surface.wgsl");
    assert_eq!(
        low_surface_file.matches("textureSample").count()
            + low_surface_file.matches("textureLoad").count(),
        2,
        "water_low_surface.wgsl must perform exactly 2 texture fetches (t_smooth_floor + t_fetch)"
    );
    assert!(
        !low_surface_file.contains("grid_info("),
        "water_low_surface.wgsl must not perform Rgba32Float grid_info loads"
    );
    let low_bed_file = include_str!("../../shaders/water_low_bed.wgsl");
    assert_eq!(
        low_bed_file.matches("eval_terrain_lighting(").count(),
        1,
        "water_low_bed.wgsl must evaluate terrain lighting once"
    );
    assert!(
        !low_bed_file.contains("normalize(cross("),
        "water_low_bed.wgsl must use guarded terrain_surface_normal"
    );
    for forbidden in [
        "t_submerged",
        "blurred_bed",
        "refraction_shift",
        "caustic_multiplier",
    ] {
        assert!(
            !low_bed_file.contains(forbidden),
            "water_low_bed.wgsl must omit {forbidden}"
        );
    }

    let full_scene =
        naga::front::wgsl::parse_str(include_str!("../../shaders/scene_uniforms.wgsl")).unwrap();
    let slim_scene = naga::front::wgsl::parse_str(concat!(
        include_str!("../../shaders/water_header_scene.wgsl"),
        include_str!("../../shaders/water_header_sun.wgsl"),
    ))
    .unwrap();
    for struct_name in ["SceneUniforms", "SunShadowUniforms"] {
        let (_, full_ty) = full_scene
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some(struct_name))
            .unwrap();
        let (_, slim_ty) = slim_scene
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some(struct_name))
            .unwrap();
        let (
            naga::TypeInner::Struct {
                members: full_m,
                span: full_span,
            },
            naga::TypeInner::Struct {
                members: slim_m,
                span: slim_span,
            },
        ) = (&full_ty.inner, &slim_ty.inner)
        else {
            panic!("{struct_name} must be a struct");
        };
        assert_eq!(full_span, slim_span, "{struct_name} span mismatch");
        assert_eq!(full_m.len(), slim_m.len(), "{struct_name} member count");
        for (a, b) in full_m.iter().zip(slim_m.iter()) {
            assert_eq!(a.name, b.name, "{struct_name} member name");
            assert_eq!(a.offset, b.offset, "{struct_name} member offset");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn shared_water_pipelines_reuses_compiled_instances_and_skips_inactive_variants() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    if is_windows_arm64_warp(&adapter) {
        return;
    }
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let shared = SharedWaterPipelines::new(&device);
    assert!(!shared.is_fft_compiled());
    assert!(!shared.is_ssr_compiled());
    assert!(!shared.is_ripple_compiled());

    let mut mesh = synthetic_mesh(8, 8, |_, _| -512);
    mesh.cells[8 + 2].flags = 0x1900;
    mesh.cells[8 + 2].media_height = 0;

    let config = crate::pipeline::RenderPipelineConfig {
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        width: 64,
        height: 64,
    };
    let terrain_a = TerrainRenderer::new(&device, &queue, &config);
    let billboards_a = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let surface = MediaSurface {
        mesh_flags: 0,
        wobble: MediaWobble::default(),
    };
    let settings_no_ssr = WaterSettings {
        physical: true,
        ssr: false,
        ripples: false,
        wind_ripples: true,
        wet_sand: false,
        ..Default::default()
    };
    let water_a = WaterShading::new_with_shared(
        &device,
        &queue,
        &terrain_a,
        &mesh,
        1.0,
        surface,
        &settings_no_ssr,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards_a,
        Some(&shared),
    );
    water_a.prewarm(false, false);

    assert!(shared.is_fft_compiled());
    assert!(!shared.is_ripple_compiled());
    assert!(!shared.is_ssr_compiled());
    assert!(!water_a.pipelines.is_refl_half_compiled());
    assert!(!water_a.pipelines.is_non_physical_compiled());
    assert!(!water_a.pipelines.is_detail_compiled());
    assert!(water_a.pipelines.is_wet_compiled());
    let c4_a = water_a.category4.as_ref().expect("physical category4");
    assert!(c4_a.is_hard_reflection_compiled());
    assert!(!c4_a.is_soft_reflection_compiled());

    let terrain_b = TerrainRenderer::new(&device, &queue, &config);
    let billboards_b = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let settings_with_ssr = WaterSettings {
        ssr: true,
        ..settings_no_ssr
    };
    let water_b = WaterShading::new_with_shared(
        &device,
        &queue,
        &terrain_b,
        &mesh,
        1.0,
        surface,
        &settings_with_ssr,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards_b,
        Some(&shared),
    );
    water_b.prewarm(false, false);

    assert!(std::sync::Arc::ptr_eq(
        &water_a.pipelines,
        &water_b.pipelines
    ));
    assert!(std::ptr::eq(
        water_a.pipelines.surface(),
        water_b.pipelines.surface()
    ));
    assert!(std::ptr::eq(
        water_a.pipelines.bed_under(),
        water_b.pipelines.bed_under()
    ));
    let c4_b = water_b.category4.as_ref().expect("physical category4");
    assert!(std::sync::Arc::ptr_eq(c4_a, c4_b));
    assert!(std::ptr::eq(c4_a.submerged(), c4_b.submerged()));
    assert!(water_b.pipelines.is_refl_half_compiled());
    assert!(shared.is_ssr_compiled());
    assert!(!water_b.pipelines.is_non_physical_compiled());
    assert!(!water_b.pipelines.is_detail_compiled());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn low_quality_water_skips_heavy_shaders_pipelines_offscreen_targets_and_subdivision() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    if is_windows_arm64_warp(&adapter) {
        return;
    }
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let shared = SharedWaterPipelines::new(&device);
    let mut mesh = synthetic_mesh(8, 8, |_, _| -512);
    mesh.cells[8 + 2].flags = 0x1900;
    mesh.cells[8 + 2].media_height = 0;

    let config = crate::pipeline::RenderPipelineConfig {
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        width: 64,
        height: 64,
    };
    let terrain = TerrainRenderer::new(&device, &queue, &config);
    let billboards = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let surface = MediaSurface {
        mesh_flags: 0,
        wobble: MediaWobble::default(),
    };
    let terrain_mesh = TerrainMesh::from_mesh_tag(&device, &mesh, 1.0, Some(surface), None);
    let mut settings = WaterSettings::default();
    settings.apply_low_quality();

    let mut water = WaterShading::new_with_shared(
        &device,
        &queue,
        &terrain,
        &mesh,
        1.0,
        surface,
        &settings,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards,
        Some(&shared),
    );
    water.update_terrain(&device, &queue, &mesh, &terrain_mesh);
    water.ensure_reflection_layer(&device, (320, 240));
    water.set_wind(&queue, 2.25, Some([9 * 65536, 0, 0]));
    water.prewarm(false, true);

    assert!(water.is_low_quality());
    assert!(water.is_physical());
    assert!(!water.uses_offscreen_layers());
    assert!(water.reflection_layer().is_none());
    assert!(water.submerged_layer().is_none());
    assert!(water.category4.is_none());
    assert!(water.ripples.is_none());
    assert!(water.fft.is_none());
    assert!(water.shelter.is_none());
    assert!(water.surface_mesh.is_none());
    assert!((water.uniforms.fft[3] - 1.0).abs() < 1e-6);
    assert!(water.wind.is_some());
    assert!((water.uniforms.glint[3] - 2.25).abs() < 1e-5);
    assert!(water.uniforms.falloff[3] > 0.0);
    assert_eq!(
        (
            water.floor_fast_texture.width(),
            water.floor_fast_texture.height()
        ),
        (1, 1)
    );

    let color_srgb = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Low Water Test Color"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
    });
    let srgb_view = color_srgb.create_view(&wgpu::TextureViewDescriptor::default());
    let disp_view = color_srgb.create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8Unorm),
        ..Default::default()
    });
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Low Water Test Depth"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Low Scene"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &srgb_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        water.render_bed(&mut pass, &terrain, &terrain_mesh, None);
    }
    water.capture_ssr_scene(
        Some(&device),
        Some(&queue),
        &mut encoder,
        Some(&color_srgb),
        &depth_view,
    );
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Low Under"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &disp_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        water.render_under_with_category4(&mut pass, &terrain, &terrain_mesh, None, false);
        water.render_under_with_category4(&mut pass, &terrain, &terrain_mesh, None, true);
    }
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Low Opaque"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &srgb_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        water.render_dry(&mut pass, &terrain, &terrain_mesh, None);
        water.render_wet(&mut pass, &terrain, &terrain_mesh, None);
        water.render_surface_depth(&mut pass, &terrain, &terrain_mesh, None);
    }
    queue.submit(std::iter::once(encoder.finish()));

    assert!(water.pipelines.is_low_compiled());
    assert!(!shared.is_fft_compiled());
    assert!(!shared.is_ssr_compiled());
    assert!(!shared.is_ripple_compiled());
    assert!(!shared.is_category4_compiled());
    assert!(!water.pipelines.is_refl_half_compiled());
    assert!(!water.pipelines.is_wet_compiled());
    assert!(!water.pipelines.is_high_surface_compiled());
    assert!(!water.pipelines.is_high_bed_under_compiled());
    assert!(!water.pipelines.is_non_physical_compiled());
    assert!(!water.pipelines.is_detail_compiled());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn set_wind_locks_swell_direction_and_slew_limits_ripple_reversals() {
    use std::task::{Context, Poll, Waker};
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
    let instance = wgpu::Instance::default();
    let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        return;
    };
    if is_windows_arm64_warp(&adapter) {
        return;
    }
    let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };

    let mut mesh = synthetic_mesh(8, 8, |_, _| -512);
    mesh.cells[8 + 2].flags = 0x0800;
    mesh.cells[8 + 2].media_height = 0;
    let config = crate::pipeline::RenderPipelineConfig {
        target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        width: 64,
        height: 64,
    };
    let terrain = TerrainRenderer::new(&device, &queue, &config);
    let billboards = crate::billboard::BillboardRenderer::new(&device, &queue, &config);
    let surface = MediaSurface {
        mesh_flags: 0,
        wobble: MediaWobble::default(),
    };
    let settings = WaterSettings {
        wind_ripples: true,
        shelter: false,
        ripples: false,
        ..Default::default()
    };
    let mut water = WaterShading::new(
        &device,
        &queue,
        &terrain,
        &mesh,
        1.0,
        surface,
        &settings,
        wgpu::TextureFormat::Rgba8Unorm,
        &billboards,
    );

    let ang_diff = |a: f64, b: f64| -> f64 {
        (a - b + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
    };

    water.set_wind(&queue, 0.0, None);
    assert!(!water.swell_direction_locked);
    assert!((water.uniforms.swell_wave[3] - 32.0_f32.to_radians()).abs() < 1.0e-5);

    water.set_wind(&queue, 0.0, Some([10 * 65536, 0, 0]));
    assert!(water.swell_direction_locked);
    let locked_theta = water.uniforms.swell_wave[3];
    assert!((locked_theta.abs() - std::f32::consts::PI).abs() < 1.0e-5);
    let (_, dir_t0) = water
        .ripple_dir_state
        .expect("ripple_dir_state initialized");
    assert!((ang_diff(dir_t0, std::f64::consts::PI)).abs() < 1.0e-9);

    water.set_wind(&queue, 0.1, Some([-10 * 65536, 0, 0]));
    assert_eq!(
        water.uniforms.swell_wave[3].to_bits(),
        locked_theta.to_bits()
    );
    let (_, dir_t01) = water
        .ripple_dir_state
        .expect("ripple_dir_state after reversal");
    let first_reversal_step = ang_diff(dir_t01, dir_t0).abs();
    assert!(
        first_reversal_step <= 0.14 * 0.1 + 1.0e-12,
        "180 deg wind reversal in 0.1 s must be slew-limited to <= 0.014 rad, got {first_reversal_step}"
    );

    let k = std::f32::consts::TAU / water.uniforms.swell_wave[1];
    let omega = (9.81_f32 * k).sqrt();
    let far_pos_m = [120.0_f32, 90.0_f32];
    assert!((far_pos_m[0].hypot(far_pos_m[1]) - 150.0).abs() < 1.0e-4);
    let spatial_phase =
        |theta: f32| -> f32 { k * (theta.cos() * far_pos_m[0] + theta.sin() * far_pos_m[1]) };
    let locked_spatial_phase = spatial_phase(locked_theta);

    let mut prev_dir = dir_t01;
    for step in 2..=100 {
        let t = f64::from(step) * 0.1;
        let wind_sample = if step <= 35 {
            Some([-10 * 65536, 0, 0])
        } else if step <= 70 {
            Some([0, 12 * 65536, 0])
        } else {
            Some([-18 * 65536, 0, 0])
        };
        water.set_wind(&queue, t, wind_sample);
        assert_eq!(
            water.uniforms.swell_wave[3].to_bits(),
            locked_theta.to_bits(),
            "swell_wave[3] must remain strictly unchanged at t={t}"
        );
        let cur_spatial = spatial_phase(water.uniforms.swell_wave[3]);
        assert_eq!(
            cur_spatial.to_bits(),
            locked_spatial_phase.to_bits(),
            "zero spatial lever-arm phase shift at |pos_m|=150 m (omega={omega})"
        );
        let (_, cur_dir) = water.ripple_dir_state.expect("ripple_dir_state");
        let turn = ang_diff(cur_dir, prev_dir).abs();
        assert!(
            turn <= 0.14 * 0.1 + 1.0e-12,
            "ripple turn at t={t} exceeded slew limit: {turn}"
        );
        prev_dir = cur_dir;
    }

    for extra in 1..=240 {
        let t = 10.0 + f64::from(extra) * 0.25;
        water.set_wind(&queue, t, Some([-18 * 65536, 0, 0]));
    }
    let (_, converged_dir) = water.ripple_dir_state.expect("converged state");
    assert!(
        ang_diff(converged_dir, 0.0).abs() < 0.05,
        "sustained wind must converge smoothly toward 0.0 rad, got {converged_dir}"
    );
    assert_eq!(
        water.uniforms.swell_wave[3].to_bits(),
        locked_theta.to_bits()
    );

    water.set_wind(&queue, 70.0, Some([0, 10 * 65536, 0]));
    let (_, snap_same_dt) = water.ripple_dir_state.expect("dt == 0 snap");
    assert!((ang_diff(snap_same_dt, std::f64::consts::FRAC_PI_2)).abs() < 1.0e-9);
    assert_eq!(
        water.uniforms.swell_wave[3].to_bits(),
        locked_theta.to_bits()
    );

    water.set_wind(&queue, 76.0, Some([0, -10 * 65536, 0]));
    let (_, snap_reset_dt) = water.ripple_dir_state.expect("dt > 5.0 snap");
    assert!((ang_diff(snap_reset_dt, -std::f64::consts::FRAC_PI_2)).abs() < 1.0e-9);
    assert_eq!(
        water.uniforms.swell_wave[3].to_bits(),
        locked_theta.to_bits()
    );
}

#[test]
fn shore_concentric_smooth_floor_packing_onshore_propagation_and_island_continuity() {
    let (cw, ch) = (32u16, 32u16);
    let mut mesh = synthetic_mesh(cw, ch, |c, r| {
        let dist = ((c as f32 - 16.0).hypot(r as f32 - 16.0)).round() as i16;
        if dist <= 3 { 1024 } else { -1024 }
    });
    for r in 0..usize::from(ch) {
        for c in 0..usize::from(cw) {
            if (c as f32 - 16.0).hypot(r as f32 - 16.0) > 3.2 {
                let cell = &mut mesh.cells[r * usize::from(cw) + c];
                cell.flags = crate::media::CELL_FLAG_MEDIA_VERTEX;
                cell.media_height = 0;
            }
        }
    }
    let (w, h, info) = grid_info(&mesh, 0);
    let catmull = upsample_smooth_floor(w, h, &info);
    let packed = build_smooth_floor_texels(w, h, &info, 1.589);
    let (sw, sh) = smooth_floor_dims(w, h);
    assert_eq!(packed.len(), (sw * sh) as usize);
    for (px, &cat) in packed.iter().zip(&catmull) {
        assert_eq!(px[0], cat, "channel .r must match Catmull-Rom upsample");
    }

    let texel_at = |c: usize, r: usize| -> [f32; 4] {
        let px = packed[(r * 4) * (sw as usize) + (c * 4)];
        px.map(f16_to_f32_test)
    };
    let west = texel_at(10, 16);
    let east = texel_at(22, 16);
    assert!(west[1] > 2.5 && east[1] > 2.5, "{west:?} {east:?}");
    assert!(
        west[2] < -0.5 && east[2] > 0.5,
        "west/east of island must point inward in render x: west={west:?}, east={east:?}"
    );

    let eval_shore_y = |pos_m: [f32; 2], d_m: f32, shore_vec: [f32; 2], t: f32| -> f32 {
        let tau = std::f32::consts::TAU;
        let g = 9.81_f32;
        let l0 = 11.5_f32;
        let mag = shore_vec[0].hypot(shore_vec[1]);
        if mag <= 1.0e-4 {
            return 0.0;
        }
        let onshore = [shore_vec[0] / mag, shore_vec[1] / mag];
        let tang = [-onshore[1], onshore[0]];
        let exp_s = (-d_m.max(0.0) / 7.0).exp();
        let phi_d = d_m + 4.55 * (1.0 - exp_s);
        let eta = 1.10 * (0.085 * pos_m[0] + 0.063 * pos_m[1]).sin()
            + 0.70 * (-0.113 * pos_m[0] + 0.097 * pos_m[1]).sin();
        let shore_pos = [
            onshore[0] * (-phi_d + 0.35 * eta) + tang[0] * (0.55 * eta),
            onshore[1] * (-phi_d + 0.35 * eta) + tang[1] * (0.55 * eta),
        ];
        let theta_s = onshore[1].atan2(onshore[0]);
        let mut dy = 0.0_f32;
        for (wl, ang, wt) in [
            (l0, theta_s, 0.55_f32),
            (l0 * 0.63, theta_s + 0.22, 0.30),
            (l0 * 0.41, theta_s - 0.25, 0.22),
        ] {
            let d = [ang.cos(), ang.sin()];
            let k = tau / wl;
            let omega = (g * k).sqrt();
            let pt = (t * (omega / tau)).fract() * tau;
            let phi = k * (d[0] * shore_pos[0] + d[1] * shore_pos[1]) - pt;
            dy += 0.16 * mag * wt * phi.sin();
        }
        dy
    };

    // Verify zero seam across the +/-PI atan2 branch cut on a circle around an island.
    let eps = 1.0e-4_f32;
    for base_ang in [std::f32::consts::PI, 0.0, std::f32::consts::FRAC_PI_2] {
        let a_minus = base_ang - eps;
        let a_plus = base_ang + eps;
        let p_minus = [-8.0 * a_minus.cos(), -8.0 * a_minus.sin()];
        let p_plus = [-8.0 * a_plus.cos(), -8.0 * a_plus.sin()];
        let sv_minus = [a_minus.cos(), a_minus.sin()];
        let sv_plus = [a_plus.cos(), a_plus.sin()];
        let y_minus = eval_shore_y(p_minus, 6.0, sv_minus, 17.3);
        let y_plus = eval_shore_y(p_plus, 6.0, sv_plus, 17.3);
        assert!(
            (y_minus - y_plus).abs() < 5.0e-4,
            "360-deg island traversal must have zero branch-cut seam at {base_ang}: {y_minus} vs {y_plus}"
        );
    }

    // Verify primary crest travels onshore (toward smaller d_m) as time advances.
    let k0 = std::f32::consts::TAU / 11.5_f32;
    let c0 = (9.81_f32 / k0).sqrt();
    let find_peak_d = |t: f32| -> f32 {
        let mut best = (f32::NEG_INFINITY, 0.0_f32);
        for step in 0..=400 {
            let d_m = 2.0 + (step as f32) * 0.02;
            let phi_d = d_m + 4.55 * (1.0 - (-d_m / 7.0).exp());
            let pt = (t * ((9.81_f32 * k0).sqrt() / std::f32::consts::TAU)).fract()
                * std::f32::consts::TAU;
            let h = (-k0 * phi_d - pt).sin();
            if h > best.0 {
                best = (h, d_m);
            }
        }
        best.1
    };
    let d_t0 = find_peak_d(0.2);
    let d_t1 = find_peak_d(0.4);
    assert!(
        d_t1 < d_t0 && (d_t0 - d_t1) > 0.2 * c0 * 0.2,
        "wave crest must propagate onshore toward smaller d_m: d(0.2)={d_t0}, d(0.4)={d_t1}"
    );
}

#[test]
#[ignore = "needs the game data; run with --ignored --nocapture"]
fn stock_maps_report() {
    let ids: Vec<[u8; 4]> = match std::env::var("M2_WATER_BED_IDS") {
        Ok(v) => v
            .split(',')
            .filter_map(|s| s.as_bytes().try_into().ok())
            .collect(),
        Err(_) => vec![*b"neme", *b"85gi", *b"10la", *b"89sn"],
    };
    for id in &ids {
        let Some((mesh, tex, cov)) = mandrake_view::water::bed::stock_map(id) else {
            eprintln!("{}: not found", String::from_utf8_lossy(id));
            continue;
        };
        let t = std::time::Instant::now();
        let r = mandrake_view::water::bed::repaint_water_paint(
            &tex,
            &mesh,
            &cov,
            mandrake_view::water::bed::BED_SEED,
        );
        let ms = t.elapsed().as_secs_f64() * 1e3;
        eprintln!(
            "{} {}x{}: {:?} in {ms:.0} ms",
            String::from_utf8_lossy(id),
            tex.width,
            tex.height,
            r.as_ref().map(|r| &r.1)
        );
        if let (Ok(dir), Ok((new, _))) = (std::env::var("M2_WATER_BED_OUT"), &r) {
            for (name, ix) in [("before", &tex.color_index), ("after", new)] {
                let px: Vec<u8> = ix
                    .iter()
                    .flat_map(|&i| tex.palette16[i as usize].map(|v| (v >> 8) as u8))
                    .collect();
                image::RgbImage::from_raw(tex.width, tex.height, px)
                    .unwrap()
                    .save(format!("{dir}/{}-{name}.png", String::from_utf8_lossy(id)))
                    .unwrap();
            }
        }
    }
}
