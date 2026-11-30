//! `microrti-cli`: an operator tool for a running HLA 4 RTI.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use microrti_client::{
    Bytes, Callback, CallbackModel, ExceptionKind, ParameterHandleValueMap, ResignAction, RtiAmbassador,
};
use microrti_examples::model::{FomModel, split_assignment};
use microrti_examples::observer::Observer;
use microrti_examples::session::{
    ANSWER_TIMEOUT, ConnectOptions, Session, finish, print_line, shutdown_flag,
};
use serde_json::json;

const ABOUT: &str = "Operator tool for an HLA 4 RTI: list, inspect, monitor and poke federation executions";

const LONG_ABOUT: &str = "\
Operator tool for an HLA 4 (IEEE 1516.1-2025) RTI, speaking the standard Federate Protocol.

  list      the federation executions with their logical time representation
  members   the federates joined to a federation execution
  destroy   destroy a federation execution without joined federates
  monitor   join as an observer and print every discover, reflect, interaction and remove
  send      join, send one interaction and resign
  ping      connect and disconnect; the exit status tells whether the RTI answers

Exit status: 0 success, 1 failure (the reason is on the standard error), 2 wrong command line.

FOM MODULES. The RTI moves attribute and parameter values as opaque octets. To show them decoded, and
to encode what `send` is given, `monitor` and `send` need the FOM modules of the federation execution:
pass every module file with --fom (the standard MIM is built in). Reading the current FDD from the RTI
itself, through the MOM attribute HLAcurrentFDD, will replace this when the RTI provides the MOM.

