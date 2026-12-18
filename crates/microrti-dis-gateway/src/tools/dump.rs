//! `dump`: one line per DIS PDU heard, decoded, for looking at an exercise (or at what the gateway sends).

use std::io::Write;
use std::net::SocketAddr;

use anyhow::{Context, Result};

use crate::dis::frame::{SplitOptions, split};
use crate::dis::names::pdu_type_name;
use crate::dis::pdu::{self, Body};
use crate::dis::timestamp::past_the_hour;
use crate::geo::{EulerAngles, Vector3, ecef_to_geodetic};
use crate::net::{Endpoint, describe};

/// One line describing a PDU of a datagram.
pub fn describe_pdus(datagram: &[u8], source: SocketAddr, exercise: Option<u8>) -> Vec<String> {
    let options = SplitOptions { accept_versions: (1..=7).collect(), ..SplitOptions::default() };
    let cut = split(datagram, &options);
    let mut lines = Vec::new();
    for frame in &cut.frames {
        let header = frame.header;
        if exercise.is_some_and(|wanted| wanted != header.exercise) {
            continue;
        }
        let (past_hour, absolute) = past_the_hour(header.timestamp);
        let prefix = format!(
            "{source} v{} ex{} t={:.3}{} {}",
            header.version,
            header.exercise,
            past_hour.as_secs_f64(),
            if absolute { "a" } else { "r" },
            pdu_type_name(header.pdu_type)
        );
        let detail = match pdu::decode(frame) {
            Ok(Some(decoded)) => describe_body(&decoded.body),
            Ok(None) => format!("({} octets, not decoded)", frame.octets.len()),
            Err(error) => format!("MALFORMED: {error}"),
        };
        let repaired = if frame.length_repaired { " [length field repaired]" } else { "" };
        lines.push(format!("{prefix} {detail}{repaired}"));
    }
    for issue in &cut.issues {
        lines.push(format!("{source} datagram fault: {issue:?}"));
    }
    lines
}

fn position(x: f64, y: f64, z: f64) -> String {
    let geodetic = ecef_to_geodetic(Vector3::new(x, y, z));
    format!(
        "lat {:.5} lon {:.5} alt {:.0} m",
        geodetic.latitude_degrees(),
        geodetic.longitude_degrees(),
        geodetic.height
    )
}

fn describe_body(body: &Body) -> String {
    match body {
        Body::EntityState(pdu) => {
            let geodetic = ecef_to_geodetic(Vector3::new(pdu.location.x, pdu.location.y, pdu.location.z));
            let euler = EulerAngles {
                psi: f64::from(pdu.orientation.psi),
                theta: f64::from(pdu.orientation.theta),
                phi: f64::from(pdu.orientation.phi),
            };
            let attitude = euler.to_local(geodetic.latitude, geodetic.longitude);
            let speed =
                Vector3::new(f64::from(pdu.velocity.x), f64::from(pdu.velocity.y), f64::from(pdu.velocity.z))
                    .norm();
            format!(
                "{} type {} force {} \"{}\" {} hdg {:.0} spd {:.1} m/s DR {} appearance {:#010x}{}",
                pdu.entity_id,
                pdu.entity_type,
                pdu.force_id,
                pdu.marking.text(),
                position(pdu.location.x, pdu.location.y, pdu.location.z),
                attitude.heading.to_degrees().rem_euclid(360.0),
                speed,
                pdu.dead_reckoning.algorithm,
                pdu.appearance,
                if pdu.appearance & crate::dis::appearance::DEACTIVATED != 0 { " DEACTIVATED" } else { "" }
            )
        }
        Body::EntityStateUpdate(pdu) => {
            format!("{} {}", pdu.entity_id, position(pdu.location.x, pdu.location.y, pdu.location.z))
        }
        Body::Fire(pdu) => format!(
            "{} -> {} event {} munition {} range {:.0} m",
            pdu.firing, pdu.target, pdu.event, pdu.descriptor.munition_type, pdu.range
        ),
        Body::Detonation(pdu) => format!(
            "{} -> {} event {} result {} {}",
            pdu.firing,
            pdu.target,
            pdu.event,
            pdu.result,
            position(pdu.location.x, pdu.location.y, pdu.location.z)
        ),
        Body::Transmitter(pdu) => format!(
            "{} radio {} state {} {:.3} MHz power {:.1} dBm",
            pdu.entity_id,
            pdu.radio_number,
            pdu.transmit_state,
            pdu.frequency as f64 / 1e6,
            pdu.power
        ),
        Body::Signal(pdu) => format!(
            "{} radio {} class {} type {} {} bits",
            pdu.entity_id,
            pdu.radio_number,
            pdu.encoding_scheme >> 14,
            pdu.encoding_scheme & 0x3FFF,
            pdu.data_length
        ),
        Body::Receiver(pdu) => format!(
            "{} radio {} state {} hears {} radio {}",
            pdu.entity_id,
            pdu.radio_number,
            pdu.receiver_state,
            pdu.transmitter_entity_id,
            pdu.transmitter_radio_number
        ),
    }
}

/// Prints every PDU heard on `endpoint` until `shutdown` completes.
pub async fn dump(
    endpoint: &Endpoint,
    exercise: Option<u8>,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let socket = endpoint.open().with_context(|| format!("cannot listen ({})", describe(endpoint)))?;
    let mut buffer = vec![0u8; 65_536];
    let mut out = std::io::stdout().lock();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            received = socket.recv_from(&mut buffer) => {
                let (length, source) = received?;
                for line in describe_pdus(&buffer[..length], source, exercise) {
                    if writeln!(out, "{line}").is_err() {
                        return Ok(());
                    }
                }
                let _ = out.flush();
            }
        }
    }
    Ok(())
}
