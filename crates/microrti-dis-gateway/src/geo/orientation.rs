//! Orientations: the Euler angles of DIS and the RPR FOM, and heading, pitch and roll in the local
//! north-east-down (NED) frame.
//!
//! DIS (and the RPR FOM, which copies it) gives the orientation of an entity's body axes (x forward,
//! y right, z down) relative to the ECEF axes as three rotations applied in turn: psi about Z, then theta
//! about the new Y, then phi about the new X. Heading, pitch and roll are the same three rotations
//! relative to the local NED axes of the entity's position instead. Both are written here as the matrix
//! that takes a vector from the reference frame into the body frame.

use super::vector::{Matrix3, Vector3};

/// Euler angles of a body relative to the ECEF axes (psi, theta, phi of DIS), radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EulerAngles {
    /// Rotation about the Z axis.
    pub psi: f64,
    /// Rotation about the rotated Y axis.
    pub theta: f64,
    /// Rotation about the twice-rotated X axis.
    pub phi: f64,
}

/// Heading, pitch and roll of a body relative to the local north-east-down axes, radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalAttitude {
    /// Heading from true north, positive towards east, in (-pi, pi].
    pub heading: f64,
    /// Pitch, positive nose up, in [-pi/2, pi/2].
    pub pitch: f64,
    /// Roll, positive right wing down, in (-pi, pi].
    pub roll: f64,
}

/// The matrix that takes reference-frame vectors into the body frame after the rotations `z` about Z,
/// `y` about the new Y and `x` about the new X.
fn zyx_matrix(z: f64, y: f64, x: f64) -> Matrix3 {
    let (sz, cz) = z.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sx, cx) = x.sin_cos();
    Matrix3 {
        rows: [
            [cy * cz, cy * sz, -sy],
            [sx * sy * cz - cx * sz, sx * sy * sz + cx * cz, sx * cy],
            [cx * sy * cz + sx * sz, cx * sy * sz - sx * cz, cx * cy],
        ],
    }
}

/// The three angles of a matrix built by [`zyx_matrix`]. At a vertical body axis (theta = +-pi/2) the
/// first and third rotations are the same rotation: the third is then taken as 0.
fn zyx_angles(matrix: Matrix3) -> (f64, f64, f64) {
    let r = matrix.rows;
    let y = -(r[0][2].clamp(-1.0, 1.0)).asin();
    if r[0][2].abs() >= 1.0 - 1e-12 {
        // Gimbal lock: only the difference (or sum) of the outer rotations is defined.
        let z = (-r[1][0]).atan2(r[1][1]);
        return (z, y, 0.0);
    }
    let z = r[0][1].atan2(r[0][0]);
    let x = r[1][2].atan2(r[2][2]);
    (z, y, x)
}

impl EulerAngles {
    /// The matrix that takes ECEF vectors into the body frame.
    pub fn to_matrix(self) -> Matrix3 {
        zyx_matrix(self.psi, self.theta, self.phi)
    }

    /// The angles of a rotation matrix from ECEF to the body frame.
    pub fn from_matrix(matrix: Matrix3) -> Self {
        let (psi, theta, phi) = zyx_angles(matrix);
        EulerAngles { psi, theta, phi }
    }

    /// The body's forward axis (body x) in ECEF.
    pub fn forward(self) -> Vector3 {
        let r = self.to_matrix().rows;
        Vector3::new(r[0][0], r[0][1], r[0][2])
    }

    /// Heading, pitch and roll of this orientation at a position given by its latitude and longitude.
    pub fn to_local(self, latitude: f64, longitude: f64) -> LocalAttitude {
        let body_from_ned = self.to_matrix().mul_matrix(ned_from_ecef(latitude, longitude).transpose());
        let (heading, pitch, roll) = zyx_angles(body_from_ned);
        LocalAttitude { heading, pitch, roll }
    }
}

impl LocalAttitude {
    /// A local attitude from degrees.
    pub fn from_degrees(heading: f64, pitch: f64, roll: f64) -> Self {
        LocalAttitude { heading: heading.to_radians(), pitch: pitch.to_radians(), roll: roll.to_radians() }
    }

    /// The Euler angles from ECEF of this attitude at a position given by its latitude and longitude.
    pub fn to_euler(self, latitude: f64, longitude: f64) -> EulerAngles {
        let body_from_ned = zyx_matrix(self.heading, self.pitch, self.roll);
        EulerAngles::from_matrix(body_from_ned.mul_matrix(ned_from_ecef(latitude, longitude)))
    }
}

