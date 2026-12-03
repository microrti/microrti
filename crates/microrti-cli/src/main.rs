//! `microrti-cli`: an operator tool for a running HLA 4 RTI.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use microrti_cli::model::{FomModel, split_assignment};
use microrti_cli::observer::Observer;
use microrti_cli::session::{
    ANSWER_TIMEOUT, ConnectOptions, LEAVE_GRACE, Session, counted, finish, print_error, print_line,
    shutdown_flag,
};
use microrti_cli::update::UpdateCheck;
use microrti_client::{
    AttributeHandleSet, Bytes, Callback, CallbackModel, ExceptionKind, ParameterHandleValueMap, ResignAction,
};
use microrti_encoding::{HLAunicodeString, decode_from_slice_strict};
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

UPDATES. At a terminal, at most once a day, the tool asks GitHub for the latest release of MicroRTI and
says on the standard error when a newer one exists, with the command that updates it. It never asks with
--json, in a script (standard output or error not a terminal), when CI is set, or when
MICRORTI_NO_UPDATE_CHECK is set to anything but an empty string or 0.

`monitor` runs until Ctrl-C, SIGTERM or SIGHUP, then resigns and disconnects. When it cannot reach the RTI
any more (the connection is being resumed) it quits two seconds after the signal without resigning; an RTI
that answers slowly is waited for. A second signal ends it at once.

FOM MODULES. The RTI moves attribute and parameter values as opaque octets. To show them decoded, and
to encode what `send` is given, `monitor` and `send` need the data types of the federation execution.
Once joined, they read the current FDD from the RTI: the MOM attribute HLAcurrentFDD of the object
HLAmanager.HLAfederation (IEEE 1516.1-2025, 4.1.4.2). With --fom they use the FOM module files given
instead, and nothing is read from the RTI (repeat --fom for every module; the standard MIM is built in):
for an RTI that does not give out the current FDD, or to decode with other modules. `monitor` reads the
FDD once, when it joins: classes that a federate adds later, by joining with more FOM modules, are not
watched.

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
  microrti-cli monitor Restaurant
  microrti-cli monitor Restaurant --class Food.Drink --json
  microrti-cli monitor Restaurant --fom fom/RestaurantFOMmodule-2025.xml
  microrti-cli send Restaurant CustomerTransactions.FoodServed.MainCourseServed TimelinessOk=true \\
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

    /// FOM module file to decode with, instead of the current FDD of the federation execution (repeat
    /// for every module; the MIM is built in) [default: the current FDD, read from the RTI]
    #[arg(long, value_name = "FILE")]
    fom: Vec<PathBuf>,

    /// Subscribe to this object class or interaction class only (may be repeated); the leading
    /// HLAobjectRoot. or HLAinteractionRoot. is optional. Subclasses are received as this class
    /// [default: every class of the FDD, each as itself]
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

    /// FOM module file to encode parameters with, instead of the current FDD of the federation
    /// execution (repeat for every module) [default: the current FDD, read from the RTI]
    #[arg(long, value_name = "FILE")]
    fom: Vec<PathBuf>,

    /// User-supplied tag of the interaction
    #[arg(long, value_name = "TEXT", default_value = "")]
    tag: String,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let update = UpdateCheck::start(cli.json);
    let outcome = match &cli.command {
        Command::List => list(&cli),
        Command::Members { federation } => members(&cli, federation),
        Command::Destroy { federation } => destroy(&cli, federation),
        Command::Monitor(arguments) => monitor(&cli, arguments),
        Command::Send(arguments) => send(&cli, arguments),
        Command::Ping { count } => ping(&cli, *count),
    };
    if let Some(notice) = update.finish() {
        eprintln!("{notice}");
    }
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
        print_error(format!("microrti-cli: the RTI at {} has no federation executions", cli.connect.rti));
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
        print_error(format!("microrti-cli: federation execution {federation} has no joined federates"));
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

/// The object class of the MOM that describes the federation execution (11.2 b), and its attribute with
/// the current FDD (4.1.4.2 a 3, Table 8 of 11.6).
const FEDERATION_OBJECT: &str = "HLAmanager.HLAfederation";
const CURRENT_FDD: &str = "HLAcurrentFDD";

