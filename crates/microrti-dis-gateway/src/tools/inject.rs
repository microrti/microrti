//! `inject`: DIS test traffic, for trying the gateway (or any DIS application) without a simulator.
//!
//! Entities of four kinds (a ground vehicle, an aircraft, a ship, a person) drive circles around a
//! point; one fires at another now and then (Fire, then Detonation); one carries a radio that talks
//! (Transmitter, Signal) and another listens (Receiver). With `legacy`, some PDUs come the way older
//! simulators send them: DIS 5 headers with junk in the padding, a wrong length field, PDUs bundled with
//! padding between them, types the gateway does not translate, a datagram of garbage.

use std::f64::consts::TAU;
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use tokio::net::UdpSocket;
use tracing::info;

use crate::dis::appearance::DEACTIVATED;
use crate::dis::frame::{PduHeader, finish_length};
use crate::dis::pdu::{
    self, Body, DeadReckoningParameters, Detonation, EntityState, Fire, Marking, ModulationType, RadioType,
    Receiver, Signal, Transmitter,
};
use crate::dis::timestamp::timestamp_at;
use crate::dis::wire::{EntityId, EntityType, MunitionDescriptor, Orientation, Vec3f32, Vec3f64, Writer};
use crate::geo::{Geodetic, LocalAttitude, Vector3, geodetic_to_ecef, ned_to_ecef};

/// What to inject.
#[derive(Clone, Debug)]
pub struct InjectOptions {
    /// Where to send.
    pub destinations: Vec<SocketAddr>,
    /// Whether the destinations are broadcast addresses.
    pub broadcast: bool,
    /// The exercise.
    pub exercise: u8,
    /// The DIS version of the PDUs (6 or 7).
    pub version: u8,
    /// The site and application of the injected entities.
    pub site: u16,
    /// The application.
    pub application: u16,
    /// How many entities.
    pub entities: u16,
    /// Entity State PDUs per second and per entity.
    pub rate: f64,
    /// How long to run, seconds (0: until stopped).
    pub duration: f64,
    /// Latitude and longitude of the centre of the circles, degrees.
    pub center: (f64, f64),
    /// Radius of the circles, metres.
    pub radius: f64,
    /// Fire and Detonation.
    pub warfare: bool,
    /// Transmitter, Signal, Receiver.
    pub radio: bool,
    /// The faults of older simulators.
    pub legacy: bool,
    /// All the Entity States of a round in as few datagrams as possible.
    pub bundle: bool,
    /// Stop without telling (no deactivation): the receivers must time the entities out.
    pub vanish: bool,
}

impl Default for InjectOptions {
    fn default() -> Self {
        InjectOptions {
            destinations: vec![SocketAddr::from(([127, 0, 0, 1], 3000))],
            broadcast: false,
            exercise: 1,
            version: 7,
            site: 10,
            application: 20,
            entities: 4,
            rate: 1.0,
            duration: 10.0,
            center: (35.0, -40.0),
            radius: 500.0,
            warfare: true,
            radio: true,
            legacy: false,
            bundle: false,
            vanish: false,
        }
    }
}

/// What was sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InjectReport {
    /// Datagrams sent.
    pub datagrams: u64,
    /// PDUs sent.
    pub pdus: u64,
}

/// An entity of the scenario.
struct Actor {
    id: EntityId,
    entity_type: EntityType,
    speed: f64,
    height: f64,
    phase: f64,
    appearance: u32,
    marking: Marking,
}

