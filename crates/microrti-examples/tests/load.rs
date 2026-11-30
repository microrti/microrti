//! Load scenario: 20 federates on the four transports join one federation execution, each sends 1000
//! interactions to all the others, and all leave. Every interaction must arrive exactly once at every
//! other federate, in the order its sender sent it.
//!
//! Run it with `--nocapture` to see the throughput. Two environment variables narrow the mix for
//! measurements: `MICRORTI_LOAD_TRANSPORTS` (for example `tcp` or `tcp,ws`; default all four) and
//! `MICRORTI_LOAD_MODEL` (`immediate` or `evoked`; default both).

mod common;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{ALL_TRANSPORTS, CHAT_FOM_FILE, Federate, TestRti};
use microrti_client::{
    Bytes, Callback, CallbackFn, CallbackModel, ExceptionKind, FomModule, InteractionClassHandle,
    ParameterHandle, ParameterHandleValueMap, ResignAction, RtiAmbassador, RtiConfiguration,
};
use microrti_encoding::{HLAunicodeString, decode_from_slice_strict, encode_to_vec};
use microrti_examples::{CHAT_COMMUNICATION, CHAT_MESSAGE, CHAT_SENDER};
use microrti_server::TransportKind;

const FEDERATES: usize = 20;
const MESSAGES: u32 = 1000;
const FEDERATION: &str = "Load";

/// Bound of the whole exchange. A run takes a few seconds; the bound only ends a run that hangs.
const DEADLINE: Duration = Duration::from_secs(240);

/// What one federate has received.
struct Tally {
    /// Per sender, the sequence number expected next.
    next: Mutex<Vec<u32>>,
    received: AtomicU64,
    problems: Mutex<Vec<String>>,
}

impl Tally {
    fn problem(&self, text: String) {
        let mut problems = self.problems.lock().unwrap();
        if problems.len() < 20 {
            problems.push(text);
        }
    }
}

fn text(value: &str) -> Bytes {
    Bytes::from(encode_to_vec(&HLAunicodeString::new(value)))
}

/// The handles a federate needs to take an interaction apart; known after the join.
type Handles = (InteractionClassHandle, ParameterHandle, ParameterHandle);

/// Checks one received interaction against the tally: the sender is known and the sequence number is
/// the one expected from that sender.
fn count(tally: &Tally, handles: &Handles, class: &InteractionClassHandle, values: &ParameterHandleValueMap) {
    let field = |handle: &ParameterHandle| {
        let octets = values.get(handle)?;
        decode_from_slice_strict::<HLAunicodeString>(octets).ok().map(HLAunicodeString::into_string)
    };
    let sender = field(&handles.1).and_then(|name| name.strip_prefix('f')?.parse::<usize>().ok());
    let number = field(&handles.2).and_then(|number| number.parse::<u32>().ok());
    let (Some(sender), Some(number)) = (sender, number) else {
        return tally.problem(format!("an interaction that cannot be read: {values:?}"));
    };
    if *class != handles.0 || sender >= FEDERATES {
        return tally.problem(format!("an interaction of class {class} from f{sender:02}"));
    }
    let mut next = tally.next.lock().unwrap();
    if next[sender] != number {
        tally.problem(format!("from f{sender:02}: number {number} when {} was expected", next[sender]));
    }
    next[sender] = number + 1;
    tally.received.fetch_add(1, Ordering::Relaxed);
}

/// The times one federate took, measured from the common start.
struct Times {
    sent: Duration,
    received: Duration,
}

