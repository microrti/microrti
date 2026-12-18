//! WGS 84 geodetic coordinates and Earth-centred, Earth-fixed (ECEF) coordinates.
//!
//! The ellipsoid is the one of the World Geodetic System 1984 (semi-major axis 6 378 137 m, inverse
//! flattening 298.257223563). ECEF has its origin at the centre of the Earth, X through latitude 0 and
//! longitude 0, Z through the north pole: the world coordinate system of DIS and of the RPR FOM.

use super::vector::Vector3;

/// Semi-major axis of the WGS 84 ellipsoid, metres.
pub const SEMI_MAJOR_AXIS: f64 = 6_378_137.0;
/// Flattening of the WGS 84 ellipsoid.
pub const FLATTENING: f64 = 1.0 / 298.257_223_563;
/// Semi-minor axis, metres.
pub const SEMI_MINOR_AXIS: f64 = SEMI_MAJOR_AXIS * (1.0 - FLATTENING);
/// First eccentricity squared.
pub const E2: f64 = FLATTENING * (2.0 - FLATTENING);
/// Second eccentricity squared.
const EP2: f64 = E2 / (1.0 - E2);

/// A position in ECEF coordinates, metres.
pub type Ecef = Vector3;

/// A geodetic position on WGS 84: latitude and longitude in radians, height above the ellipsoid in
/// metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geodetic {
    /// Latitude, radians, positive north, in [-pi/2, pi/2].
    pub latitude: f64,
    /// Longitude, radians, positive east, in [-pi, pi].
    pub longitude: f64,
    /// Height above the ellipsoid, metres.
    pub height: f64,
}

impl Geodetic {
    /// A position from degrees and metres.
    pub fn from_degrees(latitude: f64, longitude: f64, height: f64) -> Self {
        Geodetic { latitude: latitude.to_radians(), longitude: longitude.to_radians(), height }
    }

    /// Latitude in degrees.
    pub fn latitude_degrees(&self) -> f64 {
        self.latitude.to_degrees()
    }

    /// Longitude in degrees.
    pub fn longitude_degrees(&self) -> f64 {
        self.longitude.to_degrees()
    }
}

/// Radius of curvature in the prime vertical at a latitude.
fn prime_vertical_radius(sin_latitude: f64) -> f64 {
    SEMI_MAJOR_AXIS / (1.0 - E2 * sin_latitude * sin_latitude).sqrt()
}

/// ECEF coordinates of a geodetic position.
pub fn geodetic_to_ecef(position: Geodetic) -> Ecef {
    let (sin_lat, cos_lat) = position.latitude.sin_cos();
    let (sin_lon, cos_lon) = position.longitude.sin_cos();
    let n = prime_vertical_radius(sin_lat);
    Vector3::new(
        (n + position.height) * cos_lat * cos_lon,
        (n + position.height) * cos_lat * sin_lon,
        (n * (1.0 - E2) + position.height) * sin_lat,
    )
}

