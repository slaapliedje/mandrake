//! `--water enhanced` wind ripples' wind: the game's wind (`EngineWind` velocity,
//! `get_wind_velocity`, read by the client) as the ripple wind the FFT cascades
//! (`mandrake_render::water::fft`), the fetch limit and the gusts are made for:
//! `U = ripple_calm + ripple_wind_scale * |wind|` metres per second, how much of it comes from
//! the game's wind (`windiness`, 0 isotropic in calm .. 1) and its direction in render space.

/// Myth II's ticks per second (`Simulation::TICKS_PER_SECOND`).
const TICKS_PER_SECOND: f64 = 30.0;

/// The ripple wind's settings and the last game wind it was made from.
#[derive(Clone, Debug)]
pub struct RippleWind {
    meters_per_cell: f32,
    calm: f32,
    wind_scale: f32,
    calm_directionality: f32,
    calm_direction_rad: f64,
    wind: Option<[i32; 3]>,
    logged: bool,
    /// The line [`Self::update`] made for the caller to log, and whether it was the first.
    log: Option<(bool, String)>,
}

impl RippleWind {
    /// `calm`: the ripple wind with no game wind (m/s); `wind_scale`: m/s of ripple wind per
    /// m/s of the game's.
    pub fn new(meters_per_cell: f32, calm: f32, wind_scale: f32) -> Self {
        Self::with_calm_breeze(meters_per_cell, calm, wind_scale, 0.0, 0.0)
    }

