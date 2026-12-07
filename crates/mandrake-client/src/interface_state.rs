//! The interface state is in mandrake_sprites::interface_state; the caps-lock mapping reads the
//! client's controls, so it is here.

use mandrake_view::selection::state::CapsLock;

use crate::controls;

pub use mandrake_sprites::interface_state::*;

pub fn caps_lock_mode(option: controls::CapsLock) -> CapsLock {
    match option {
        controls::CapsLock::SelectionBoxes => CapsLock::SelectionBoxes,
        controls::CapsLock::Ignored => CapsLock::Ignored,
        controls::CapsLock::HealthBars => CapsLock::HealthBars,
        controls::CapsLock::PlayerStats => CapsLock::PlayerStats,
        controls::CapsLock::ChatBacklog => CapsLock::ChatBacklog,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_modes_follow_the_controls() {
        assert_eq!(caps_lock_mode(controls::CapsLock::Ignored) as u8, 1);
        assert_eq!(caps_lock_mode(controls::CapsLock::SelectionBoxes) as u8, 0);
        assert_eq!(caps_lock_mode(controls::CapsLock::HealthBars) as u8, 2);
    }
}
