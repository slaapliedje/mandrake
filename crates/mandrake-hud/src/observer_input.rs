//! The camera's axes from held keys and the pointer at the screen edge, shared by the wgpu
//! client and the Apollo V4 port.

use mandrake_conf::controls::{
    ControlAction, ControlOptions, Controls, HeldKeys, HorizMouseMovement,
};
use mandrake_view::camera::myth_observer::{EDGE_SCROLL_ZONE, ObserverAxes};

pub fn keyboard_axes(controls: &Controls, keys: &HeldKeys) -> ObserverAxes {
    let on = |a| controls.is_held(a, keys);
    let axis = |pos: bool, neg: bool| (pos as u8 as f32) - (neg as u8 as f32);
    let orbit_zoom = on(ControlAction::OrbitZoomModifier);
    let move_fwd = on(ControlAction::MoveForward);
    let move_bwd = on(ControlAction::MoveBackward);
    let turn_l = on(ControlAction::TurnLeft);
    let turn_r = on(ControlAction::TurnRight);
    let orbit_l = on(ControlAction::OrbitLeft);
    let orbit_r = on(ControlAction::OrbitRight);
    let zoom_in = on(ControlAction::ZoomIn);
    let zoom_out = on(ControlAction::ZoomOut);
    ObserverAxes {
        forward: if orbit_zoom {
            0.0
        } else {
            axis(move_fwd, move_bwd)
        },
        left: axis(on(ControlAction::MoveLeft), on(ControlAction::MoveRight)),
        turn_left: if orbit_zoom {
            0.0
        } else {
            axis(turn_l, turn_r)
        },
        orbit_left: axis(
            orbit_l || (orbit_zoom && turn_l),
            orbit_r || (orbit_zoom && turn_r),
        ),
        zoom_in: axis(
            zoom_in || (orbit_zoom && move_fwd),
            zoom_out || (orbit_zoom && move_bwd),
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeScroll {
    pub zone: f32,
    pub ramp: bool,
    pub reverse_axis: bool,
}

impl EdgeScroll {
    pub const MYTH2: Self = Self {
        zone: EDGE_SCROLL_ZONE,
        ramp: true,
        reverse_axis: true,
    };
}

pub fn edge_scroll_axes(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    options: &ControlOptions,
) -> ObserverAxes {
    edge_scroll_axes_as(x, y, width, height, options, &EdgeScroll::MYTH2)
}

pub fn edge_scroll_axes_as(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    options: &ControlOptions,
    edge: &EdgeScroll,
) -> ObserverAxes {
    let zone = edge.zone;
    let mut axes = ObserverAxes::default();
    if !options.enable_mouse_movement || width <= 2.0 * zone || height <= 2.0 * zone {
        return axes;
    }
    let ramp = |d: f32| {
        if edge.ramp {
            (1.0 - d / zone).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    let (mut strength, mut forward) = (0.0f32, 0.0f32);
    if y <= zone {
        strength = ramp(y);
        forward = 1.0;
    } else if y >= height - zone {
        strength = ramp(height - y);
        forward = -1.0;
    }
    let mut side = 0.0f32;
    if x <= zone {
        strength = strength.max(ramp(x));
        side = 1.0;
    } else if x >= width - zone {
        strength = strength.max(ramp(width - x));
        side = -1.0;
    }
    if options.horiz_mouse_movement == HorizMouseMovement::Ignored {
        side = 0.0;
    }
    if options.reverse_axis && edge.reverse_axis {
        side = -side;
    }
    axes.forward = forward * strength;
    axes.left = side * strength;
    axes
}

pub fn sum_axes(parts: &[ObserverAxes]) -> ObserverAxes {
    parts
        .iter()
        .fold(ObserverAxes::default(), |a, b| ObserverAxes {
            forward: a.forward + b.forward,
            left: a.left + b.left,
            turn_left: a.turn_left + b.turn_left,
            orbit_left: a.orbit_left + b.orbit_left,
            zoom_in: a.zoom_in + b.zoom_in,
        })
}
