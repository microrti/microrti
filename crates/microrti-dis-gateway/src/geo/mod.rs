//! Geodesy and kinematics shared by every gateway: WGS 84 coordinates, entity orientations and dead
//! reckoning.
//!
//! Nothing here knows DIS or HLA. DIS and the RPR FOM both place entities in the WGS 84 Earth-centred,
//! Earth-fixed frame (ECEF, metres) with an orientation given as three Euler angles from that frame;
//! sources such as ADS-B, AIS or MAVLink speak latitude, longitude, altitude and heading. This module is
//! the bridge between the two, written so that it can move to a crate of its own unchanged.
//!
//! * [`wgs84`]: geodetic coordinates and ECEF, both ways;
//! * [`orientation`]: the Euler angles of an ECEF orientation and heading, pitch and roll in the local
//!   north-east-down frame, both ways, and ECEF vectors in that frame;
//! * [`dead_reckoning`]: extrapolation of a position and an orientation by the dead reckoning
//!   algorithms of DIS (numbered as in the DIS enumerations).
//!
//! All angles are radians, all distances metres, all times seconds. The functions never panic: degenerate
//! inputs (the centre of the Earth, a vertical body axis) give a finite, documented answer.

pub mod dead_reckoning;
pub mod orientation;
mod vector;
pub mod wgs84;

pub use dead_reckoning::{DeadReckoning, KinematicState, extrapolate};
pub use orientation::{EulerAngles, LocalAttitude, ecef_to_ned, ned_to_ecef};
pub use vector::{Matrix3, Vector3};
pub use wgs84::{Ecef, Geodetic, ecef_to_geodetic, geodetic_to_ecef};