/// One federate from Connect to Disconnect. Every wait ends at `deadline`.
fn federate(
    index: usize,
    address: &str,
    anchor: &str,
    model: CallbackModel,
    tally: &Arc<Tally>,
    ready: &AtomicUsize,
    deadline: Instant,
) -> Result<Times, String> {
    let name = format!("f{index:02}");
    let fail = |what: &str, error: &dyn std::fmt::Display| format!("{name} ({address}): {what}: {error}");
    let handles: Arc<Mutex<Option<Handles>>> = Arc::new(Mutex::new(None));
    let ambassador = {
        let (tally, handles) = (Arc::clone(tally), Arc::clone(&handles));
        CallbackFn::new(move |callback: Callback| {
            if let Callback::ReceiveInteraction { interaction_class, parameter_values, .. } = callback {
                match handles.lock().unwrap().as_ref() {
                    Some(handles) => count(&tally, handles, &interaction_class, &parameter_values),
                    None => tally.problem("an interaction before the subscription".to_owned()),
                }
            }
            Ok(())
        })
    };
    let configuration = RtiConfiguration::new()
        .with_rti_address(address)
        .with_additional_settings(format!("TLS_TRUST_ANCHORS={anchor}\n"));
    let rti = RtiAmbassador::new();
    rti.connect_with_configuration(ambassador, model, &configuration)
        .map_err(|error| fail("connect", &error))?;

    // All twenty try to create the federation execution; one succeeds.
    match rti.create_federation_execution(FEDERATION, &FomModule::file(CHAT_FOM_FILE)) {
        Ok(()) => {}
        Err(error) if error.kind == ExceptionKind::FederationExecutionAlreadyExists => {}
        Err(error) => return Err(fail("create", &error)),
    }
    rti.join_federation_execution_with_name(&name, "load", FEDERATION)
        .map_err(|error| fail("join", &error))?;
    let class =
        rti.get_interaction_class_handle(CHAT_COMMUNICATION).map_err(|error| fail("class", &error))?;
    let sender = rti.get_parameter_handle(&class, CHAT_SENDER).map_err(|error| fail("parameter", &error))?;
    let message =
        rti.get_parameter_handle(&class, CHAT_MESSAGE).map_err(|error| fail("parameter", &error))?;
    *handles.lock().unwrap() = Some((class.clone(), sender.clone(), message.clone()));
    rti.publish_interaction_class(&class).map_err(|error| fail("publish", &error))?;
    rti.subscribe_interaction_class(&class).map_err(|error| fail("subscribe", &error))?;

    // Nobody sends before everybody listens.
    ready.fetch_add(1, Ordering::SeqCst);
    while ready.load(Ordering::SeqCst) < FEDERATES {
        if Instant::now() >= deadline {
            return Err(fail("start", &"not every federate subscribed in time"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let start = Instant::now();

    let evoked = model == CallbackModel::Evoked;
    for number in 0..MESSAGES {
        let values = ParameterHandleValueMap::from([
            (sender.clone(), text(&name)),
            (message.clone(), text(&number.to_string())),
        ]);
        rti.send_interaction(&class, &values, b"").map_err(|error| fail("send", &error))?;
        if evoked {
            // An evoked federate has to take its callbacks itself, here between two sends.
            rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_millis(1))
                .map_err(|error| fail("evoke", &error))?;
        }
    }
    let sent = start.elapsed();

    let expected = ((FEDERATES - 1) as u64) * u64::from(MESSAGES);
    while tally.received.load(Ordering::Relaxed) < expected {
        if Instant::now() >= deadline {
            let received = tally.received.load(Ordering::Relaxed);
            return Err(fail("receive", &format!("{received} of {expected} interactions at the deadline")));
        }
        if evoked {
            rti.evoke_multiple_callbacks(Duration::from_millis(2), Duration::from_millis(20))
                .map_err(|error| fail("evoke", &error))?;
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let received = start.elapsed();

    rti.resign_federation_execution(ResignAction::NoAction).map_err(|error| fail("resign", &error))?;
    rti.disconnect().map_err(|error| fail("disconnect", &error))?;
    Ok(Times { sent, received })
}

#[test]
fn twenty_federates_exchange_a_thousand_interactions_each() {
    let rti = TestRti::start();
    let anchor = rti.anchor();
    let ready = Arc::new(AtomicUsize::new(0));
    let deadline = Instant::now() + DEADLINE;
    let tallies: Vec<Arc<Tally>> = (0..FEDERATES)
        .map(|_| {
            Arc::new(Tally {
                next: Mutex::new(vec![0; FEDERATES]),
                received: AtomicU64::new(0),
                problems: Mutex::new(Vec::new()),
            })
        })
        .collect();

    // Five federates per transport; on each transport both callback models.
    let wanted = std::env::var("MICRORTI_LOAD_TRANSPORTS").unwrap_or_default();
    let transports: Vec<TransportKind> = ALL_TRANSPORTS
        .into_iter()
        .filter(|transport| {
            wanted.is_empty() || wanted.split(',').any(|scheme| scheme.trim() == transport.scheme())
        })
        .collect();
    assert!(!transports.is_empty(), "MICRORTI_LOAD_TRANSPORTS={wanted} names no transport");
    let fixed_model = match std::env::var("MICRORTI_LOAD_MODEL").unwrap_or_default().as_str() {
        "" => None,
        "immediate" => Some(CallbackModel::Immediate),
        "evoked" => Some(CallbackModel::Evoked),
        other => panic!("MICRORTI_LOAD_MODEL={other} is neither immediate nor evoked"),
    };
    let mix = format!(
        "{} with {} callbacks",
        transports.iter().map(|transport| transport.scheme()).collect::<Vec<_>>().join(", "),
        match fixed_model {
            None => "immediate and evoked",
            Some(CallbackModel::Immediate) => "immediate",
            Some(CallbackModel::Evoked) => "evoked",
        }
    );
    let threads: Vec<_> = (0..FEDERATES)
        .map(|index| {
            let address = rti.address(transports[index % transports.len()]);
            let alternating = if (index / ALL_TRANSPORTS.len()).is_multiple_of(2) {
                CallbackModel::Immediate
            } else {
                CallbackModel::Evoked
            };
            let model = fixed_model.unwrap_or(alternating);
            let (anchor, tally, ready) = (anchor.clone(), Arc::clone(&tallies[index]), Arc::clone(&ready));
            std::thread::Builder::new()
                .name(format!("f{index:02}"))
                .spawn(move || federate(index, &address, &anchor, model, &tally, &ready, deadline))
                .expect("start a federate thread")
        })
        .collect();
    let outcomes: Vec<Result<Times, String>> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap_or_else(|_| Err("a federate panicked".into())))
        .collect();

    let failures: Vec<&String> = outcomes.iter().filter_map(|outcome| outcome.as_ref().err()).collect();
    assert!(failures.is_empty(), "{failures:#?}");
    for (index, tally) in tallies.iter().enumerate() {
        let problems = tally.problems.lock().unwrap();
        assert!(problems.is_empty(), "f{index:02}: {problems:#?}");
        // Exactly once and in order: from every other federate the numbers 0..MESSAGES, nothing from
        // itself.
        let next = tally.next.lock().unwrap();
        for (sender, count) in next.iter().enumerate() {
            let expected = if sender == index { 0 } else { MESSAGES };
            assert_eq!(*count, expected, "f{index:02} received {count} interactions from f{sender:02}");
        }
        assert_eq!(tally.received.load(Ordering::Relaxed), ((FEDERATES - 1) as u64) * u64::from(MESSAGES));
    }

    let times: Vec<&Times> = outcomes.iter().filter_map(|outcome| outcome.as_ref().ok()).collect();
    let sending = times.iter().map(|times| times.sent).max().unwrap_or_default().as_secs_f64();
    let elapsed = times.iter().map(|times| times.received).max().unwrap_or_default().as_secs_f64();
    let sent = (FEDERATES as u64) * u64::from(MESSAGES);
    let delivered = sent * (FEDERATES as u64 - 1);
    println!(
        "load: {FEDERATES} federates over {mix}, {MESSAGES} interactions each: {sent} sent in \
         {sending:.2} s, {delivered} delivered in {elapsed:.2} s: {:.0} interactions/s sent, {:.0} \
         callbacks/s delivered",
        sent as f64 / sending,
        delivered as f64 / elapsed
    );

    // Everybody left in an orderly way; the federation execution is empty and can be destroyed.
    let status = rti.wait_until("every federate has left", |status| status.sessions == 0);
    assert_eq!((status.federates, status.sessions_lost), (0, 0), "{status:?}");
    assert_eq!(status.federations, [FEDERATION]);
    let last = Federate::connect(&rti.address(TransportKind::Tcp), None, CallbackModel::Evoked);
    last.rti.destroy_federation_execution(FEDERATION).unwrap();
    last.rti.disconnect().unwrap();
    let end = rti.wait_until("the last session is closed", |status| status.sessions == 0);
    assert_eq!(
        (end.federations.len(), end.sessions_opened, end.sessions_lost),
        (0, FEDERATES as u64 + 1, 0),
        "{end:?}"
    );
}
