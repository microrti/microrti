//! The configuration of the gateway: a TOML file, completed or overridden by the command line.
//!
//! Every key has a default, so an empty file is a valid configuration (broadcast on port 3000, exercise
//! 1, DIS 7 out, the RTI on this machine). `microrti-dis-gateway example-config` prints a commented file
//! with every key.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::dis::legacy::SenderProfile;
use crate::net::{Endpoint, NetMode};

/// The whole configuration.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The DIS network.
    pub dis: DisConfig,
    /// The RTI and the federation execution.
    pub hla: HlaConfig,
    /// Heartbeats and timeouts.
    pub timing: TimingConfig,
    /// What is translated, in which direction.
    pub translate: TranslateConfig,
    /// The tolerance for older simulators.
    pub legacy: LegacyConfig,
}

/// The DIS network.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisConfig {
    /// `broadcast`, `multicast` or `unicast`.
    pub mode: NetMode,
    /// The UDP port of the exercise.
    pub port: u16,
    /// The local address to bind.
    pub bind_address: Ipv4Addr,
    /// The group of mode `multicast`.
    pub multicast_group: Option<Ipv4Addr>,
    /// The interface of the multicast group (`0.0.0.0`: chosen by the system).
    pub interface: Ipv4Addr,
    /// The destination of mode `broadcast`: the limited broadcast address or a directed one
    /// (`192.168.1.255`).
    pub broadcast_address: Ipv4Addr,
    /// The destinations of mode `unicast` (`host:port`).
    pub destinations: Vec<SocketAddr>,
    /// Time to live of outgoing multicast.
    pub multicast_ttl: u32,
    /// Whether this machine receives its own multicast (other DIS applications on it need it).
    pub multicast_loopback: bool,
    /// The exercise this gateway belongs to: PDUs of other exercises are ignored, PDUs sent carry it.
    pub exercise_id: u8,
    /// The DIS version of the PDUs sent: 6 (IEEE 1278.1a-1998) or 7 (IEEE 1278.1-2012).
    pub output_version: u8,
    /// Timestamps of the PDUs sent: `relative` (time past the hour of this machine's clock) or
    /// `absolute` (the same, marked as synchronized to UTC).
    pub timestamp: TimestampKind,
}

impl Default for DisConfig {
    fn default() -> Self {
        DisConfig {
            mode: NetMode::Broadcast,
            port: 3000,
            bind_address: Ipv4Addr::UNSPECIFIED,
            multicast_group: None,
            interface: Ipv4Addr::UNSPECIFIED,
            broadcast_address: Ipv4Addr::BROADCAST,
            destinations: Vec::new(),
            multicast_ttl: 1,
            multicast_loopback: true,
            exercise_id: 1,
            output_version: 7,
            timestamp: TimestampKind::Relative,
        }
    }
}

/// The kind of DIS timestamp written in the PDUs sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TimestampKind {
    /// Time past the hour, not synchronized.
    Relative,
    /// Time past the hour, synchronized to UTC.
    Absolute,
}

/// The RTI and the federation execution.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HlaConfig {
    /// The RTI address: `tcp://host:port`, `tls://`, `ws://`, `wss://`.
    pub rti: String,
    /// The federation execution to join.
    pub federation: String,
    /// The name of this federate (unique in the federation execution).
    pub federate_name: String,
    /// The type of this federate.
    pub federate_type: String,
    /// The FOM modules: files or `file:`, `http:`, `https:` URLs. They must contain the RPR FOM 2.0 classes
    /// the gateway uses (see the crate documentation).
    pub fom_modules: Vec<String>,
    /// Whether to create the federation execution with `fom_modules` when it does not exist.
    pub create_federation: bool,
    /// The password of the RTI (better given by the environment variable `MICRORTI_PASSWORD`).
    pub password: Option<String>,
    /// PEM file with the certificates the RTI certificate must chain to (`tls://`, `wss://`).
    pub tls_trust_anchors: Option<String>,
    /// Additional settings of the connection (`FED_TIMEOUT_CONNECT=3`).
    pub settings: Vec<String>,
    /// How long a service may wait for the RTI, seconds.
    pub call_timeout: f64,
    /// How long the gateway waits for the reservation of an object instance name, seconds.
    pub name_reservation_timeout: f64,
    /// Whether to join again when the federation is lost (connection lost, resigned by the RTI).
    pub reconnect: bool,
    /// How long to wait before joining again, seconds.
    pub reconnect_interval: f64,
}

impl Default for HlaConfig {
    fn default() -> Self {
        HlaConfig {
            rti: "tcp://localhost:15164".to_owned(),
            federation: "RPR".to_owned(),
            federate_name: "dis-gateway".to_owned(),
            federate_type: "microrti-dis-gateway".to_owned(),
            fom_modules: Vec::new(),
            create_federation: true,
            password: None,
            tls_trust_anchors: None,
            settings: Vec::new(),
            call_timeout: 10.0,
            name_reservation_timeout: 5.0,
            reconnect: true,
            reconnect_interval: 5.0,
        }
    }
}