VALUES. `send` takes parameters as NAME=VALUE. VALUE is JSON or plain text:
  numbers                3, 12.5               integer and float data types
  true, false                                  HLAboolean
  plain text, \"quoted\"   hello, \"42\"           strings (plain text that is not JSON is a string)
  an enumerator          Cola, 101             by name or by number
  a JSON array           [\"salt\",\"pepper\"]     arrays
  a JSON object          {\"EntreeOk\":true,\"Veggy1Ok\":false,\"Veggy2Ok\":true}
                                               fixed records, fields in any order
  {\"$variant\":{\"discriminant\":{\"name\":\"Trainee\"},\"value\":true}}
                                               variant records
  {\"$bytes\":\"0a0b\"}                            opaque octets
`monitor --json` prints values in the same shapes; an enumerator is
{\"$enum\":{\"name\":\"Cola\",\"value\":101}} and octets that cannot be decoded are
{\"$raw\":\"<hex>\",\"$error\":\"<reason>\"}.";

const EXAMPLES: &str = "\
Examples:
  microrti-cli list
  microrti-cli --rti tls://rti.example --tls-trust-anchors ca.pem --password secret members Restaurant
  microrti-cli monitor Restaurant --fom fom/RestaurantFOMmodule-2025.xml
  microrti-cli monitor Restaurant --fom fom/RestaurantFOMmodule-2025.xml --class Food.Drink --json
  microrti-cli send Restaurant CustomerTransactions.FoodServed.MainCourseServed \\
      --fom fom/RestaurantFOMmodule-2025.xml TimelinessOk=true \\
      'TemperatureOk={\"EntreeOk\":true,\"Veggy1Ok\":true,\"Veggy2Ok\":false}'
  microrti-cli ping --rti ws://rti.example:8080 && echo the RTI is up";

#[derive(Parser, Debug)]
#[command(name = "microrti-cli", version, about = ABOUT, long_about = LONG_ABOUT, after_help = EXAMPLES)]
struct Cli {
    #[command(flatten)]
    connect: ConnectOptions,

    /// Print one JSON object per line instead of text
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// List the federation executions of the RTI with their logical time representation
    List,
    /// List the federates joined to a federation execution, with their federate type
    Members {
        /// Name of the federation execution
        federation: String,
    },
    /// Destroy a federation execution that has no joined federates
    Destroy {
        /// Name of the federation execution
        federation: String,
    },
    /// Join as an observer and print every discover, reflect, interaction and remove, decoded
    Monitor(MonitorArgs),
    /// Join, send one interaction and resign
    Send(SendArgs),
    /// Connect and disconnect; prints how long the RTI takes to answer
    Ping {
        /// Number of connections to make
        #[arg(long, value_name = "COUNT", default_value_t = 1)]
        count: u32,
    },
}

#[derive(Args, Debug)]
struct MonitorArgs {
    /// Name of the federation execution
    federation: String,

    /// FOM module file of the federation execution (repeat for every module; the MIM is built in)
    #[arg(long, value_name = "FILE")]
    fom: Vec<PathBuf>,

    /// Subscribe to this object class or interaction class only (may be repeated); the leading
    /// HLAobjectRoot. or HLAinteractionRoot. is optional. Subclasses are received as this class
    /// [default: every class of the FOM modules, each as itself]
    #[arg(long, value_name = "NAME")]
    class: Vec<String>,

    /// Also subscribe to the classes of the Management Object Model (HLAmanager) and to the two roots
    #[arg(long)]
    mom: bool,

    /// Federate name of the observer [default: chosen by the RTI]
    #[arg(long, value_name = "NAME")]
    name: Option<String>,

    /// Stop after this many seconds [default: run until Ctrl-C]
    #[arg(long, value_name = "SECONDS")]
    seconds: Option<f64>,

    /// Stop after this many events
    #[arg(long, value_name = "COUNT")]
    events: Option<u64>,
}

#[derive(Args, Debug)]
struct SendArgs {
    /// Name of the federation execution
    federation: String,

    /// Name of the interaction class; the leading HLAinteractionRoot. is optional
    class: String,

    /// Parameters as NAME=VALUE (see VALUES in --help)
    #[arg(value_name = "NAME=VALUE")]
    parameters: Vec<String>,

    /// FOM module file of the federation execution, needed to encode parameters (repeat for every
    /// module)
    #[arg(long, value_name = "FILE")]
    fom: Vec<PathBuf>,

    /// User-supplied tag of the interaction
    #[arg(long, value_name = "TEXT", default_value = "")]
    tag: String,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let outcome = match &cli.command {
        Command::List => list(&cli),
        Command::Members { federation } => members(&cli, federation),
        Command::Destroy { federation } => destroy(&cli, federation),
        Command::Monitor(arguments) => monitor(&cli, arguments),
        Command::Send(arguments) => send(&cli, arguments),
        Command::Ping { count } => ping(&cli, *count),
    };
    finish("microrti-cli", outcome)
}

fn list(cli: &Cli) -> Result<()> {
    let session = cli.connect.connect(CallbackModel::Evoked)?;
    session.rti.list_federation_executions().context("List Federation Executions")?;
    let report =
        session.wait_for(
            "report of the federation executions",
            ANSWER_TIMEOUT,
            |callback| match callback {
                Callback::ReportFederationExecutions { report } => Some(report.clone()),
                _ => None,
            },
        )?;
    session.disconnect()?;
    for execution in &report {
        let (name, time) =
            (&execution.federation_execution_name, &execution.logical_time_implementation_name);
        if cli.json {
            print_line(json!({ "federation": name, "time": time }))?;
        } else {
            print_line(format!("{name}\t{time}"))?;
        }
    }
    if report.is_empty() && !cli.json {
        eprintln!("microrti-cli: the RTI at {} has no federation executions", cli.connect.rti);
    }
    Ok(())
}

fn members(cli: &Cli, federation: &str) -> Result<()> {
    let session = cli.connect.connect(CallbackModel::Evoked)?;
    session.rti.list_federation_execution_members(federation).context("List Federation Execution Members")?;
    let report =
        session.wait_for("report of the federation execution members", ANSWER_TIMEOUT, |callback| {
            match callback {
                Callback::ReportFederationExecutionMembers { federation_name, report }
                    if federation_name == federation =>
                {
                    Some(Some(report.clone()))
                }
                Callback::ReportFederationExecutionDoesNotExist { federation_name }
                    if federation_name == federation =>
                {
                    Some(None)
                }
                _ => None,
            }
        })?;
    session.disconnect()?;
    let Some(report) = report else {
        bail!("federation execution {federation} does not exist at {}", cli.connect.rti);
    };
    for member in &report {
        if cli.json {
            let (name, kind) = (&member.federate_name, &member.federate_type);
            print_line(json!({ "federation": federation, "federate": name, "type": kind }))?;
        } else {
            print_line(format!("{}\t{}", member.federate_name, member.federate_type))?;
        }
    }
    if report.is_empty() && !cli.json {
        eprintln!("microrti-cli: federation execution {federation} has no joined federates");
    }
    Ok(())
}

fn destroy(cli: &Cli, federation: &str) -> Result<()> {
    let session = cli.connect.connect(CallbackModel::Evoked)?;
    let destroyed = session.rti.destroy_federation_execution(federation);
    session.disconnect()?;
    match destroyed {
        Ok(()) if cli.json => print_line(json!({ "federation": federation, "destroyed": true })),
        Ok(()) => print_line(format!("federation execution {federation} destroyed")),
        Err(error) if error.kind == ExceptionKind::FederatesCurrentlyJoined => {
            Err(anyhow!(error).context(format!(
                "federation execution {federation} still has joined federates (see `members {federation}`)"
            )))
        }
        Err(error) => {
            Err(anyhow!(error).context(format!("cannot destroy federation execution {federation}")))
        }
    }
}

/// Joins as a federate of type `microrti-cli`.
fn join(session: &Session, federation: &str, name: Option<&str>) -> Result<()> {
    let joined = match name {
        Some(name) => session.rti.join_federation_execution_with_name(name, "microrti-cli", federation),
        None => session.rti.join_federation_execution("microrti-cli", federation),
    };
    joined.map(|_| ()).with_context(|| format!("cannot join federation execution {federation}"))
}

/// Resigns and disconnects after `outcome`; the first failure is the one reported.
fn leave(session: Session, outcome: Result<()>) -> Result<()> {
    let resigned = session.rti.resign_federation_execution(ResignAction::NoAction);
    outcome?;
    resigned.context("Resign Federation Execution")?;
    session.disconnect()
}

const NEEDS_FOM: &str = "give the FOM modules of the federation execution with --fom FILE (reading the \
                         current FDD from the RTI, through the MOM attribute HLAcurrentFDD, is not \
                         possible yet)";

/// The object classes and interaction classes to subscribe to, by fully qualified name.
fn selection(model: &FomModel, arguments: &MonitorArgs) -> Result<(Vec<String>, Vec<String>)> {
    let fdd = model.fdd();
    let (mut object_classes, mut interaction_classes) = (Vec::new(), Vec::new());
    if arguments.class.is_empty() {
        // Every class is subscribed, so each instance and interaction arrives as its own class. The roots
        // would only catch what belongs to the MOM.
        let wanted = |name: &str, root: bool| arguments.mom || !(root || name.contains(".HLAmanager"));
        for class in fdd.object_classes() {
            if wanted(&class.qualified_name, class.id == fdd.object_root()) {
                object_classes.push(class.qualified_name.clone());
            }
        }
        for class in fdd.interaction_classes() {
            if wanted(&class.qualified_name, class.id == fdd.interaction_root()) {
                interaction_classes.push(class.qualified_name.clone());
            }
        }
    }
    for name in &arguments.class {
        let object_class = fdd.object_class_by_name(name).and_then(|id| fdd.object_class_name(id));
        let interaction_class =
            fdd.interaction_class_by_name(name).and_then(|id| fdd.interaction_class_name(id));
        if object_class.is_none() && interaction_class.is_none() {
            bail!("the FOM modules given define no object class and no interaction class named {name}");
        }
        object_classes.extend(object_class.map(str::to_owned));
        interaction_classes.extend(interaction_class.map(str::to_owned));
    }
    if object_classes.is_empty() && interaction_classes.is_empty() {
        bail!("the FOM modules given define no class to subscribe to");
    }
    // Subclasses first. An object instance that exists already is discovered by the first subscription
    // that covers it and keeps that class afterwards (6.9): subscribing to Employee before
    // Employee.Server would show a server as an Employee for good.
    let depth = |name: &String| std::cmp::Reverse(name.matches('.').count());
    object_classes.sort_by_key(depth);
    interaction_classes.sort_by_key(depth);
    Ok((object_classes, interaction_classes))
}

fn monitor(cli: &Cli, arguments: &MonitorArgs) -> Result<()> {
    if arguments.fom.is_empty() {
        bail!("monitor names and decodes what it receives with the FOM: {NEEDS_FOM}");
    }
    let limit = match arguments.seconds {
        Some(seconds) => Some(
            Duration::try_from_secs_f64(seconds)
                .map_err(|_| anyhow!("`{seconds}` is not a number of seconds"))?,
        ),
        None => None,
    };
    let model = FomModel::from_files(&arguments.fom)?;
    let (object_classes, interaction_classes) = selection(&model, arguments)?;
    let stop = shutdown_flag()?;
    let session = cli.connect.connect(CallbackModel::Evoked)?;
    join(&session, &arguments.federation, arguments.name.as_deref())?;

    let watch = |session: &Session| -> Result<()> {
        let rti = &session.rti;
        let mut observer = Observer::new(model);
        // With an explicit selection a class the RTI does not know is an error; with the whole FOM it is
        // a module the federation execution does not use, worth a warning.
        let strict = !arguments.class.is_empty();
        let mut subscribed = (0u32, 0u32);
        for class in &interaction_classes {
            match observer.subscribe_interaction_class(rti, class) {
                Ok(()) => subscribed.1 += 1,
                Err(error) if !strict && error.kind == ExceptionKind::NameNotFound => {
                    eprintln!(
                        "microrti-cli: the federation execution has no interaction class {class}: skipped"
                    );
                }
                Err(error) => return Err(anyhow!(error).context(format!("cannot subscribe to {class}"))),
            }
        }
        for class in &object_classes {
            match observer.subscribe_object_class(rti, class) {
                Ok(_) => subscribed.0 += 1,
                Err(error) if !strict && error.kind == ExceptionKind::NameNotFound => {
                    eprintln!("microrti-cli: the federation execution has no object class {class}: skipped");
                }
                Err(error) => return Err(anyhow!(error).context(format!("cannot subscribe to {class}"))),
            }
        }
        if subscribed == (0, 0) {
            bail!("the federation execution has none of the classes of the FOM modules given");
        }
        let federation = &arguments.federation;
        if cli.json {
            print_line(json!({
                "event": "monitoring",
                "federation": federation,
                "object_classes": subscribed.0,
                "interaction_classes": subscribed.1,
            }))?;
        } else {
            let (objects, interactions) = subscribed;
            print_line(format!(
                "monitoring {federation}: {objects} object classes, {interactions} interaction classes"
            ))?;
        }

        let start = Instant::now();
        let mut events = 0u64;
        while !stop.load(Ordering::SeqCst)
            && limit.is_none_or(|limit| start.elapsed() < limit)
            && arguments.events.is_none_or(|count| events < count)
        {
            let Some(callback) = session.next_callback(Duration::from_millis(50))? else { continue };
            let Some(event) = observer.explain(rti, callback) else { continue };
            events += 1;
            let printed = if cli.json { print_line(event.to_json()) } else { print_line(event) };
            if printed.is_err() {
                // Nobody reads the output any more (`... | head`): time to leave, without complaint.
                break;
            }
        }
        Ok(())
    };
    let outcome = watch(&session);
    leave(session, outcome)
}

fn send(cli: &Cli, arguments: &SendArgs) -> Result<()> {
    // Everything that can be wrong with the command line is found before the RTI is involved.
    let mut encoded = Vec::with_capacity(arguments.parameters.len());
    if !arguments.parameters.is_empty() {
        if arguments.fom.is_empty() {
            bail!("send encodes parameter values by their FOM data type: {NEEDS_FOM}");
        }
        let model = FomModel::from_files(&arguments.fom)?;
        if model.fdd().interaction_class_by_name(&arguments.class).is_none() {
            bail!("the FOM modules given define no interaction class named {}", arguments.class);
        }
        for parameter in &arguments.parameters {
            let (name, text) = split_assignment(parameter)?;
            let Some(data_type) = model.parameter_type(&arguments.class, name) else {
                bail!(
                    "the FOM modules given define no parameter {name} for interaction class {}",
                    arguments.class
                );
            };
            let octets = model.encode_text(data_type, text).with_context(|| format!("parameter {name}"))?;
            encoded.push((name, Bytes::from(octets)));
        }
    }

    let session = cli.connect.connect(CallbackModel::Evoked)?;
    join(&session, &arguments.federation, None)?;
    let deliver = |rti: &RtiAmbassador| -> Result<String> {
        let class = rti
            .get_interaction_class_handle(&arguments.class)
            .with_context(|| format!("interaction class {}", arguments.class))?;
        let class_name = rti.get_interaction_class_name(&class).context("Get Interaction Class Name")?;
        let mut values = ParameterHandleValueMap::new();
        for (name, octets) in &encoded {
            let parameter = rti
                .get_parameter_handle(&class, name)
                .with_context(|| format!("parameter {name} of interaction class {class_name}"))?;
            values.insert(parameter, octets.clone());
        }
        rti.publish_interaction_class(&class).with_context(|| format!("publish {class_name}"))?;
        rti.send_interaction(&class, &values, arguments.tag.as_bytes()).context("Send Interaction")?;
        Ok(class_name)
    };
    let sent = deliver(&session.rti);
    let class_name = sent.as_ref().ok().cloned();
    leave(session, sent.map(|_| ()))?;
    let class_name = class_name.unwrap_or_default();
    if cli.json {
        print_line(json!({ "sent": class_name, "parameters": encoded.len() }))
    } else {
        print_line(format!("sent {class_name} with {} parameters", encoded.len()))
    }
}

fn ping(cli: &Cli, count: u32) -> Result<()> {
    let milliseconds = |duration: Duration| (duration.as_secs_f64() * 1e6).round() / 1e3;
    for _ in 0..count {
        let start = Instant::now();
        let session = cli.connect.connect(CallbackModel::Evoked)?;
        let connect = start.elapsed();
        // One service round trip on the open connection.
        let asked = Instant::now();
        session.rti.list_federation_executions().context("the RTI does not answer a service request")?;
        let round_trip = asked.elapsed();
        session.disconnect()?;
        let total = start.elapsed();
        let (connect, round_trip, total) =
            (milliseconds(connect), milliseconds(round_trip), milliseconds(total));
        if cli.json {
            let rti = &cli.connect.rti;
            print_line(
                json!({ "rti": rti, "connect_ms": connect, "round_trip_ms": round_trip, "total_ms": total }),
            )?;
        } else {
            print_line(format!(
                "{}: connected in {connect} ms, service round trip {round_trip} ms, {total} ms in all",
                cli.connect.rti
            ))?;
        }
    }
    Ok(())
}