fn actors(options: &InjectOptions) -> Vec<Actor> {
    let kinds = [
        // A tank, an aircraft, a frigate, a person.
        (
            EntityType {
                kind: 1,
                domain: 1,
                country: 225,
                category: 1,
                subcategory: 1,
                specific: 3,
                extra: 0,
            },
            10.0,
            120.0,
            (1u32 << 22) | (1 << 12),
        ),
        (
            EntityType {
                kind: 1,
                domain: 2,
                country: 225,
                category: 1,
                subcategory: 1,
                specific: 0,
                extra: 0,
            },
            120.0,
            1500.0,
            (1 << 22) | (1 << 13),
        ),
        (
            EntityType {
                kind: 1,
                domain: 3,
                country: 225,
                category: 1,
                subcategory: 1,
                specific: 0,
                extra: 0,
            },
            8.0,
            0.0,
            (1 << 22) | (1 << 12),
        ),
        (
            EntityType {
                kind: 3,
                domain: 1,
                country: 225,
                category: 1,
                subcategory: 0,
                specific: 0,
                extra: 0,
            },
            1.5,
            120.0,
            2 << 16,
        ),
    ];
    (0..options.entities)
        .map(|index| {
            let (entity_type, speed, height, appearance) = kinds[usize::from(index) % kinds.len()];
            Actor {
                id: EntityId::new(options.site, options.application, index + 1),
                entity_type,
                speed,
                height,
                phase: f64::from(index) * TAU / f64::from(options.entities.max(1)),
                appearance,
                marking: Marking::ascii(&format!("INJ-{:02}", index + 1)),
            }
        })
        .collect()
}

/// Where an actor is at `t` seconds: location, velocity, orientation.
fn kinematics(actor: &Actor, options: &InjectOptions, t: f64) -> (Vec3f64, Vec3f32, Orientation, f64) {
    let (lat0, lon0) = (options.center.0.to_radians(), options.center.1.to_radians());
    let omega = actor.speed / options.radius;
    let angle = actor.phase + omega * t;
    let north = options.radius * angle.sin();
    let east = options.radius * angle.cos();
    let earth = 6_371_000.0;
    let latitude = lat0 + north / earth;
    let longitude = lon0 + east / (earth * lat0.cos().max(1e-6));
    let position = geodetic_to_ecef(Geodetic { latitude, longitude, height: actor.height });
    // Counter-clockwise seen from above: the velocity is the derivative of (north, east).
    let velocity_ned = Vector3::new(actor.speed * angle.cos(), -actor.speed * angle.sin(), 0.0);
    let velocity = ned_to_ecef(velocity_ned, latitude, longitude);
    let heading = velocity_ned.y.atan2(velocity_ned.x);
    let euler = LocalAttitude { heading, pitch: 0.0, roll: 0.0 }.to_euler(latitude, longitude);
    (
        Vec3f64::new(position.x, position.y, position.z),
        Vec3f32::new(velocity.x as f32, velocity.y as f32, velocity.z as f32),
        Orientation { psi: euler.psi as f32, theta: euler.theta as f32, phi: euler.phi as f32 },
        -omega,
    )
}

fn entity_state(actor: &Actor, options: &InjectOptions, t: f64, leaving: bool) -> EntityState {
    let (location, velocity, orientation, yaw_rate) = kinematics(actor, options, t);
    EntityState {
        entity_id: actor.id,
        force_id: 1 + (actor.id.number % 2) as u8,
        entity_type: actor.entity_type,
        alternative_type: actor.entity_type,
        velocity,
        location,
        orientation,
        appearance: actor.appearance | if leaving { DEACTIVATED } else { 0 },
        dead_reckoning: DeadReckoningParameters {
            algorithm: if actor.entity_type.domain == 2 { 3 } else { 2 },
            other: [0; 15],
            acceleration: Vec3f32::default(),
            angular_velocity: Vec3f32::new(0.0, 0.0, yaw_rate as f32),
        },
        marking: actor.marking,
        capabilities: 0,
        variable_parameters: Vec::new(),
    }
}

/// Encodes PDUs for the scenario.
struct Encoder {
    version: u8,
    exercise: u8,
}

impl Encoder {
    fn pdu(&self, body: &Body) -> Result<Vec<u8>> {
        let header = PduHeader {
            version: self.version,
            exercise: self.exercise,
            pdu_type: body.pdu_type(),
            family: body.family(),
            timestamp: timestamp_at(SystemTime::now(), false),
            length: 0,
            status: 0,
        };
        Ok(pdu::encode(&header, body)?)
    }
}

/// A PDU of a type the gateway does not translate, with a body of `length` octets.
fn other_pdu(version: u8, exercise: u8, pdu_type: u8, family: u8, body: usize) -> Vec<u8> {
    let mut writer = Writer::default();
    PduHeader { version, exercise, pdu_type, family, timestamp: 0, length: 0, status: 0 }.write(&mut writer);
    writer.zeros(body);
    let mut octets = writer.into_bytes();
    finish_length(&mut octets);
    octets
}

