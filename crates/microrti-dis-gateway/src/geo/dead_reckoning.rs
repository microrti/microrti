//! Dead reckoning: where an entity is after some time, from its last reported state.
//!
//! The algorithms are those of DIS (IEEE 1278.1, annex E), numbered as in the DIS enumerations and
//! reused by the RPR FOM: static, then fixed or rotating orientation, constant velocity or constant
//! acceleration, in world (W) or body (B) axes. A gateway needs them to re-send the state of an entity
//! that has not reported for a while without sending it back in time.
//!
//! Approximation: the body-axis algorithms (6 to 9) are computed as their world-axis counterparts, with
//! the body acceleration turned into world axes by the starting orientation. For the few seconds between
//! two reports of an entity this differs from the exact body-axis integration only for an entity that
//! turns and accelerates at once.

use super::orientation::EulerAngles;
use super::vector::{Matrix3, Vector3};

/// A dead reckoning algorithm, by its number in the DIS enumerations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeadReckoning {
    /// 0 or any number without an algorithm: no extrapolation. The number is kept.
    Other(u8),
    /// 1: the entity does not move.
    Static,
    /// 2: constant velocity, fixed orientation, world axes.
    Fpw,
    /// 3: constant velocity, rotating, world axes.
    Rpw,
    /// 4: constant acceleration, rotating, world axes.
    Rvw,
    /// 5: constant acceleration, fixed orientation, world axes.
    Fvw,
    /// 6: constant velocity, fixed orientation, body axes.
    Fpb,
    /// 7: constant velocity, rotating, body axes.
    Rpb,
    /// 8: constant acceleration, rotating, body axes.
    Rvb,
    /// 9: constant acceleration, fixed orientation, body axes.
    Fvb,
}

impl DeadReckoning {
    /// The algorithm of a number; numbers without one are [`DeadReckoning::Other`].
    pub fn from_number(number: u8) -> Self {
        match number {
            1 => Self::Static,
            2 => Self::Fpw,
            3 => Self::Rpw,
            4 => Self::Rvw,
            5 => Self::Fvw,
            6 => Self::Fpb,
            7 => Self::Rpb,
            8 => Self::Rvb,
            9 => Self::Fvb,
            other => Self::Other(other),
        }
    }

    /// The number of the algorithm.
    pub fn number(self) -> u8 {
        match self {
            Self::Other(number) => number,
            Self::Static => 1,
            Self::Fpw => 2,
            Self::Rpw => 3,
            Self::Rvw => 4,
            Self::Fvw => 5,
            Self::Fpb => 6,
            Self::Rpb => 7,
            Self::Rvb => 8,
            Self::Fvb => 9,
        }
    }

    /// Whether the position changes with time.
    pub fn moves(self) -> bool {
        !matches!(self, Self::Other(_) | Self::Static)
    }

    /// Whether the orientation changes with the angular velocity.
    pub fn rotates(self) -> bool {
        matches!(self, Self::Rpw | Self::Rvw | Self::Rpb | Self::Rvb)
    }

    /// Whether the acceleration is used.
    pub fn accelerates(self) -> bool {
        matches!(self, Self::Rvw | Self::Fvw | Self::Rvb | Self::Fvb)
    }

    /// Whether the acceleration is given in body axes.
    pub fn body_axes(self) -> bool {
        matches!(self, Self::Fpb | Self::Rpb | Self::Rvb | Self::Fvb)
    }
}

/// The state of an entity as dead reckoning sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KinematicState {
    /// Position, ECEF metres.
    pub position: Vector3,
    /// Orientation from the ECEF axes.
    pub orientation: EulerAngles,
    /// Linear velocity, ECEF metres per second.
    pub velocity: Vector3,
    /// Linear acceleration, metres per second squared: ECEF axes for the world algorithms, body axes for
    /// the body algorithms.
    pub acceleration: Vector3,
    /// Angular velocity about the body axes, radians per second.
    pub angular_velocity: Vector3,
}

/// The rotation of the body frame after `seconds` at the constant body angular velocity `omega` (annex E
/// of IEEE 1278.1): the matrix that multiplies the starting world-to-body matrix on the left.
fn rotation_over(omega: Vector3, seconds: f64) -> Matrix3 {
    let rate = omega.norm();
    if rate < 1e-12 || !rate.is_finite() {
        return Matrix3::IDENTITY;
    }
    let angle = rate * seconds;
    let (sin, cos) = angle.sin_cos();
    let a = sin / rate;
    let b = (1.0 - cos) / (rate * rate);
    let Vector3 { x, y, z } = omega;
    let skew = [[0.0, -z, y], [z, 0.0, -x], [-y, x, 0.0]];
    let outer = [[x * x, x * y, x * z], [y * x, y * y, y * z], [z * x, z * y, z * z]];
    let mut rows = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let identity = if i == j { cos } else { 0.0 };
            rows[i][j] = identity - a * skew[i][j] + b * outer[i][j];
        }
    }
    Matrix3 { rows }
}