/// The matrix that takes ECEF vectors into the local north-east-down frame at a latitude and longitude.
pub fn ned_from_ecef(latitude: f64, longitude: f64) -> Matrix3 {
    let (sin_lat, cos_lat) = latitude.sin_cos();
    let (sin_lon, cos_lon) = longitude.sin_cos();
    Matrix3 {
        rows: [
            [-sin_lat * cos_lon, -sin_lat * sin_lon, cos_lat],
            [-sin_lon, cos_lon, 0.0],
            [-cos_lat * cos_lon, -cos_lat * sin_lon, -sin_lat],
        ],
    }
}

/// An ECEF vector (a velocity, for example) as north, east and down components.
pub fn ecef_to_ned(vector: Vector3, latitude: f64, longitude: f64) -> Vector3 {
    ned_from_ecef(latitude, longitude).mul_vector(vector)
}

/// North, east and down components as an ECEF vector.
pub fn ned_to_ecef(vector: Vector3, latitude: f64, longitude: f64) -> Vector3 {
    ned_from_ecef(latitude, longitude).transpose().mul_vector(vector)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// The smallest difference between two angles.
    fn angle_close(a: f64, b: f64) -> bool {
        let d = (a - b).rem_euclid(std::f64::consts::TAU);
        d.min(std::f64::consts::TAU - d) < 1e-9
    }

    #[test]
    fn a_level_body_heading_east_at_the_origin_has_the_textbook_angles() {
        // At latitude 0, longitude 0: east is +Y and down is -X of ECEF.
        let euler = LocalAttitude::from_degrees(90.0, 0.0, 0.0).to_euler(0.0, 0.0);
        assert!(angle_close(euler.psi, FRAC_PI_2), "{euler:?}");
        assert!(close(euler.theta, 0.0), "{euler:?}");
        assert!(angle_close(euler.phi, -FRAC_PI_2), "{euler:?}");
    }

    #[test]
    fn the_forward_axis_points_where_the_heading_says() {
        let (latitude, longitude) = (48.0_f64.to_radians(), 2.0_f64.to_radians());
        let euler = LocalAttitude::from_degrees(0.0, 0.0, 0.0).to_euler(latitude, longitude);
        let north = ned_to_ecef(Vector3::new(1.0, 0.0, 0.0), latitude, longitude);
        assert!((euler.forward() - north).norm() < 1e-12);
        let climbing = LocalAttitude::from_degrees(90.0, 30.0, 0.0).to_euler(latitude, longitude);
        let expected = ned_to_ecef(
            Vector3::new(0.0, 30_f64.to_radians().cos(), -30_f64.to_radians().sin()),
            latitude,
            longitude,
        );
        assert!((climbing.forward() - expected).norm() < 1e-12);
    }

    #[test]
    fn attitudes_round_trip_through_euler_angles() {
        for latitude in [-80.0_f64, -45.0, 0.0, 30.0, 89.0] {
            for longitude in [-170.0_f64, -20.0, 0.0, 100.0] {
                for (heading, pitch, roll) in [(0.0, 0.0, 0.0), (135.0, -20.0, 45.0), (-60.0, 80.0, -170.0)] {
                    let (lat, lon) = (latitude.to_radians(), longitude.to_radians());
                    let start = LocalAttitude::from_degrees(heading, pitch, roll);
                    let back = start.to_euler(lat, lon).to_local(lat, lon);
                    assert!(angle_close(back.heading, start.heading), "{start:?} -> {back:?}");
                    assert!(close(back.pitch, start.pitch), "{start:?} -> {back:?}");
                    assert!(angle_close(back.roll, start.roll), "{start:?} -> {back:?}");
                }
            }
        }
    }

    #[test]
    fn a_vertical_body_axis_still_gives_the_same_rotation() {
        let start = EulerAngles { psi: 0.3, theta: FRAC_PI_2, phi: 0.2 };
        let back = EulerAngles::from_matrix(start.to_matrix());
        assert!(back.psi.is_finite() && back.theta.is_finite() && back.phi.is_finite());
        let difference = back.to_matrix().mul_matrix(start.to_matrix().transpose());
        for (i, row) in difference.rows.iter().enumerate() {
            for (j, cell) in row.iter().enumerate() {
                assert!((cell - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9, "{difference:?}");
            }
        }
    }

    #[test]
    fn vectors_round_trip_through_the_local_frame() {
        let v = Vector3::new(120.0, -40.0, 3.5);
        let (lat, lon) = (0.7, -1.2);
        let back = ned_to_ecef(ecef_to_ned(v, lat, lon), lat, lon);
        assert!((back - v).norm() < 1e-9);
    }
}
