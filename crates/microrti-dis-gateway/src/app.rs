//! The running gateway: the DIS socket, the federate and the core, driven by one tokio task.
//!
//! The core ([`Bridge`]) is fed from three sources, one at a time: datagrams from the socket, events from
//! the federate, and a periodic tick. What it produces is sent at once: PDUs on the socket, commands to
//! the federate's worker. When the federate loses its link to the RTI the core deactivates the
//! federation's objects on DIS, and the gateway joins again after `hla.reconnect_interval` (unless
//! reconnection is off); the DIS objects are then registered again.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use microrti_client::{Credentials, RtiAmbassador, RtiConfiguration};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::bridge::{Bridge, BridgeConfig, Moment, Output, Stats};
use crate::config::{Config, seconds};
use crate::hla::{EventSender, Federate, FromHla, JoinOptions, fom_module};
use crate::net::describe;

/// Makes the RTI ambassador of each connection: [`RtiAmbassador::new`] for a networked RTI, an
/// embedded RTI's ambassador in tests.
pub type AmbassadorFactory = Arc<dyn Fn() -> RtiAmbassador + Send + Sync>;

/// The factory of networked RTI ambassadors.
pub fn network_ambassadors() -> AmbassadorFactory {
    Arc::new(RtiAmbassador::new)
}

/// How the federate connects and joins, from the configuration.
pub fn join_options(config: &Config) -> JoinOptions {
    let hla = &config.hla;
    let mut settings = String::new();
    if let Some(anchors) = &hla.tls_trust_anchors {
        settings.push_str(&format!("TLS_TRUST_ANCHORS={anchors}\n"));
    }
    for setting in &hla.settings {
        settings.push_str(setting);
        settings.push('\n');
    }
    JoinOptions {
        configuration: Some(
            RtiConfiguration::new().with_rti_address(hla.rti.clone()).with_additional_settings(settings),
        ),
        credentials: hla.password.as_deref().map(Credentials::plain_text_password),
        federation: hla.federation.clone(),
        federate_name: hla.federate_name.clone(),
        federate_type: hla.federate_type.clone(),
        fom_modules: hla.fom_modules.iter().map(|module| fom_module(module)).collect(),
        create: hla.create_federation,
        name_reservation_timeout: seconds(hla.name_reservation_timeout),
        call_timeout: seconds(hla.call_timeout),
    }
}

async fn start_federate(
    factory: AmbassadorFactory,
    options: JoinOptions,
    events: EventSender,
) -> Result<Federate> {
    tokio::task::spawn_blocking(move || {
        let rti = factory().with_call_timeout(Some(options.call_timeout));
        Federate::start(rti, &options, events)
    })
    .await
    .context("the connection task failed")?
}

/// The gateway, its socket open and its federate joined.
pub struct Gateway {
    config: Config,
    bridge: Bridge,
    socket: UdpSocket,
    destinations: Vec<SocketAddr>,
    factory: AmbassadorFactory,
    options: JoinOptions,
    federate: Option<Federate>,
    events: EventSender,
    incoming: UnboundedReceiver<FromHla>,
}

impl std::fmt::Debug for Gateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway").field("destinations", &self.destinations).finish_non_exhaustive()
    }
}

impl Gateway {
    /// Opens the DIS socket and joins the federation. Fails when either cannot be done: at start-up a
    /// configuration error is better reported than retried.
    pub async fn start(config: Config, factory: AmbassadorFactory) -> Result<Gateway> {
        config.validate()?;
        let endpoint = config.endpoint();
        let socket = endpoint
            .open()
            .with_context(|| format!("cannot open the DIS socket ({})", describe(&endpoint)))?;
        let (events, incoming) = unbounded_channel();
        let options = join_options(&config);
        let federate = start_federate(Arc::clone(&factory), options.clone(), events.clone()).await?;
        info!(
            dis = describe(&endpoint),
            exercise = config.dis.exercise_id,
            output_version = config.dis.output_version,
            rti = config.hla.rti,
            federation = config.hla.federation,
            federate = config.hla.federate_name,
            "gateway started"
        );
        let mut bridge = Bridge::new(BridgeConfig::from_config(&config));
        bridge.hla_connected(Moment::current());
        Ok(Gateway {
            destinations: endpoint.destinations.clone(),
            config,
            bridge,
            socket,
            factory,
            options,
            federate: Some(federate),
            events,
            incoming,
        })
    }

