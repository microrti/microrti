//! `microrti-dis-gateway`: the gateway between a DIS network and an HLA 4 federation, with its tools.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use microrti_dis_gateway::app::{Gateway, network_ambassadors};
use microrti_dis_gateway::config::Config;
use microrti_dis_gateway::net::{Endpoint, NetMode};
use microrti_dis_gateway::tools::{dump, inject};
use tracing_subscriber::EnvFilter;

const EXAMPLE_CONFIG: &str = include_str!("../microrti-dis-gateway.example.toml");

const ABOUT: &str = "A gateway between a DIS network (IEEE 1278.1, versions 6 and 7) and an HLA 4 federation \
                     using the RPR FOM 2.0";

const EXAMPLES: &str = "\
Examples:
  microrti --listen tcp://127.0.0.1:15164                  start an RTI (another terminal)
  microrti-dis-gateway run --fom RPR-Base_v2.0.xml ...      join federation RPR, DIS broadcast on port 3000
  microrti-dis-gateway run --config gateway.toml           everything from a file
  microrti-dis-gateway example-config > gateway.toml       a commented file with every key
  microrti-dis-gateway inject --to 127.0.0.1:3000          DIS test traffic for 10 seconds
  microrti-dis-gateway dump --port 3000                    show the DIS traffic of an exercise

The log level follows RUST_LOG (for example RUST_LOG=microrti_dis_gateway=debug) or --log.";

#[derive(Parser, Debug)]
#[command(name = "microrti-dis-gateway", version, about = ABOUT, after_help = EXAMPLES)]
struct Cli {
    /// Log filter, such as info, debug or microrti_dis_gateway=debug (default: RUST_LOG, else info)
    #[arg(long, global = true, value_name = "FILTER")]
    log: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the gateway
    Run(RunArgs),
    /// Send DIS test traffic: moving entities, fire and detonations, a talking radio
    Inject(InjectArgs),
    /// Show the DIS traffic of an exercise, one line per PDU
    Dump(DumpArgs),
    /// Print a configuration file with every key and its default value
    ExampleConfig,
    /// Check a configuration (file and options) and print it as the gateway would use it
    CheckConfig(RunArgs),
    /// Print a FOM module with the RPR FOM 2.0 names the gateway uses, every value opaque: for trying the
    /// gateway without the RPR FOM files (federates using the real RPR FOM cannot join the same federation)
    TestFom,
}

#[derive(Args, Debug)]
struct RunArgs {
    /// Configuration file (TOML); options below override it
    #[arg(long, short, value_name = "FILE")]
    config: Option<PathBuf>,
    /// RTI address (hla.rti)
    #[arg(long, value_name = "URL")]
    rti: Option<String>,
    /// Federation execution (hla.federation)
    #[arg(long, value_name = "NAME")]
    federation: Option<String>,
    /// Federate name (hla.federate_name)
    #[arg(long, value_name = "NAME")]
    federate_name: Option<String>,
    /// FOM module, file or URL (hla.fom_modules; may be repeated, replaces the file's list)
    #[arg(long = "fom", value_name = "FILE|URL")]
    fom: Vec<String>,
    /// RTI password (hla.password)
    #[arg(long, value_name = "PASSWORD", env = "MICRORTI_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// Do not create the federation execution (hla.create_federation = false)
    #[arg(long)]
    no_create: bool,
    /// Exercise (dis.exercise_id)
    #[arg(long, value_name = "ID")]
    exercise: Option<u8>,
    /// UDP port (dis.port)
    #[arg(long, value_name = "PORT")]
    port: Option<u16>,
    /// Multicast group: switches to mode multicast (dis.multicast_group)
    #[arg(long, value_name = "GROUP")]
    multicast: Option<Ipv4Addr>,
    /// Broadcast address: switches to mode broadcast (dis.broadcast_address)
    #[arg(long, value_name = "ADDRESS")]
    broadcast: Option<Ipv4Addr>,
    /// Unicast destination host:port: switches to mode unicast (dis.destinations; may be repeated)
    #[arg(long = "unicast", value_name = "HOST:PORT")]
    unicast: Vec<SocketAddr>,
    /// Interface of the multicast group (dis.interface)
    #[arg(long, value_name = "ADDRESS")]
    interface: Option<Ipv4Addr>,
    /// DIS version of the PDUs sent, 6 or 7 (dis.output_version)
    #[arg(long, value_name = "VERSION")]
    output_version: Option<u8>,
}

impl RunArgs {
    fn config(&self) -> Result<Config> {
        let mut config = match &self.config {
            Some(path) => Config::from_file(path)?,
            None => Config::default(),
        };
        let hla = &mut config.hla;
        if let Some(rti) = &self.rti {
            hla.rti = rti.clone();
        }
        if let Some(federation) = &self.federation {
            hla.federation = federation.clone();
        }
        if let Some(name) = &self.federate_name {
            hla.federate_name = name.clone();
        }
        if !self.fom.is_empty() {
            hla.fom_modules = self.fom.clone();
        }
        if self.password.is_some() {
            hla.password = self.password.clone();
        }
        if self.no_create {
            hla.create_federation = false;
        }
        let dis = &mut config.dis;
        if let Some(exercise) = self.exercise {
            dis.exercise_id = exercise;
        }
        if let Some(port) = self.port {
            dis.port = port;
        }
        if let Some(group) = self.multicast {
            dis.mode = NetMode::Multicast;
            dis.multicast_group = Some(group);
        }
        if let Some(address) = self.broadcast {
            dis.mode = NetMode::Broadcast;
            dis.broadcast_address = address;
        }
        if !self.unicast.is_empty() {
            dis.mode = NetMode::Unicast;
            dis.destinations = self.unicast.clone();
        }
        if let Some(interface) = self.interface {
            dis.interface = interface;
        }
        if let Some(version) = self.output_version {
            dis.output_version = version;
        }
        config.validate()?;
        Ok(config)
    }
}