/// Geodetic position of ECEF coordinates.
///
/// Bowring's method, iterated until the latitude no longer moves (at most five times): well below a
/// millimetre from the deep ocean to geostationary orbit. On the polar axis the latitude is +-pi/2 (0 at
/// the centre of the Earth) and the longitude 0. Non-finite coordinates give non-finite results.
pub fn ecef_to_geodetic(position: Ecef) -> Geodetic {
    let Vector3 { x, y, z } = position;
    let p = x.hypot(y);
    let longitude = if p == 0.0 { 0.0 } else { y.atan2(x) };
    if p < 1e-9 {
        let latitude = if z > 0.0 {
            std::f64::consts::FRAC_PI_2
        } else if z < 0.0 {
            -std::f64::consts::FRAC_PI_2
        } else {
            0.0
        };
        return Geodetic { latitude, longitude, height: z.abs() - SEMI_MINOR_AXIS };
    }
    // Parametric (reduced) latitude as the starting point.
    let mut beta = z.atan2((1.0 - FLATTENING) * p);
    let mut latitude = 0.0;
    for _ in 0..5 {
        let (sin_beta, cos_beta) = beta.sin_cos();
        let next =
            (z + EP2 * SEMI_MINOR_AXIS * sin_beta.powi(3)).atan2(p - E2 * SEMI_MAJOR_AXIS * cos_beta.powi(3));
        let converged = (next - latitude).abs() < 1e-15;
        latitude = next;
        beta = ((1.0 - FLATTENING) * latitude.sin()).atan2(latitude.cos());
        if converged {
            break;
        }
    }
    let (sin_lat, cos_lat) = latitude.sin_cos();
    // Valid at every latitude, including near the poles where p / cos(latitude) is unstable.
    let height = p * cos_lat + z * sin_lat - SEMI_MAJOR_AXIS * (1.0 - E2 * sin_lat * sin_lat).sqrt();
    Geodetic { latitude, longitude, height }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) -> bool {
        (a - b).abs() <= tolerance
    }

    #[test]
    fn the_origin_of_latitude_and_longitude_is_on_the_x_axis() {
        let ecef = geodetic_to_ecef(Geodetic::from_degrees(0.0, 0.0, 0.0));
        assert!(close(ecef.x, SEMI_MAJOR_AXIS, 1e-6));
        assert!(close(ecef.y, 0.0, 1e-6) && close(ecef.z, 0.0, 1e-6));
    }

    #[test]
    fn the_north_pole_is_on_the_z_axis_at_the_semi_minor_axis() {
        let ecef = geodetic_to_ecef(Geodetic::from_degrees(90.0, 0.0, 0.0));
        assert!(close(ecef.z, SEMI_MINOR_AXIS, 1e-6));
        let back = ecef_to_geodetic(Vector3::new(0.0, 0.0, SEMI_MINOR_AXIS + 100.0));
        assert!(close(back.latitude_degrees(), 90.0, 1e-12));
        assert!(close(back.height, 100.0, 1e-6));
    }

    #[test]
    fn a_known_point_converts_both_ways() {
        // A synthetic point over the North Atlantic, 35 N 40 W, 300 m above the ellipsoid. The expected
        // ECEF coordinates were computed separately, in Python, from the closed-form WGS 84 formula.
        let point = Geodetic::from_degrees(35.0, -40.0, 300.0);
        let ecef = geodetic_to_ecef(point);
        assert!(close(ecef.x, 4_006_927.668, 0.01), "{ecef:?}");
        assert!(close(ecef.y, -3_362_211.528, 0.01), "{ecef:?}");
        assert!(close(ecef.z, 3_638_038.982, 0.01), "{ecef:?}");
        let back = ecef_to_geodetic(ecef);
        assert!(close(back.latitude, point.latitude, 1e-12));
        assert!(close(back.longitude, point.longitude, 1e-12));
        assert!(close(back.height, 300.0, 1e-6));
    }

    #[test]
    fn round_trips_hold_everywhere_from_the_seabed_to_orbit() {
        for latitude in (-90..=90).step_by(15) {
            for longitude in (-180..=180).step_by(30) {
                for height in [-11_000.0, 0.0, 12_000.0, 400_000.0, 35_786_000.0] {
                    let start = Geodetic::from_degrees(f64::from(latitude), f64::from(longitude), height);
                    let back = ecef_to_geodetic(geodetic_to_ecef(start));
                    let again = geodetic_to_ecef(back);
                    let distance = (again - geodetic_to_ecef(start)).norm();
                    assert!(distance < 1e-3, "{start:?} came back as {back:?} ({distance} m off)");
                }
            }
        }
    }

    #[test]
    fn degenerate_positions_give_finite_answers() {
        let centre = ecef_to_geodetic(Vector3::ZERO);
        assert_eq!(centre.latitude, 0.0);
        assert!(centre.height.is_finite());
        let south = ecef_to_geodetic(Vector3::new(0.0, 0.0, -7_000_000.0));
        assert!(close(south.latitude_degrees(), -90.0, 1e-12));
        let nan = ecef_to_geodetic(Vector3::new(f64::NAN, 0.0, 0.0));
        assert!(!nan.height.is_finite());
    }
}