/// Reads the current FDD of the joined federation execution from the RTI.
///
/// The RTI registers one HLAmanager.HLAfederation object per federation execution (11.2 b) and publishes
/// its attribute `HLAcurrentFDD`, an `HLAunicodeString` with the FDD as an XML document. The tool
/// subscribes to that attribute, waits for the discovery, asks for the value (Request Attribute Value
/// Update, 6.21) and reads the reflection. Then it forgets the object again (Unsubscribe Object Class
/// Attributes, 5.9, and Local Delete Object Instance, 6.18): what it subscribes to afterwards behaves as
/// if it had never looked, and `monitor --mom` discovers the object like any other.
///
/// The callbacks that arrive meanwhile are dropped: nothing else is subscribed yet.
fn read_current_fdd(session: &Session) -> Result<FomModel> {
    let read = || -> Result<FomModel> {
        let rti = &session.rti;
        let class = rti.get_object_class_handle(FEDERATION_OBJECT).context("object class of the MOM")?;
        let attribute = rti.get_attribute_handle(&class, CURRENT_FDD).context("attribute of the MOM")?;
        let attributes = AttributeHandleSet::from([attribute.clone()]);
        rti.subscribe_object_class_attributes(&class, &attributes)
            .with_context(|| format!("cannot subscribe to {FEDERATION_OBJECT}"))?;
        let object =
            session.wait_for("discovery of the HLAfederation object", ANSWER_TIMEOUT, |callback| {
                match callback {
                    Callback::DiscoverObjectInstance { object_instance, object_class, .. }
                        if *object_class == class =>
                    {
                        Some(object_instance.clone())
                    }
                    _ => None,
                }
            })?;
        rti.request_instance_attribute_value_update(&object, &attributes, b"")
            .context("Request Attribute Value Update")?;
        let octets =
            session.wait_for("value of HLAcurrentFDD", ANSWER_TIMEOUT, |callback| match callback {
                Callback::ReflectAttributeValues { object_instance, attribute_values, .. }
                    if *object_instance == object =>
                {
                    attribute_values.get(&attribute).cloned()
                }
                _ => None,
            })?;
        rti.unsubscribe_object_class_attributes(&class, &attributes)
            .with_context(|| format!("cannot unsubscribe from {FEDERATION_OBJECT}"))?;
        rti.local_delete_object_instance(&object).context("Local Delete Object Instance")?;
        let document = decode_from_slice_strict::<HLAunicodeString>(&octets)
            .map_err(|error| anyhow!("the value of {CURRENT_FDD} is not an HLAunicodeString: {error}"))?;
        FomModel::from_current_fdd(&document.into_string())
    };
    read().context(format!(
        "cannot read the current FDD of the federation execution from the RTI (MOM attribute \
         {CURRENT_FDD}); the FOM modules can be given with --fom FILE instead"
    ))
}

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
            let defines_no = model.origin().defines_no();
            bail!("{defines_no} object class and no interaction class named {name}");
        }
        object_classes.extend(object_class.map(str::to_owned));
        interaction_classes.extend(interaction_class.map(str::to_owned));
    }
    if object_classes.is_empty() && interaction_classes.is_empty() {
        bail!("{} class to subscribe to", model.origin().defines_no());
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
    let limit = match arguments.seconds {
        Some(seconds) => Some(
            Duration::try_from_secs_f64(seconds)
                .map_err(|_| anyhow!("`{seconds}` is not a number of seconds"))?,
        ),
        None => None,
    };
    // FOM module files and the classes chosen from them are checked before the RTI is involved.
    let given = if arguments.fom.is_empty() {
        None
    } else {
        let model = FomModel::from_files(&arguments.fom)?;
        let classes = selection(&model, arguments)?;
        Some((model, classes))
    };
    let stop = shutdown_flag("microrti-cli", Some(LEAVE_GRACE))?;
    let session = cli.connect.connect(CallbackModel::Evoked)?;
    join(&session, &arguments.federation, arguments.name.as_deref())?;

    let watch = |session: &Session| -> Result<()> {
        let rti = &session.rti;
        let (model, (object_classes, interaction_classes)) = match given {
            Some(given) => given,
            None => {
                let model = read_current_fdd(session)?;
                let classes = selection(&model, arguments)?;
                (model, classes)
            }
        };
        let origin = model.origin();
        let mut observer = Observer::new(model);
        // With an explicit selection a class the RTI does not know is an error; with the whole FOM it is
        // a module the federation execution does not use, worth a warning.
        let strict = !arguments.class.is_empty();
        let mut subscribed = (0u32, 0u32);
        for class in &interaction_classes {
            match observer.subscribe_interaction_class(rti, class) {
                Ok(()) => subscribed.1 += 1,
                Err(error) if !strict && error.kind == ExceptionKind::NameNotFound => {
                    print_error(format!(
                        "microrti-cli: the federation execution has no interaction class {class}: skipped"
                    ));
                }
                Err(error) => return Err(anyhow!(error).context(format!("cannot subscribe to {class}"))),
            }
        }
        for class in &object_classes {
            match observer.subscribe_object_class(rti, class) {
                Ok(_) => subscribed.0 += 1,
                Err(error) if !strict && error.kind == ExceptionKind::NameNotFound => {
                    print_error(format!(
                        "microrti-cli: the federation execution has no object class {class}: skipped"
                    ));
                }
                Err(error) => return Err(anyhow!(error).context(format!("cannot subscribe to {class}"))),
            }
        }
        if subscribed == (0, 0) {
            bail!("the federation execution has none of the classes of {}", origin.describe());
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
            let objects = counted(subscribed.0, "object class", "object classes");
            let interactions = counted(subscribed.1, "interaction class", "interaction classes");
            print_line(format!("monitoring {federation}: {objects}, {interactions}"))?;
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

/// Encodes the parameters of `send` by the data types of `model`.
fn encode_parameters(
    model: &FomModel,
    class: &str,
    assignments: &[(&str, &str)],
) -> Result<Vec<(String, Bytes)>> {
    let defines_no = model.origin().defines_no();
    if model.fdd().interaction_class_by_name(class).is_none() {
        bail!("{defines_no} interaction class named {class}");
    }
    let mut encoded = Vec::with_capacity(assignments.len());
    for (name, text) in assignments {
        let Some(data_type) = model.parameter_type(class, name) else {
            bail!("{defines_no} parameter {name} for interaction class {class}");
        };
        let octets = model.encode_text(data_type, text).with_context(|| format!("parameter {name}"))?;
        encoded.push(((*name).to_owned(), Bytes::from(octets)));
    }
    Ok(encoded)
}

fn send(cli: &Cli, arguments: &SendArgs) -> Result<()> {
    // Everything that can be wrong with the command line is found before the RTI is involved; with FOM
    // module files, the values as well.
    let assignments = arguments
        .parameters
        .iter()
        .map(|parameter| split_assignment(parameter))
        .collect::<Result<Vec<_>>>()?;
    let given = if assignments.is_empty() || arguments.fom.is_empty() {
        None
    } else {
        let model = FomModel::from_files(&arguments.fom)?;
        Some(encode_parameters(&model, &arguments.class, &assignments)?)
    };

    let session = cli.connect.connect(CallbackModel::Evoked)?;
    join(&session, &arguments.federation, None)?;
    let deliver = |session: &Session| -> Result<(String, usize)> {
        let encoded = match given {
            Some(encoded) => encoded,
            None if assignments.is_empty() => Vec::new(),
            None => encode_parameters(&read_current_fdd(session)?, &arguments.class, &assignments)?,
        };
        let rti = &session.rti;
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
        Ok((class_name, encoded.len()))
    };
    let sent = deliver(&session);
    let done = sent.as_ref().ok().cloned();
    leave(session, sent.map(|_| ()))?;
    let (class_name, count) = done.unwrap_or_default();
    if cli.json {
        print_line(json!({ "sent": class_name, "parameters": count }))
    } else {
        print_line(format!("sent {class_name} with {}", counted(count as u64, "parameter", "parameters")))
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