#[derive(Args, Debug)]
struct InjectArgs {
    /// Destination host:port (may be repeated)
    #[arg(long, value_name = "HOST:PORT", default_value = "127.0.0.1:3000")]
    to: Vec<SocketAddr>,
    /// The destinations are broadcast addresses
    #[arg(long)]
    broadcast: bool,
    /// Exercise
    #[arg(long, default_value_t = 1)]
    exercise: u8,
    /// DIS version of the PDUs, 6 or 7
    #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(u8).range(6..=7))]
    dis_version: u8,
    /// Site number of the entities
    #[arg(long, default_value_t = 10)]
    site: u16,
    /// Application number of the entities
    #[arg(long, default_value_t = 20)]
    application: u16,
    /// Number of entities
    #[arg(long, default_value_t = 4)]
    entities: u16,
    /// Entity States per second and per entity
    #[arg(long, default_value_t = 1.0)]
    rate: f64,
    /// Seconds to run (0: until Ctrl-C)
    #[arg(long, default_value_t = 10.0)]
    duration: f64,
    /// Centre of the circles, LAT,LON in degrees
    #[arg(long, value_name = "LAT,LON", default_value = "35.0,-40.0", value_parser = parse_center)]
    center: (f64, f64),
    /// Radius of the circles, metres
    #[arg(long, default_value_t = 500.0)]
    radius: f64,
    /// No Fire and Detonation
    #[arg(long)]
    no_warfare: bool,
    /// No Transmitter, Signal and Receiver
    #[arg(long)]
    no_radio: bool,
    /// Add the faults of older simulators (DIS 5 headers, wrong lengths, padded bundles, rare PDUs)
    #[arg(long)]
    legacy: bool,
    /// Bundle the Entity States of each round into one datagram
    #[arg(long)]
    bundle: bool,
    /// Stop without deactivating the entities (receivers must time them out)
    #[arg(long)]
    vanish: bool,
}

fn parse_center(text: &str) -> Result<(f64, f64), String> {
    let (lat, lon) = text.split_once(',').ok_or("expected LAT,LON")?;
    let lat: f64 = lat.trim().parse().map_err(|error| format!("latitude: {error}"))?;
    let lon: f64 = lon.trim().parse().map_err(|error| format!("longitude: {error}"))?;
    if !(-89.0..=89.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err("latitude in [-89, 89], longitude in [-180, 180]".to_owned());
    }
    Ok((lat, lon))
}

#[derive(Args, Debug)]
struct DumpArgs {
    /// UDP port
    #[arg(long, default_value_t = 3000)]
    port: u16,
    /// Multicast group to join
    #[arg(long, value_name = "GROUP")]
    multicast: Option<Ipv4Addr>,
    /// Interface of the multicast group
    #[arg(long, value_name = "ADDRESS", default_value = "0.0.0.0")]
    interface: Ipv4Addr,
    /// Only this exercise
    #[arg(long)]
    exercise: Option<u8>,
}

fn init_log(filter: Option<&str>) {
    let filter = match filter {
        Some(filter) => EnvFilter::new(filter),
        None => EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
    };
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init();
}

/// Completes at Ctrl-C (or, on Unix, SIGTERM).
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run(command: Command) -> Result<()> {
    match command {
        Command::Run(args) => {
            let config = args.config()?;
            let gateway = Gateway::start(config, network_ambassadors()).await?;
            gateway.run(stop_signal()).await?;
            Ok(())
        }
        Command::Inject(args) => {
            let options = inject::InjectOptions {
                destinations: args.to,
                broadcast: args.broadcast,
                exercise: args.exercise,
                version: args.dis_version,
                site: args.site,
                application: args.application,
                entities: args.entities,
                rate: args.rate,
                duration: args.duration,
                center: args.center,
                radius: args.radius,
                warfare: !args.no_warfare,
                radio: !args.no_radio,
                legacy: args.legacy,
                bundle: args.bundle,
                vanish: args.vanish,
            };
            let report = inject::inject(&options, stop_signal()).await?;
            println!("sent {} PDUs in {} datagrams", report.pdus, report.datagrams);
            Ok(())
        }
        Command::Dump(args) => {
            let bind = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, args.port));
            let mut endpoint = Endpoint::broadcast(args.port);
            endpoint.bind = bind;
            if let Some(group) = args.multicast {
                endpoint.mode = NetMode::Multicast;
                endpoint.multicast_group = Some(group);
                endpoint.interface = args.interface;
            }
            dump::dump(&endpoint, args.exercise, stop_signal()).await
        }
        Command::TestFom => {
            print!("{}", microrti_dis_gateway::rpr::names::test_fom_module());
            Ok(())
        }
        Command::ExampleConfig => {
            print!("{EXAMPLE_CONFIG}");
            Ok(())
        }
        Command::CheckConfig(args) => {
            let config = args.config()?;
            let mut shown = config.clone();
            if shown.hla.password.is_some() {
                shown.hla.password = Some("(hidden)".to_owned());
            }
            print!("{}", toml::to_string_pretty(&shown).context("cannot print the configuration")?);
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_log(cli.log.as_deref());
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("microrti-dis-gateway: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli.command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("microrti-dis-gateway: {error:#}");
            ExitCode::FAILURE
        }
    }
}
