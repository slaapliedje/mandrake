//! Whether an object is inside the original's view region (the cells it draws).

pub fn point_in_region(
    region: &mandrake_view::view_region::ViewRegion,
    frame: &mandrake_view::model_surfaces::WorldFrame,
    position: [f32; 3],
) -> bool {
    let e = frame.to_engine(position);
    object_cell_in_region(region, e[0].floor() as i32 >> 9, e[1].floor() as i32 >> 9)
}

pub fn object_cell_in_region(
    region: &mandrake_view::view_region::ViewRegion,
    col: i32,
    row: i32,
) -> bool {
    region
        .span(row)
        .is_some_and(|(first, last)| col >= i32::from(first) && col <= i32::from(last))
}
