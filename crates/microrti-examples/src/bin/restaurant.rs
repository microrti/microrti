//! `restaurant`: the Restaurant sample FOM as a running federation. A waiter publishes, a guest
//! subscribes, and `demo` runs both and checks that the guest saw exactly what the waiter sent.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use microrti_client::embedded::{EmbeddedRti, RtiConfig};
use microrti_examples::restaurant::{
    DEFAULT_FEDERATION, Guest, GuestOptions, WaiterOptions, WallClock, check_demo, run_waiter,
};
use microrti_examples::session::{
    ANSWER_TIMEOUT, ConnectOptions, LEAVE_GRACE, Model, Session, counted, finish, print_line, shutdown_flag,
};

const ABOUT: &str = "The Restaurant sample FOM of HLA 4 as a running federation";

const LONG_ABOUT: &str = "\
The Restaurant sample FOM of IEEE 1516.2-2025 as a running federation.

The waiter registers a soda, a water, a coffee and itself (object classes Food.Drink.Soda, .Water,
.Coffee and Employee.Server), then updates their attributes and sends four interactions of the
CustomerTransactions family at a fixed pace. Values are encoded as the data types of the FOM say:
integers, floats, enumerations, strings, a fixed record and a variant record.

The guest subscribes to Food.Drink, Food.Drink.Soda, Employee.Server, CustomerTransactions and
MainCourseServed, and prints what it receives with names and decoded values. It discovers the water
and the coffee as Drink, and receives every interaction but the main course as CustomerTransactions:
an RTI delivers at the class a federate subscribed to.

`demo` runs both in one process and fails when the guest did not see exactly what the waiter sent.

The waiter and the guest leave on Ctrl-C, SIGTERM or SIGHUP. When they cannot reach the RTI any more
(the connection is being resumed) they quit two seconds after the signal without resigning; an RTI that
answers slowly is waited for. Every program quits at once on a second signal, `demo` included.

The FOM module is built into the program; the first federate creates the federation execution.";

const EXAMPLES: &str = "\
Examples:
  restaurant demo                                 a three second run on an RTI inside the process
  restaurant demo --rti tls://rti:15165 --seconds 10
                                                  the same through a running RTI
  restaurant guest --verbose                      terminal 1: watch (Ctrl-C to leave)
  restaurant waiter --period-ms 1000              terminal 2: serve once a second";

#[derive(Parser, Debug)]
#[command(name = "restaurant", version, about = ABOUT, long_about = LONG_ABOUT, after_help = EXAMPLES)]
struct Cli {
    #[command(flatten)]
    connect: ConnectOptions,

    /// Name of the federation execution
    #[arg(long, global = true, value_name = "NAME", default_value = DEFAULT_FEDERATION)]
    federation: String,

    /// How callbacks are delivered
    #[arg(long, global = true, value_enum, value_name = "MODEL", default_value_t = Model::Evoked)]
    callback_model: Model,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Register drinks and a server, update them and send interactions at a fixed pace
    Waiter {
        /// Federate name
        #[arg(long, value_name = "NAME", default_value = "Waiter")]
        name: String,
        /// Time between two rounds of updates and interactions, in milliseconds
        #[arg(
            long,
            value_name = "MILLISECONDS",
            default_value_t = 500,
            value_parser = clap::value_parser!(u64).range(1..)
        )]
        period_ms: u64,
        /// Leave after this many rounds [default: run until Ctrl-C]
        #[arg(long, value_name = "COUNT")]
        rounds: Option<u64>,
        /// Do not destroy the federation execution when leaving as the last federate
        #[arg(long)]
        keep_federation: bool,
        /// Print one line per round
        #[arg(long)]
        verbose: bool,
    },
    /// Subscribe, decode and count what the waiter sends
    Guest {
        /// Federate name
        #[arg(long, value_name = "NAME", default_value = "Guest")]
        name: String,
        /// Leave after this many seconds [default: run until Ctrl-C]
        #[arg(long, value_name = "SECONDS")]
        seconds: Option<f64>,
        /// Print every discover, reflect, interaction and remove
        #[arg(long)]
        verbose: bool,
    },
    /// Run a waiter and a guest in this process and check that the guest saw what the waiter sent
    Demo {
        /// How long the waiter serves
        #[arg(long, value_name = "SECONDS", default_value_t = 3.0)]
        seconds: f64,
        /// Time between two rounds of the waiter, in milliseconds
        #[arg(
            long,
            value_name = "MILLISECONDS",
            default_value_t = 100,
            value_parser = clap::value_parser!(u64).range(1..)
        )]
        period_ms: u64,
        /// Use the RTI at --rti instead of an RTI inside this process (implied by --rti)
        #[arg(long)]
        external: bool,
        /// Print what the guest receives
        #[arg(long)]
        verbose: bool,
    },
}

fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let mut cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    // An RTI address on the command line is the RTI the demo is meant to use.
    if let Command::Demo { external, .. } = &mut cli.command
        && matches.value_source("rti") == Some(ValueSource::CommandLine)
    {
        *external = true;
    }
    finish("restaurant", run(&cli))
}