    pub fn with_calm_breeze(
        meters_per_cell: f32,
        calm: f32,
        wind_scale: f32,
        calm_directionality: f32,
        calm_direction_rad: f64,
    ) -> Self {
        let calm_directionality = if calm_directionality.is_finite() {
            calm_directionality.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let calm_direction_rad = if calm_direction_rad.is_finite() {
            calm_direction_rad
        } else {
            0.0
        };
        Self {
            meters_per_cell,
            calm,
            wind_scale,
            calm_directionality,
            calm_direction_rad,
            wind: None,
            logged: false,
            log: None,
        }
    }

    pub fn set_params(&mut self, meters_per_cell: f32, calm: f32, wind_scale: f32) {
        self.meters_per_cell = meters_per_cell;
        self.calm = calm;
        self.wind_scale = wind_scale;
    }

    pub fn set_calm_directionality(&mut self, calm_directionality: f32) {
        let next = if calm_directionality.is_finite() {
            calm_directionality.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if (self.calm_directionality - next).abs() > 1.0e-6 {
            self.calm_directionality = next;
            self.wind = None;
            self.logged = false;
        }
    }

    pub fn game_wind_blend(&self, wind: Option<[i32; 3]>) -> f32 {
        let (game, _) = self.game_wind(wind);
        let x = (game / 0.5).clamp(0.0, 1.0);
        (x * x * (3.0 - 2.0 * x)) as f32
    }

    /// The game's wind (16.16 world units per tick) as metres per second, and its direction in
    /// render space (x falls with the world x, z grows with the world y).
    fn game_wind(&self, wind: Option<[i32; 3]>) -> (f64, f64) {
        let Some(v) = wind else {
            return (0.0, 0.0);
        };
        let (x, y) = (f64::from(v[0]) / 65536.0, f64::from(v[1]) / 65536.0);
        let per_tick = (x * x + y * y).sqrt();
        let speed = per_tick * TICKS_PER_SECOND * f64::from(self.meters_per_cell)
            / f64::from(crate::WORLD_UNITS_PER_CELL);
        (speed, y.atan2(-x))
    }

    /// The ripple wind for the game's `wind`: speed (m/s), share from the game's wind (0..1)
    /// and direction (radians, render x/z). The first one and every change leave a line for
    /// [`Self::take_log`].
    pub fn update(&mut self, wind: Option<[i32; 3]>) -> (f64, f64, f64) {
        let (game, game_direction) = self.game_wind(wind);
        let u = f64::from(self.calm.max(0.0)) + f64::from(self.wind_scale.max(0.0)) * game;
        let t = {
            let x = (game / 0.5).clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        let calm_dir = f64::from(self.calm_directionality);
        let windiness = calm_dir + (1.0 - calm_dir) * t;
        let direction = if t <= 0.0 {
            self.calm_direction_rad
        } else if t >= 1.0 || calm_dir <= 1.0e-6 {
            game_direction
        } else {
            let bx = (1.0 - t) * self.calm_direction_rad.cos() + t * game_direction.cos();
            let bz = (1.0 - t) * self.calm_direction_rad.sin() + t * game_direction.sin();
            if bx * bx + bz * bz > 1.0e-12 {
                bz.atan2(bx)
            } else if t >= 0.5 {
                game_direction
            } else {
                self.calm_direction_rad
            }
        };
        if !self.logged || wind != self.wind {
            let first = !self.logged;
            self.logged = true;
            let line = format!(
                "--water enhanced wind ripples: game wind {:?} (16.16 world units per tick) = {game:.2} m/s toward {:.0} deg (render x/z), ripples for {u:.2} m/s, {:.0}% directional",
                wind,
                direction.to_degrees(),
                windiness * 100.0
            );
            self.log = Some((first, line));
            self.wind = wind;
        }
        (u, windiness, direction)
    }

    /// The line the last [`Self::update`] left to log (info for the first, debug after), once.
    pub fn take_log(&mut self) -> Option<(bool, String)> {
        self.log.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calm_is_isotropic_and_wind_sets_speed_and_direction() {
        let mut w = RippleWind::new(1.589, 1.5, 1.5);
        let (u, windiness, _) = w.update(None);
        assert_eq!((u, windiness), (1.5, 0.0));
        // 20 world units a tick along world +x: render direction 180 deg.
        let (u, windiness, direction) = w.update(Some([20 * 65536, 0, 0]));
        let game = 20.0 * TICKS_PER_SECOND * f64::from(1.589f32) / 512.0;
        assert!((u - (1.5 + 1.5 * game)).abs() < 1e-6, "{u}");
        assert_eq!(windiness, 1.0);
        assert!((direction.abs() - std::f64::consts::PI).abs() < 1e-9);
        // World +y: render +z, 90 deg.
        let (_, _, direction) = w.update(Some([0, 20 * 65536, 0]));
        assert!((direction - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
    }

    #[test]
    fn calm_breeze_sets_prevailing_travel_and_blends_smoothly_to_game_wind() {
        let calm_rad = 32.0_f64.to_radians();
        let mut w = RippleWind::with_calm_breeze(1.589, 2.8, 1.5, 0.68, calm_rad);
        let (u0, w0, dir0) = w.update(None);
        assert!((u0 - 2.8).abs() < 1e-6);
        assert!((w0 - 0.68).abs() < 1e-6);
        assert!((dir0 - calm_rad).abs() < 1e-12);

        let v_for_half =
            ((0.25 * 512.0 / (TICKS_PER_SECOND * f64::from(1.589f32))) * 65536.0).round() as i32;
        let (u_mid, w_mid, dir_mid) = w.update(Some([0, v_for_half, 0]));
        assert!(u_mid > 2.8 && u_mid < 2.8 + 1.5 * 0.5);
        assert!((w_mid - (0.68 + 0.32 * 0.5)).abs() < 0.01, "{w_mid}");
        let expected_mid =
            (0.5 * calm_rad.sin() + 0.5 * 1.0).atan2(0.5 * calm_rad.cos() + 0.5 * 0.0);
        assert!(
            (dir_mid - expected_mid).abs() < 0.01,
            "{dir_mid} vs {expected_mid}"
        );

        let (_, w_strong, dir_strong) = w.update(Some([20 * 65536, 0, 0]));
        assert_eq!(w_strong, 1.0);
        assert!((dir_strong.abs() - std::f64::consts::PI).abs() < 1e-9);

        let mut clamped = RippleWind::with_calm_breeze(1.589, 2.8, 1.5, 1.8, calm_rad);
        assert_eq!(clamped.update(None).1, 1.0);
        let mut neg = RippleWind::with_calm_breeze(1.589, 2.8, 1.5, -0.4, calm_rad);
        assert_eq!(neg.update(None).1, 0.0);
    }

    #[test]
    fn live_calm_directionality_and_game_wind_blend_track_shore_waves_mode() {
        let calm_rad = 32.0_f64.to_radians();
        let mut w = RippleWind::with_calm_breeze(1.589, 2.8, 1.5, 0.0, calm_rad);
        assert_eq!(w.game_wind_blend(None), 0.0);
        let (_, w0, dir0) = w.update(None);
        assert_eq!(w0, 0.0);
        assert!((dir0 - calm_rad).abs() < 1e-12);
        assert!(w.take_log().is_some());

        w.set_calm_directionality(0.68);
        let (_, w_legacy, _) = w.update(None);
        assert!((w_legacy - 0.68).abs() < 1e-6);
        assert!(w.take_log().is_some());

        w.set_calm_directionality(f32::NAN);
        assert_eq!(w.update(None).1, 0.0);

        let v_for_half =
            ((0.25 * 512.0 / (TICKS_PER_SECOND * f64::from(1.589f32))) * 65536.0).round() as i32;
        let blend_half = w.game_wind_blend(Some([0, v_for_half, 0]));
        assert!((blend_half - 0.5).abs() < 0.02, "{blend_half}");
        let (_, w_light, dir_light) = w.update(Some([0, v_for_half, 0]));
        assert!((w_light - f64::from(blend_half)).abs() < 1e-6);
        assert!((dir_light - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        assert_eq!(w.game_wind_blend(Some([20 * 65536, 0, 0])), 1.0);
    }
}
