//! Test hook `--sprite-log FILE` (headless): every world frame's sprite list as bytes, so a
//! change to the sprite code can be checked byte for byte without reading the GPU's picture.
//! Per frame: the billboard instances as uploaded, the sprite pass order, then the shadows.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Mutex;

use mandrake_view::billboard::{BillboardInstance, SpritePassOrder};

use crate::scenery_billboards::ObjectShadow;

static LOG: Mutex<Option<BufWriter<File>>> = Mutex::new(None);

pub(crate) fn open(path: &Path) -> std::io::Result<()> {
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(BufWriter::new(File::create(path)?));
    Ok(())
}

/// Write out what has been recorded.
pub(crate) fn close() -> std::io::Result<()> {
    match LOG.lock().unwrap_or_else(|e| e.into_inner()).take() {
        Some(mut out) => out.flush(),
        None => Ok(()),
    }
}

pub(crate) fn record(
    billboards: &[BillboardInstance],
    order: &SpritePassOrder,
    shadows: &[ObjectShadow],
) {
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(out) = guard.as_mut() else {
        return;
    };
    let mut b = Vec::new();
    let u32s = |b: &mut Vec<u8>, v: &[u32]| v.iter().for_each(|x| b.extend(x.to_le_bytes()));
    u32s(&mut b, &[billboards.len() as u32]);
    b.extend_from_slice(bytemuck::cast_slice(billboards));
    for r in [&order.sorted, &order.overlay, &order.reflections] {
        u32s(&mut b, &[r.start, r.end]);
    }
    for keys in [&order.keys, &order.reflection_keys] {
        u32s(&mut b, &[keys.len() as u32]);
        keys.iter()
            .for_each(|k| b.extend(k.to_bits().to_le_bytes()));
    }
    u32s(&mut b, &[order.interface.len() as u32]);
    b.extend(order.interface.iter().map(|&i| u8::from(i)));
    u32s(&mut b, &[shadows.len() as u32]);
    for s in shadows {
        s.log_bytes(&mut b);
    }
    if out.write_all(&b).is_err() {
        *guard = None;
    }
}
