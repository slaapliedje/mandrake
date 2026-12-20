//! Upstream's name for the sprite tables' hasher. Upstream uses a 64-bit FxHash; here it is the
//! 32-bit one in [`crate::fasthash`], which the 68k does in a fraction of the time.

pub use crate::fasthash::FastBuild as FxBuildHasher;
pub use crate::fasthash::FastHasher as FxHasher;
pub use crate::fasthash::FastMap as FxHashMap;
pub use crate::fasthash::FastSet as FxHashSet;