    /// The local address of the DIS socket.
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.local_addr()?)
    }

    /// Runs until `shutdown` completes, then deactivates the federation's objects on DIS, resigns and
    /// disconnects. Returns the counters.
    pub async fn run(mut self, shutdown: impl Future<Output = ()>) -> Result<Stats> {
        let mut buffer = vec![0u8; 65_536];
        let mut tick = tokio::time::interval(seconds(self.config.timing.tick));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let stats_period = seconds(self.config.timing.stats_interval);
        let mut stats_tick = tokio::time::interval(if stats_period.is_zero() {
            Duration::from_secs(3600)
        } else {
            stats_period
        });
        stats_tick.tick().await;
        // The joining in progress, with the channel of its session: it replaces the current one only when
        // the federate is there, so that what the new session says first (discoveries) is not lost.
        let mut reconnecting: Option<(JoinHandle<Result<Federate>>, UnboundedReceiver<FromHla>)> = None;
        let mut reconnect_at: Option<tokio::time::Instant> = None;
        let mut send_failures = 0u64;
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                received = self.socket.recv_from(&mut buffer) => match received {
                    Ok((length, source)) => {
                        self.bridge.on_datagram(&buffer[..length], source, Moment::current());
                    }
                    Err(error) => debug!("receive error on the DIS socket: {error}"),
                },
                Some(message) = self.incoming.recv() => match message {
                    FromHla::Event(event) => self.bridge.on_hla(event, Moment::current()),
                    FromHla::Lost(reason) => {
                        warn!("the federation is lost: {reason}");
                        self.bridge.hla_lost(Moment::current());
                        if let Some(federate) = self.federate.take() {
                            tokio::task::spawn_blocking(move || federate.stop(false));
                        }
                        if !self.config.hla.reconnect {
                            self.flush(&mut send_failures).await;
                            bail!("the federation is lost ({reason}) and hla.reconnect is off");
                        }
                        reconnect_at = Some(tokio::time::Instant::now() + seconds(self.config.hla.reconnect_interval));
                    }
                },
                _ = tick.tick() => {
                    self.bridge.on_tick(Moment::current());
                    if let Some(at) = reconnect_at && tokio::time::Instant::now() >= at && reconnecting.is_none() {
                        reconnect_at = None;
                        info!(rti = self.config.hla.rti, "joining the federation again");
                        // A fresh channel: events of the lost session must not reach the new one.
                        let (events, incoming) = unbounded_channel();
                        let task = tokio::spawn(start_federate(Arc::clone(&self.factory), self.options.clone(), events.clone()));
                        self.events = events;
                        reconnecting = Some((task, incoming));
                    }
                    if reconnecting.as_ref().is_some_and(|(task, _)| task.is_finished())
                        && let Some((task, incoming)) = reconnecting.take()
                    {
                        match task.await {
                            Ok(Ok(federate)) => {
                                info!("joined the federation again");
                                self.federate = Some(federate);
                                self.incoming = incoming;
                                self.bridge.hla_connected(Moment::current());
                            }
                            Ok(Err(error)) => {
                                warn!("cannot join the federation again: {error:#}");
                                reconnect_at = Some(tokio::time::Instant::now() + seconds(self.config.hla.reconnect_interval));
                            }
                            Err(error) => warn!("the reconnection task failed: {error}"),
                        }
                    }
                },
                _ = stats_tick.tick(), if !stats_period.is_zero() => {
                    let (dis, federation) = self.bridge.object_counts();
                    let backlog = self.federate.as_ref().map_or(0, Federate::backlog);
                    info!(dis_objects = dis, federation_objects = federation, backlog, "{}", self.bridge.stats());
                },
            }
            self.flush(&mut send_failures).await;
        }
        info!("stopping: the federation's objects leave DIS, the DIS objects leave the federation");
        self.bridge.shutdown(Moment::current());
        self.flush(&mut send_failures).await;
        if let Some(federate) = self.federate.take() {
            let destroy = self.config.hla.create_federation;
            let stopped = tokio::task::spawn_blocking(move || federate.stop(destroy)).await;
            match stopped {
                Ok(Ok(())) => {}
                Ok(Err(error)) => warn!("leaving the federation: {error:#}"),
                Err(error) => warn!("leaving the federation: {error}"),
            }
        }
        let stats = self.bridge.stats().clone();
        info!("{stats}");
        Ok(stats)
    }

    /// Sends what the core produced.
    async fn flush(&mut self, failures: &mut u64) {
        for output in self.bridge.drain() {
            match output {
                Output::Dis(octets) => {
                    for destination in &self.destinations {
                        if let Err(error) = self.socket.send_to(&octets, destination).await {
                            *failures += 1;
                            if *failures <= 10 || failures.is_multiple_of(1000) {
                                warn!(%destination, failures, "cannot send a PDU: {error}");
                            }
                        }
                    }
                }
                Output::Hla(command) => {
                    if let Some(federate) = &self.federate {
                        federate.send(command);
                    }
                }
            }
        }
    }
}
