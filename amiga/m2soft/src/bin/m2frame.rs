//! Draw one landscape frame with m2soft and write it as a PPM, to compare with the client's
//! `--screenshot ... --fog off --lighting off --view-camera ...` and to time the renderer.
//!
//! m2frame DATA_DIR MESH OUT.ppm --camera TX,TY,TZ,DIST,YAW,PITCH [--size WxH] [--zbuffer] [--repeat N]
//!         [--fast | --maggie [--cache DIR]]

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use m2soft::{DepthOrder, Frame, Landscape, draw_landscape};
use mandrake_common::{FourCC, NativeVfs};
use mandrake_tag::{MeshTag, TagArchive, engine_tag_files};
use mandrake_view::camera::Camera;

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut pos = Vec::new();
    let mut fast = false;
    let mut mip = false;
    let mut lod: Option<f32> = None;
    let mut maggie = false;
    let mut cache = None;
    let (mut camera, mut size, mut order, mut repeat) =
        (None, (640u32, 480u32), DepthOrder::Painter, 1u32);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--camera" => {
                let v: Vec<f32> = args
                    .next()
                    .ok_or("--camera needs a value")?
                    .split(',')
                    .map(|s| s.parse().map_err(|e| format!("--camera: {e}")))
                    .collect::<Result<_, _>>()?;
                camera = Some(<[f32; 6]>::try_from(v).map_err(|_| "--camera takes 6 numbers")?);
            }
            "--size" => {
                let s = args.next().ok_or("--size needs WxH")?;
                let (w, h) = s.split_once('x').ok_or("--size needs WxH")?;
                size = (
                    w.parse().map_err(|_| "--size")?,
                    h.parse().map_err(|_| "--size")?,
                );
            }
            "--cache" => cache = Some(args.next().ok_or("--cache needs a directory")?),
            "--zbuffer" => order = DepthOrder::ZBuffer,
            "--mip" => mip = true,
            "--lod" => {
                lod = Some(
                    args.next()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--lod needs a height in cells")?,
                )
            }
            "--fast" => fast = true,
            "--maggie" => {
                fast = true;
                maggie = true;
            }
            "--skip-stage" => m2soft::fast::SKIP_STAGE.store(
                args.next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--skip-stage needs 0, 1 or 2")?,
                core::sync::atomic::Ordering::Relaxed,
            ),
            "--debug" => {}
            "--repeat" => {
                repeat = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--repeat needs N")?
            }
            _ => pos.push(a),
        }
    }
    let [data, mesh_id, out]: [String; 3] = pos
        .try_into()
        .map_err(|_| "usage: m2frame DATA_DIR MESH OUT.ppm --camera TX,TY,TZ,DIST,YAW,PITCH")?;
    let [tx, ty, tz, dist, yaw, pitch] = camera.ok_or("--camera is required")?;
    let id: [u8; 4] = mesh_id
        .as_bytes()
        .try_into()
        .map_err(|_| "MESH is four characters")?;

    let t0 = Instant::now();
    let files = engine_tag_files(Path::new(&data), &[]);
    let vfs = NativeVfs::default_cwd();
    let archives: Vec<TagArchive> = files
        .paths
        .iter()
        .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
        .collect();
    let tags = |g: [u8; 4], id: FourCC| {
        archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(g), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    };
    let mesh_data = tags(*b"mesh", FourCC::new(id)).ok_or("mesh tag not found")?;
    let mesh = MeshTag::from_bytes(&mesh_data).map_err(|e| format!("mesh: {e}"))?;
    let tex_data = tags(*b".256", mesh.landscape_tag).ok_or("landscape texture not found")?;
    let land = Landscape::from_tags(&mesh_data, &mesh, &tex_data, &[])?;
    println!(
        "{}x{} cells, {} triangles, texture {}x{}; loaded in {} ms",
        mesh.cell_width,
        mesh.cell_height,
        land.triangles.len(),
        land.tex_w,
        land.tex_h,
        t0.elapsed().as_millis()
    );

    let mut cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
    cam.target = [tx, ty, tz];
    cam.distance = dist;
    cam.yaw = yaw;
    cam.pitch = pitch;
    let vp = cam.view_proj_matrix(size.0 as f32 / size.1 as f32);
    if std::env::var_os("M2SOFT_DEBUG").is_some() || std::env::args().any(|a| a == "--debug") {
        println!(
            "eye {:?} fov {} vp {:?}",
            cam.eye_position(),
            cam.fov_y,
            vp.cols
        );
        let p = land.points[land.points.len() / 2];
        println!(
            "point {:?} -> {:?}",
            p.position,
            vp.transform_point3(p.position)
        );
    }
    let mut frame = Frame::new(size.0, size.1);
    let mut frame16 = m2soft::fast::Frame16::new(size.0, if fast { size.1 } else { 0 });
    if fast {
        frame = frame.without_depth();
    }
    let t_fast = Instant::now();
    let fl = fast.then(|| {
        let (c, r) = (mesh.cell_width.into(), mesh.cell_height.into());
        match lod {
            Some(error) => {
                let texture_cells = m2soft::maggie::cells_per_tile(&land, c);
                let simple = m2soft::fast::Simple {
                    texture_cells,
                    error,
                    submerged: &[],
                    cache: None,
                };
                m2soft::fast::FastLandscape::simplified(&land, c, r, &simple)
            }
            None => m2soft::fast::FastLandscape::new(&land, c, r),
        }
    });
    let mag_land = maggie.then(|| {
        let mut m = m2soft::maggie::MaggieLandscape::with_cache(
            &land,
            mesh.cell_width.into(),
            mesh.cell_height.into(),
            fl.as_ref().map_or(&[][..], |f| f.tris()),
            m2soft::maggie::LIFT,
            cache.as_deref().map(Path::new),
        );
        m.mip = mip;
        m
    });
    let mag = mag_land
        .as_ref()
        .map(|land| m2soft::maggie::MaggieSpans { land });
    if fast {
        println!("fast tables built in {} ms", t_fast.elapsed().as_millis());
    }
    let t1 = Instant::now();
    let mut stats = Default::default();
    let mut scratch = m2soft::fast::Scratch::default();
    for _ in 0..repeat {
        stats = match &fl {
            Some(fl) => {
                frame16.clear();
                m2soft::fast::draw_landscape_fast(
                    &land,
                    fl,
                    &vp,
                    &mut scratch,
                    &mut frame16,
                    mag.as_ref(),
                )
            }
            None => {
                frame.clear();
                draw_landscape(&land, &vp, order, &mut frame)
            }
        };
    }
    let ms = t1.elapsed().as_secs_f64() * 1000.0 / f64::from(repeat);
    stats.spans = m2soft::fast::SPANS.load(core::sync::atomic::Ordering::Relaxed) / repeat.max(1);
    println!("{stats:?}; {ms:.2} ms a frame");
    if fast && !frame16.guards_ok() {
        return Err("the frame's guard words were overwritten".into());
    }
    let ppm = if fast { frame16.ppm() } else { frame.ppm() };
    std::fs::write(&out, ppm).map_err(|e| format!("{out}: {e}"))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("m2frame: {e}");
            ExitCode::FAILURE
        }
    }
}