/// The state `seconds` after `state`, by `algorithm`. Negative or non-finite times, and the algorithms
/// that do not move, return the state unchanged.
pub fn extrapolate(state: &KinematicState, algorithm: DeadReckoning, seconds: f64) -> KinematicState {
    if !algorithm.moves() || !seconds.is_finite() || seconds <= 0.0 {
        return *state;
    }
    let acceleration = if !algorithm.accelerates() {
        Vector3::ZERO
    } else if algorithm.body_axes() {
        state.orientation.to_matrix().transpose().mul_vector(state.acceleration)
    } else {
        state.acceleration
    };
    let position = state.position + state.velocity * seconds + acceleration * (0.5 * seconds * seconds);
    let velocity = state.velocity + acceleration * seconds;
    let orientation = if algorithm.rotates() {
        let rotated =
            rotation_over(state.angular_velocity, seconds).mul_matrix(state.orientation.to_matrix());
        EulerAngles::from_matrix(rotated)
    } else {
        state.orientation
    };
    KinematicState { position, orientation, velocity, ..*state }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip_and_unknown_ones_are_kept() {
        for number in 0..=255u8 {
            assert_eq!(DeadReckoning::from_number(number).number(), number);
        }
        assert_eq!(DeadReckoning::from_number(42), DeadReckoning::Other(42));
    }

    #[test]
    fn constant_velocity_moves_in_a_straight_line() {
        let state = KinematicState {
            position: Vector3::new(1.0, 2.0, 3.0),
            velocity: Vector3::new(10.0, 0.0, -5.0),
            acceleration: Vector3::new(100.0, 100.0, 100.0),
            ..KinematicState::default()
        };
        let later = extrapolate(&state, DeadReckoning::Fpw, 2.0);
        assert_eq!(later.position, Vector3::new(21.0, 2.0, -7.0));
        assert_eq!(later.velocity, state.velocity, "FPW ignores the acceleration");
    }

    #[test]
    fn constant_acceleration_follows_the_parabola() {
        let state = KinematicState {
            velocity: Vector3::new(1.0, 0.0, 0.0),
            acceleration: Vector3::new(0.0, 2.0, 0.0),
            ..KinematicState::default()
        };
        let later = extrapolate(&state, DeadReckoning::Fvw, 3.0);
        assert_eq!(later.position, Vector3::new(3.0, 9.0, 0.0));
        assert_eq!(later.velocity, Vector3::new(1.0, 6.0, 0.0));
    }

    #[test]
    fn a_yaw_rate_turns_the_heading() {
        let state =
            KinematicState { angular_velocity: Vector3::new(0.0, 0.0, 0.1), ..KinematicState::default() };
        let later = extrapolate(&state, DeadReckoning::Rpw, 5.0);
        assert!((later.orientation.psi - 0.5).abs() < 1e-12, "{later:?}");
        assert!(later.orientation.theta.abs() < 1e-12 && later.orientation.phi.abs() < 1e-12);
        let fixed = extrapolate(&state, DeadReckoning::Fpw, 5.0);
        assert_eq!(fixed.orientation, state.orientation);
    }

    #[test]
    fn body_acceleration_is_turned_into_world_axes() {
        // Body x points along world +Y (psi = 90 degrees): a forward acceleration moves the entity along +Y.
        let state = KinematicState {
            orientation: EulerAngles { psi: std::f64::consts::FRAC_PI_2, theta: 0.0, phi: 0.0 },
            acceleration: Vector3::new(2.0, 0.0, 0.0),
            ..KinematicState::default()
        };
        let later = extrapolate(&state, DeadReckoning::Fvb, 1.0);
        assert!((later.position - Vector3::new(0.0, 1.0, 0.0)).norm() < 1e-12, "{later:?}");
    }

    #[test]
    fn static_unknown_and_backwards_extrapolations_change_nothing() {
        let state = KinematicState { velocity: Vector3::new(5.0, 5.0, 5.0), ..KinematicState::default() };
        for algorithm in [DeadReckoning::Static, DeadReckoning::Other(0), DeadReckoning::Other(77)] {
            assert_eq!(extrapolate(&state, algorithm, 10.0), state);
        }
        assert_eq!(extrapolate(&state, DeadReckoning::Fpw, -1.0), state);
        assert_eq!(extrapolate(&state, DeadReckoning::Fpw, f64::NAN), state);
    }
}