/// A duration given in seconds on the command line.
fn seconds(value: f64) -> Result<Duration> {
    Duration::try_from_secs_f64(value).map_err(|_| anyhow!("`{value}` is not a number of seconds"))
}

fn run(cli: &Cli) -> Result<()> {
    let model = cli.callback_model.into();
    match &cli.command {
        Command::Waiter { name, period_ms, rounds, keep_federation, verbose } => {
            let stop = shutdown_flag("restaurant", Some(LEAVE_GRACE))?;
            let session = cli.connect.connect(model)?;
            let options = WaiterOptions {
                federation: cli.federation.clone(),
                name: name.clone(),
                rounds: *rounds,
                keep_federation: *keep_federation,
                verbose: *verbose,
            };
            let mut pacing = WallClock::new(Duration::from_millis(*period_ms));
            let outcome = run_waiter(&session, &options, &mut pacing, &stop);
            // Disconnects, also after the RTI resigned the waiter (4.13).
            session.end(outcome).map(drop)
        }
        Command::Guest { name, seconds: limit, verbose } => {
            let limit = limit.map(seconds).transpose()?;
            let stop = shutdown_flag("restaurant", Some(LEAVE_GRACE))?;
            let session = cli.connect.connect(model)?;
            let options =
                GuestOptions { federation: cli.federation.clone(), name: name.clone(), verbose: *verbose };
            let outcome = (|| {
                let mut guest = Guest::join(&session, options)?;
                let start = Instant::now();
                while !stop.load(Ordering::SeqCst) && limit.is_none_or(|limit| start.elapsed() < limit) {
                    guest.poll(Duration::from_millis(50))?;
                }
                guest.leave().map(drop)
            })();
            // Disconnects, also after the RTI resigned the guest (4.13).
            session.end(outcome)
        }
        Command::Demo { seconds: duration, period_ms, external, verbose } => {
            demo(cli, seconds(*duration)?, Duration::from_millis(*period_ms), *external, *verbose)
        }
    }
}

fn demo(cli: &Cli, duration: Duration, period: Duration, external: bool, verbose: bool) -> Result<()> {
    // The demo stops itself and may still be waiting for the last values when a signal comes: only a
    // second signal ends it without leaving.
    let stop = shutdown_flag("restaurant", None)?;
    let model = cli.callback_model.into();
    let embedded = (!external).then(|| EmbeddedRti::new(RtiConfig::default()));
    let connect = || -> Result<Session> {
        match &embedded {
            Some(rti) => cli.connect.connect_with(rti.ambassador(), model),
            None => cli.connect.connect(model),
        }
    };
    let place = if external { cli.connect.rti.as_str() } else { "an RTI inside this process" };
    print_line(format!(
        "demo: {} s on {place}, one round every {} ms",
        duration.as_secs_f64(),
        period.as_millis()
    ))?;

    // The guest subscribes before the waiter joins: it must then see everything the waiter does.
    let guest_session = connect()?;
    let guest_options =
        GuestOptions { federation: cli.federation.clone(), name: "Guest".to_owned(), verbose };
    let mut guest = Guest::join(&guest_session, guest_options)?;

    let waiter_session = connect()?;
    let waiter_stop = Arc::clone(&stop);
    let waiter_options = WaiterOptions {
        federation: cli.federation.clone(),
        name: "Waiter".to_owned(),
        rounds: None,
        keep_federation: true,
        verbose: false,
    };
    let waiter = std::thread::spawn(move || {
        let mut pacing = WallClock::new(period);
        let outcome = run_waiter(&waiter_session, &waiter_options, &mut pacing, &waiter_stop);
        waiter_session.end(outcome)
    });

    let end = Instant::now() + duration;
    while !waiter.is_finished() {
        if Instant::now() >= end {
            stop.store(true, Ordering::SeqCst);
        }
        guest.poll(Duration::from_millis(20))?;
    }
    let sent = waiter.join().map_err(|_| anyhow!("the waiter thread panicked"))??;

    // What the waiter sent last may still be on its way to the guest.
    let patience = Instant::now() + ANSWER_TIMEOUT;
    while !check_demo(&sent, guest.report()).is_empty() && Instant::now() < patience {
        guest.poll(Duration::from_millis(20))?;
    }
    let seen = guest.leave()?;
    guest_session.disconnect()?;

    let interactions: u64 = sent.interactions.values().sum();
    print_line(format!(
        "demo: the waiter did {}: {}, {}, {}",
        counted(sent.rounds, "round", "rounds"),
        counted(sent.objects.len() as u64, "object instance", "object instances"),
        counted(sent.updates, "update", "updates"),
        counted(interactions, "interaction", "interactions"),
    ))?;
    print_line(format!("demo: the guest saw {}", seen.summary()))?;
    let problems = check_demo(&sent, &seen);
    if sent.rounds == 0 {
        bail!("the waiter did not complete a single round: nothing was checked");
    }
    if problems.is_empty() {
        return print_line(
            "demo: PASS: the guest saw everything the waiter sent, once, with the values sent",
        );
    }
    for problem in &problems {
        print_line(format!("demo: MISMATCH: {problem}"))?;
    }
    let differences = counted(problems.len() as u64, "difference", "differences");
    bail!("the guest did not see what the waiter sent ({differences})")
}
