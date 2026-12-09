//! `chat`: the smallest useful HLA federate. Every line typed is sent as an interaction, every line
//! others send is printed, and the participants are object instances that come and go.

use std::collections::BTreeMap;
use std::io::BufRead;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use microrti_client::{
    AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, FomModule, ObjectClassHandle,
    ObjectInstanceHandle, ParameterHandleValueMap, ResignAction,
};
use microrti_encoding::{HLAunicodeString, decode_from_slice_strict, encode_to_vec};
use microrti_examples::session::{
    ANSWER_TIMEOUT, ConnectOptions, LEAVE_GRACE, Model, ResignedByRti, Session, finish, print_line,
    shutdown_flag,
};
use microrti_examples::{
    CHAT_COMMUNICATION, CHAT_FOM, CHAT_MESSAGE, CHAT_NAME, CHAT_PARTICIPANT, CHAT_SENDER,
};

const ABOUT: &str = "A chat room on an HLA 4 federation execution";

const LONG_ABOUT: &str = "\
A chat room on an HLA 4 federation execution: the smallest useful federate.

Every line read from the standard input is sent as an interaction of class Communication; the lines of
the other participants are printed as `<name> text`. Each participant registers one object instance of
class Participant, so that the others see `* name joined` (Discover Object Instance) and `* name left`
(Remove Object Instance).

The federation execution is created when it does not exist, with the FOM module built into this
program, and destroyed again by the last participant who leaves. Leave with the end of the input
(Ctrl-D) or with Ctrl-C. Leaving needs the RTI: chat waits for an RTI that answers slowly, but when it
cannot reach the RTI any more (the connection is being resumed) it quits two seconds after Ctrl-C
without resigning; it quits at once on a second Ctrl-C.";

const EXAMPLES: &str = "\
Examples:
  microrti --listen tcp://127.0.0.1:15164        start an RTI (another terminal)
  chat --name alice                              join the room `Chat` of the RTI on this machine
  chat --name bob --rti ws://rti.example:8080    the same room through a WebSocket
  chat --federation Ops --callback-model evoked  another room, callbacks evoked by the main loop";

#[derive(Parser, Debug)]
#[command(name = "chat", version, about = ABOUT, long_about = LONG_ABOUT, after_help = EXAMPLES)]
struct Cli {
    #[command(flatten)]
    connect: ConnectOptions,

    /// Name of the federation execution: the chat room
    #[arg(long, value_name = "NAME", default_value = "Chat")]
    federation: String,

    /// Your name in the room, unique among the participants [default: the user name]
    #[arg(long, value_name = "NAME")]
    name: Option<String>,

    /// How callbacks are delivered: on a thread of the RTI ambassador, or evoked by the main loop
    #[arg(long, value_enum, value_name = "MODEL", default_value_t = Model::Immediate)]
    callback_model: Model,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    finish("chat", run(&cli))
}

fn default_name() -> String {
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    if user.trim().is_empty() { format!("guest-{}", std::process::id()) } else { user }
}

fn run(cli: &Cli) -> Result<()> {
    let name = cli.name.clone().unwrap_or_else(default_name);
    let stop = shutdown_flag("chat", Some(LEAVE_GRACE))?;
    let session = cli.connect.connect(cli.callback_model.into())?;
    let rti = &session.rti;
    session.create_federation_if_needed(&cli.federation, &FomModule::content("Chat.xml", CHAT_FOM))?;
    rti.join_federation_execution_with_name(&name, "chat", &cli.federation)
        .with_context(|| format!("cannot join federation execution {} as {name}", cli.federation))?;

    let outcome = converse(&session, cli, &name, &stop);
    if outcome.as_ref().is_err_and(|error| error.is::<ResignedByRti>()) {
        // The RTI resigned this federate (4.13): there is nothing to leave, only to disconnect.
        return session.end(outcome);
    }
    // Leaving also deletes the participant object if the conversation ended on an error.
    let resigned = rti.resign_federation_execution(ResignAction::CancelThenDeleteThenDivest);
    outcome?;
    resigned.context("Resign Federation Execution")?;
    let destroyed = session.destroy_federation_if_last(&cli.federation)?;
    session.disconnect()?;
    let room = if destroyed { "; the room is closed" } else { "" };
    // The others may have stopped listening to this output already: that is no failure.
    let _ = print_line(format!("* left {}{room}", cli.federation));
    Ok(())
}

fn text_value(text: &str) -> Bytes {
    Bytes::from(encode_to_vec(&HLAunicodeString::new(text)))
}

fn text_of(value: Option<&Bytes>) -> String {
    let decoded = value.map(|octets| decode_from_slice_strict::<HLAunicodeString>(octets));
    match decoded {
        Some(Ok(text)) => text.into_string(),
        Some(Err(error)) => format!("(not an HLAunicodeString: {error})"),
        None => "(missing)".to_owned(),
    }
}