/// Heartbeats and timeouts, seconds. The defaults are those of DIS 7 (heartbeat 5 s, timeout 2.4
/// heartbeats; 2 s for transmitters).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimingConfig {
    /// An entity heard on DIS and silent this long is deleted from the federation.
    pub entity_timeout: f64,
    /// A transmitter or receiver heard on DIS and silent this long is deleted from the federation.
    pub radio_timeout: f64,
    /// An entity of the federation is sent to DIS at least this often, even when it does not change.
    pub heartbeat: f64,
    /// A transmitter or receiver of the federation is sent to DIS at least this often.
    pub radio_heartbeat: f64,
    /// How long the gateway remembers the datagrams it sent, to recognize them if they come back.
    pub echo_window: f64,
    /// Period of the internal clock that drives heartbeats and timeouts.
    pub tick: f64,
    /// Period of the statistics written to the log (0: never).
    pub stats_interval: f64,
}

impl Default for TimingConfig {
    fn default() -> Self {
        TimingConfig {
            entity_timeout: 12.0,
            radio_timeout: 4.8,
            heartbeat: 5.0,
            radio_heartbeat: 2.0,
            echo_window: 5.0,
            tick: 0.1,
            stats_interval: 60.0,
        }
    }
}

/// What is translated, in which direction.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TranslateConfig {
    /// DIS to the federation.
    pub dis_to_hla: bool,
    /// The federation to DIS.
    pub hla_to_dis: bool,
    /// Entity State <-> BaseEntity and its subclasses.
    pub entities: bool,
    /// Fire and Detonation <-> WeaponFire and MunitionDetonation.
    pub warfare: bool,
    /// Transmitter, Signal, Receiver <-> RadioTransmitter, RadioSignal, RadioReceiver.
    pub radio: bool,
    /// Send to DIS the objects and interactions that a gateway brought into the federation from DIS. Off:
    /// a second gateway on the same DIS network would send everything back. On only when every gateway of
    /// the federation serves a DIS network of its own (relaying between DIS sites).
    pub relay_other_gateways: bool,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        TranslateConfig {
            dis_to_hla: true,
            hla_to_dis: true,
            entities: true,
            warfare: true,
            radio: true,
            relay_other_gateways: false,
        }
    }
}

/// The tolerance for older simulators. Each switch is described in the module `dis::legacy`.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LegacyConfig {
    /// The DIS versions accepted on input.
    pub accept_versions: Vec<u8>,
    /// Accept a PDU whose length field disagrees with the datagram when it is alone in it.
    pub lenient_length: bool,
    /// Find the next PDU of a bundle on the next 8-octet boundary when the length field leads nowhere.
    pub realign_bundles: bool,
    /// Clean up the marking text (characters after the first NUL, unprintable characters).
    pub clean_marking: bool,
    /// What to assume of particular simulators (`[[legacy.senders]]`, see `dis::legacy::SenderProfile`).
    pub senders: Vec<SenderProfile>,
}

impl Default for LegacyConfig {
    fn default() -> Self {
        LegacyConfig {
            accept_versions: vec![4, 5, 6, 7],
            lenient_length: true,
            realign_bundles: true,
            clean_marking: true,
            senders: Vec::new(),
        }
    }
}

