//! Myth II in the browser (WebAssembly): the game itself (`client`) and the
//! headless film replay with its browser bench.

use std::sync::OnceLock;

use mandrake_common::MemoryVfs;

#[cfg(target_arch = "wasm32")]
mod client;
#[cfg(target_arch = "wasm32")]
mod film_bench;
/// A film replayed headless from bytes, natively and in wasm.
pub mod film_replay;
pub mod report;

pub(crate) fn memory_vfs() -> (&'static MemoryVfs, bool) {
    static FILES: OnceLock<(MemoryVfs, bool)> = OnceLock::new();
    let (vfs, installed) = FILES.get_or_init(|| {
        let files = MemoryVfs::new();
        let installed = mandrake_common::set_game_vfs(Box::new(files.clone())).is_ok();
        (files, installed)
    });
    (vfs, *installed)
}