/// Sends the scenario until `options.duration` passes or `shutdown` completes.
pub async fn inject(
    options: &InjectOptions,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<InjectReport> {
    let socket =
        UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).await.context("cannot open a UDP socket")?;
    if options.broadcast {
        socket.set_broadcast(true)?;
    }
    let actors = actors(options);
    let encoder = Encoder { version: options.version, exercise: options.exercise };
    let legacy = Encoder { version: 5, exercise: options.exercise };
    let mut report = InjectReport::default();
    let start = Instant::now();
    let period = Duration::from_secs_f64(1.0 / options.rate.max(0.01));
    let mut ticker = tokio::time::interval(period);
    let mut round = 0u64;
    let mut event = 0u16;
    let send = |datagram: Vec<u8>, pdus: u64, report: &mut InjectReport| {
        let socket = &socket;
        let destinations = options.destinations.clone();
        report.datagrams += 1;
        report.pdus += pdus;
        async move {
            for destination in destinations {
                socket.send_to(&datagram, destination).await?;
            }
            Ok::<(), std::io::Error>(())
        }
    };
    info!(destinations = ?options.destinations, entities = actors.len(), version = options.version, "injecting DIS traffic");
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            _ = ticker.tick() => {}
        }
        let t = start.elapsed().as_secs_f64();
        if options.duration > 0.0 && t > options.duration {
            break;
        }
        // Entity States, alone or bundled.
        let mut bundle: Vec<u8> = Vec::new();
        let mut bundled = 0;
        for (index, actor) in actors.iter().enumerate() {
            let body = Body::EntityState(entity_state(actor, options, t, false));
            let old_style = options.legacy && index % 3 == 2;
            let mut octets = if old_style { legacy.pdu(&body)? } else { encoder.pdu(&body)? };
            if old_style {
                // Junk in the padding of a DIS 5 header.
                octets[10] = 0xAB;
                octets[11] = 0xCD;
            }
            if options.bundle && bundle.len() + octets.len() <= 1400 {
                bundle.extend(octets);
                bundled += 1;
                if options.legacy {
                    // Padding to the next 8-octet boundary between bundled PDUs.
                    bundle.resize(bundle.len().next_multiple_of(8), 0);
                }
            } else {
                send(octets, 1, &mut report).await?;
            }
        }
        if bundled > 0 {
            send(bundle, bundled, &mut report).await?;
        }
        // A shot every five seconds or so, its detonation one round later.
        let shots_every = (5.0 * options.rate).ceil().max(1.0) as u64;
        if options.warfare && actors.len() >= 2 && round.is_multiple_of(shots_every) {
            event = event.wrapping_add(1);
            let (from, _, _, _) = kinematics(&actors[0], options, t);
            let (to, _, _, _) = kinematics(&actors[1], options, t);
            let direction = Vector3::new(to.x - from.x, to.y - from.y, to.z - from.z);
            let range = direction.norm();
            let speed = direction * (800.0 / range.max(1.0));
            let descriptor = MunitionDescriptor {
                munition_type: EntityType {
                    kind: 2,
                    domain: 2,
                    country: 225,
                    category: 2,
                    subcategory: 1,
                    ..EntityType::default()
                },
                warhead: 1000,
                fuse: 1000,
                quantity: 1,
                rate: 0,
            };
            let fire = Fire {
                firing: actors[0].id,
                target: actors[1].id,
                munition: EntityId::NONE,
                event: EntityId { address: actors[0].id.address, number: event },
                fire_mission_index: 0,
                location: from,
                descriptor,
                velocity: Vec3f32::new(speed.x as f32, speed.y as f32, speed.z as f32),
                range: range as f32,
            };
            send(encoder.pdu(&Body::Fire(fire))?, 1, &mut report).await?;
            let detonation = Detonation {
                firing: actors[0].id,
                target: actors[1].id,
                munition: EntityId::NONE,
                event: fire.event,
                velocity: fire.velocity,
                location: to,
                descriptor,
                relative_location: Vec3f32::default(),
                result: 1,
                variable_parameters: Vec::new(),
            };
            send(encoder.pdu(&Body::Detonation(detonation))?, 1, &mut report).await?;
        }
        if options.radio && !actors.is_empty() {
            let (location, _, _, _) = kinematics(&actors[0], options, t);
            let heartbeat = (2.0 * options.rate).ceil().max(1.0) as u64;
            if round.is_multiple_of(heartbeat) {
                let transmitter = Transmitter {
                    entity_id: actors[0].id,
                    radio_number: 1,
                    radio_type: RadioType {
                        kind: 7,
                        domain: 1,
                        country: 225,
                        category: 1,
                        nomenclature_version: 1,
                        nomenclature: 3,
                    },
                    transmit_state: 2,
                    input_source: 1,
                    antenna_location: location,
                    relative_antenna_location: Vec3f32::new(0.0, 0.0, -2.5),
                    antenna_pattern_type: 0,
                    frequency: 30_000_000,
                    bandwidth: 25_000.0,
                    power: 40.0,
                    modulation: ModulationType { spread_spectrum: 0, major: 1, detail: 2, radio_system: 1 },
                    crypto_system: 0,
                    crypto_key: 0,
                    modulation_parameters: Vec::new(),
                    antenna_pattern: Vec::new(),
                    variable_parameters: Vec::new(),
                };
                send(encoder.pdu(&Body::Transmitter(transmitter))?, 1, &mut report).await?;
                if actors.len() >= 2 {
                    let receiver = Receiver {
                        entity_id: actors[1].id,
                        radio_number: 1,
                        receiver_state: 2,
                        received_power: -70.0,
                        transmitter_entity_id: actors[0].id,
                        transmitter_radio_number: 1,
                    };
                    send(encoder.pdu(&Body::Receiver(receiver))?, 1, &mut report).await?;
                }
            }
            // 60 ms of 8 kHz mu-law audio (a tone).
            let samples: Vec<u8> =
                (0..480).map(|i| (128.0 + 100.0 * (f64::from(i) * 0.3).sin()) as u8).collect();
            let signal = Signal {
                entity_id: actors[0].id,
                radio_number: 1,
                encoding_scheme: 1,
                tdl_type: 0,
                sample_rate: 8000,
                data_length: (samples.len() * 8) as u16,
                samples: samples.len() as u16,
                data: samples,
            };
            send(encoder.pdu(&Body::Signal(signal))?, 1, &mut report).await?;
        }
        if options.legacy && round == 0 {
            // A lone Entity State whose length field says 0.
            if let Some(actor) = actors.first() {
                let mut octets = legacy.pdu(&Body::EntityState(entity_state(actor, options, t, false)))?;
                octets[8..10].copy_from_slice(&0u16.to_be_bytes());
                send(octets, 1, &mut report).await?;
            }
            // Types the gateway does not translate: Collision, IFF, an unknown type.
            for (pdu_type, family, body) in [(4u8, 1u8, 48usize), (28, 6, 48), (99, 0, 20)] {
                send(other_pdu(options.version, options.exercise, pdu_type, family, body), 1, &mut report)
                    .await?;
            }
            // Garbage.
            send(vec![0x55; 7], 0, &mut report).await?;
        }
        round += 1;
    }
    if !options.vanish {
        let t = start.elapsed().as_secs_f64();
        for actor in &actors {
            send(encoder.pdu(&Body::EntityState(entity_state(actor, options, t, true)))?, 1, &mut report)
                .await?;
        }
    }
    info!(datagrams = report.datagrams, pdus = report.pdus, "injection finished");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::ecef_to_geodetic;

    #[test]
    fn actors_drive_circles_around_the_centre_at_their_speed() {
        let options = InjectOptions { entities: 4, ..InjectOptions::default() };
        for actor in actors(&options) {
            let (location, velocity, _, _) = kinematics(&actor, &options, 3.0);
            let geodetic = ecef_to_geodetic(Vector3::new(location.x, location.y, location.z));
            assert!((geodetic.latitude_degrees() - 35.0).abs() < 0.01);
            assert!((geodetic.height - actor.height).abs() < 1.0);
            let speed =
                Vector3::new(f64::from(velocity.x), f64::from(velocity.y), f64::from(velocity.z)).norm();
            assert!((speed - actor.speed).abs() < 1e-3 * actor.speed.max(1.0), "{speed} for {}", actor.speed);
        }
    }
}