/// Registers the participant object, named after the participant when the name is free: a federate
/// that joins later then learns who is in the room from Discover Object Instance alone.
fn register(session: &Session, participant: &ObjectClassHandle, name: &str) -> Result<ObjectInstanceHandle> {
    let rti = &session.rti;
    // A name the RTI refuses at once (one of its own, for example) is like a name that is taken.
    let reserved = rti.reserve_object_instance_name(name).is_ok()
        && session.wait_for(
            "answer to the reservation of the object instance name",
            ANSWER_TIMEOUT,
            |callback| match callback {
                Callback::ObjectInstanceNameReservationSucceeded { object_instance_name }
                    if object_instance_name == name =>
                {
                    Some(true)
                }
                Callback::ObjectInstanceNameReservationFailed { object_instance_name }
                    if object_instance_name == name =>
                {
                    Some(false)
                }
                _ => None,
            },
        )?;
    let object = if reserved {
        rti.register_object_instance_with_name(participant, name)
    } else {
        rti.register_object_instance(participant)
    };
    object.context("Register Object Instance")
}

/// Lines of the standard input, read on a thread of their own; the channel closes at the end of input.
fn input_lines() -> Receiver<String> {
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    lines
}

/// Everything between joining and resigning.
fn converse(session: &Session, cli: &Cli, name: &str, stop: &AtomicBool) -> Result<()> {
    let rti = &session.rti;
    let participant = rti.get_object_class_handle(CHAT_PARTICIPANT).context("object class Participant")?;
    let name_attribute = rti.get_attribute_handle(&participant, CHAT_NAME).context("attribute Name")?;
    let communication =
        rti.get_interaction_class_handle(CHAT_COMMUNICATION).context("interaction class Communication")?;
    let sender = rti.get_parameter_handle(&communication, CHAT_SENDER).context("parameter Sender")?;
    let message = rti.get_parameter_handle(&communication, CHAT_MESSAGE).context("parameter Message")?;
    let attributes = AttributeHandleSet::from([name_attribute.clone()]);

    rti.publish_object_class_attributes(&participant, &attributes).context("publish Participant")?;
    rti.publish_interaction_class(&communication).context("publish Communication")?;
    let me = register(session, &participant, name)?;
    let my_name = AttributeHandleValueMap::from([(name_attribute.clone(), text_value(name))]);
    rti.update_attribute_values(&me, &my_name, b"").context("Update Attribute Values")?;

    // Listening starts with the interactions, so that whoever is announced below can be heard already.
    rti.subscribe_interaction_class(&communication).context("subscribe to Communication")?;
    rti.subscribe_object_class_attributes(&participant, &attributes).context("subscribe to Participant")?;
    print_line(format!(
        "* {name} joined {} at {}; type a line to say it, end the input (Ctrl-D) to leave",
        cli.federation, cli.connect.rti
    ))?;

    let lines = input_lines();
    let mut room: BTreeMap<ObjectInstanceHandle, String> = BTreeMap::new();
    'conversation: while !stop.load(Ordering::SeqCst) {
        loop {
            match lines.try_recv() {
                Ok(line) => {
                    let said = ParameterHandleValueMap::from([
                        (sender.clone(), text_value(name)),
                        (message.clone(), text_value(&line)),
                    ]);
                    rti.send_interaction(&communication, &said, b"").context("Send Interaction")?;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'conversation,
            }
        }
        match session.next_callback(Duration::from_millis(20))? {
            Some(Callback::DiscoverObjectInstance { object_instance, object_instance_name, .. }) => {
                print_line(format!("* {object_instance_name} joined"))?;
                room.insert(object_instance, object_instance_name);
            }
            Some(Callback::ReflectAttributeValues { object_instance, attribute_values, .. }) => {
                // A participant whose object could not be named after it tells its name here.
                if let Some(octets) = attribute_values.get(&name_attribute)
                    && let Some(known) = room.get_mut(&object_instance)
                {
                    let told = text_of(Some(octets));
                    if *known != told {
                        print_line(format!("* {known} is {told}"))?;
                        *known = told;
                    }
                }
            }
            Some(Callback::ReceiveInteraction { interaction_class, parameter_values, .. })
                if interaction_class == communication =>
            {
                let who = text_of(parameter_values.get(&sender));
                print_line(format!("<{who}> {}", text_of(parameter_values.get(&message))))?;
            }
            Some(Callback::RemoveObjectInstance { object_instance, .. }) => {
                if let Some(gone) = room.remove(&object_instance) {
                    print_line(format!("* {gone} left"))?;
                }
            }
            Some(Callback::ProvideAttributeValueUpdate { object_instance, .. }) if object_instance == me => {
                rti.update_attribute_values(&me, &my_name, b"").context("Update Attribute Values")?;
            }
            _ => {}
        }
    }
    rti.delete_object_instance(&me, b"").context("Delete Object Instance")?;
    Ok(())
}