/// A configuration that cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("cannot read the configuration file {path}: {source}")]
    Read {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not valid TOML or has an unknown key.
    #[error("invalid configuration file {path}: {source}")]
    Parse {
        /// The file.
        path: String,
        /// Why.
        source: Box<toml::de::Error>,
    },
    /// A value is out of range or keys contradict each other.
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

/// A number of seconds from the configuration as a duration.
pub fn seconds(value: f64) -> Duration {
    Duration::try_from_secs_f64(value).unwrap_or(Duration::ZERO)
}

impl Config {
    /// Reads a TOML file.
    pub fn from_file(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path)
            .map_err(|source| ConfigError::Read { path: path.display().to_string(), source })?;
        Config::from_toml(&text).map_err(|error| match error {
            ConfigError::Parse { source, .. } => {
                ConfigError::Parse { path: path.display().to_string(), source }
            }
            other => other,
        })
    }

    /// Reads TOML text.
    pub fn from_toml(text: &str) -> Result<Config, ConfigError> {
        let config: Config = toml::from_str(text)
            .map_err(|source| ConfigError::Parse { path: "(text)".to_owned(), source: Box::new(source) })?;
        Ok(config)
    }

    /// Checks the values that a type cannot check.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |message: String| Err(ConfigError::Invalid(message));
        if !matches!(self.dis.output_version, 6 | 7) {
            return invalid(format!("dis.output_version must be 6 or 7, not {}", self.dis.output_version));
        }
        match self.dis.mode {
            NetMode::Multicast => match self.dis.multicast_group {
                Some(group) if group.is_multicast() => {}
                Some(group) => {
                    return invalid(format!("dis.multicast_group {group} is not a multicast address"));
                }
                None => return invalid("dis.mode = \"multicast\" needs dis.multicast_group".to_owned()),
            },
            NetMode::Unicast if self.dis.destinations.is_empty() => {
                return invalid("dis.mode = \"unicast\" needs at least one of dis.destinations".to_owned());
            }
            _ => {}
        }
        if self.legacy.accept_versions.iter().any(|version| !(1..=7).contains(version)) {
            return invalid("legacy.accept_versions holds DIS versions 1 to 7".to_owned());
        }
        let timing = &self.timing;
        for (name, value) in [
            ("timing.entity_timeout", timing.entity_timeout),
            ("timing.radio_timeout", timing.radio_timeout),
            ("timing.heartbeat", timing.heartbeat),
            ("timing.radio_heartbeat", timing.radio_heartbeat),
            ("timing.echo_window", timing.echo_window),
            ("timing.tick", timing.tick),
            ("hla.call_timeout", self.hla.call_timeout),
            ("hla.name_reservation_timeout", self.hla.name_reservation_timeout),
            ("hla.reconnect_interval", self.hla.reconnect_interval),
        ] {
            if !(value.is_finite() && (0.001..1e6).contains(&value)) {
                return invalid(format!(
                    "{name} must be a number of seconds from 0.001 to 1000000, not {value}"
                ));
            }
        }
        if !(timing.stats_interval.is_finite() && timing.stats_interval >= 0.0) {
            return invalid("timing.stats_interval must be 0 or a positive number of seconds".to_owned());
        }
        if timing.entity_timeout <= timing.tick || timing.heartbeat <= timing.tick {
            return invalid("timing.tick must be shorter than the heartbeats and timeouts".to_owned());
        }
        if self.hla.federation.is_empty() || self.hla.federate_type.is_empty() {
            return invalid("hla.federation and hla.federate_type must not be empty".to_owned());
        }
        Ok(())
    }

    /// The network endpoint of the DIS side.
    pub fn endpoint(&self) -> Endpoint {
        let dis = &self.dis;
        let bind = SocketAddr::V4(SocketAddrV4::new(dis.bind_address, dis.port));
        let destinations = match dis.mode {
            NetMode::Broadcast => vec![SocketAddr::V4(SocketAddrV4::new(dis.broadcast_address, dis.port))],
            NetMode::Multicast => dis
                .multicast_group
                .map(|group| SocketAddr::V4(SocketAddrV4::new(group, dis.port)))
                .into_iter()
                .collect(),
            NetMode::Unicast => dis.destinations.clone(),
        };
        Endpoint {
            mode: dis.mode.clone(),
            bind,
            multicast_group: dis.multicast_group,
            interface: dis.interface,
            multicast_ttl: dis.multicast_ttl,
            multicast_loopback: dis.multicast_loopback,
            destinations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_the_default_configuration() {
        let config = Config::from_toml("").unwrap();
        assert_eq!(config, Config::default());
        config.validate().unwrap();
        assert_eq!(config.endpoint().destinations, vec!["255.255.255.255:3000".parse().unwrap()]);
    }

    #[test]
    fn the_example_file_holds_every_default() {
        let example = include_str!("../microrti-dis-gateway.example.toml");
        assert_eq!(Config::from_toml(example).unwrap(), Config::default());
    }

    #[test]
    fn unknown_keys_are_refused() {
        let error = Config::from_toml("[dis]\nexercise = 3\n").unwrap_err();
        assert!(error.to_string().contains("exercise"), "{error}");
    }

    #[test]
    fn inconsistent_values_are_refused() {
        let mut config = Config::default();
        config.dis.mode = NetMode::Multicast;
        assert!(config.validate().unwrap_err().to_string().contains("multicast_group"));
        config.dis.multicast_group = Some(Ipv4Addr::new(10, 0, 0, 1));
        assert!(config.validate().unwrap_err().to_string().contains("not a multicast address"));
        config.dis.multicast_group = Some(Ipv4Addr::new(239, 1, 2, 3));
        config.validate().unwrap();
        config.dis.output_version = 5;
        assert!(config.validate().unwrap_err().to_string().contains("output_version"));
        config.dis.output_version = 6;
        config.timing.heartbeat = -1.0;
        assert!(config.validate().unwrap_err().to_string().contains("timing.heartbeat"));
    }
}
