//! A real RTI server (ports chosen by the system) under hostile Federate Protocol peers generated in
//! mass: byte streams that are not the protocol, sessions whose messages have wrong lengths, types,
//! session identifiers or sequence numbers (12.13.4.5, 12.13.4.7), damaged and random protobuf payloads,
//! oversized calls, resume requests with any numbers. Nothing panics anywhere in the server (a panic hook
//! counts the panics of every thread), every connection is closed by the server within a bounded time,
//! what the server sends is well formed, every hostile session is gone after `RTI_TIMEOUT_PURGE`, and a
//! federate that follows the rules is served normally afterwards.
//!
//! Then the save files of a server with a save directory are replaced by damaged ones under a live
//! federation: a restore is refused or restores what still decodes, and the federation goes on.
//!
//! One test only in this file: the panic hook is global to the process.
//! The campaign uses the harness of `tests/fuzz/mod.rs` (`MICRORTI_FUZZ_ITERATIONS`, `MICRORTI_FUZZ_SEED`,
//! `MICRORTI_FUZZ_CASE`).

mod common;
mod fuzz;

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use common::{Federate, TestRti, basic_scenario};
use fuzz::{Campaign, Rng, mutate};
use microrti::TransportKind;
use microrti_client::{Callback, CallbackModel, FomModule, ResignAction};
use microrti_fedpro::SequenceNumber;
use microrti_fedpro::frame::{Decoder, Frame, Message, NewSessionStatus};
use microrti_proto::prost::bytes::Bytes;
use microrti_proto::{CallRequest, CallResponse, Message as _, call_request, call_response};

/// Bound on the life of one hostile connection once the peer has said everything.
const CLOSE_LIMIT: Duration = Duration::from_secs(15);

const MAX_MESSAGE_SIZE: usize = 64 * 1024;

fn restaurant() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
        .expect("the Restaurant FOM")
}

/// Valid calls that move the engine: connect, create and join a federation execution, ask for handles,
/// publish, register, update, resign.
fn sample_calls(rng: &mut Rng, fom: &[u8]) -> Vec<CallRequest> {
    use call_request::CallRequest as Req;
    use microrti_proto as p;
    let federation = format!("Hostile{}", rng.below(3));
    let handle = |n: u32| Bytes::from(n.to_be_bytes().to_vec());
    let requests = vec![
        Req::ConnectRequest(p::ConnectRequest {}),
        Req::CreateFederationExecutionWithModulesRequest(p::CreateFederationExecutionWithModulesRequest {
            federation_name: federation.clone(),
            fom_modules: Some(p::FomModuleSet {
                fom_module: vec![p::FomModule {
                    fom_module: Some(p::fom_module::FomModule::File(p::FileFomModule {
                        name: "Restaurant.xml".into(),
                        content: Bytes::from(fom.to_vec()),
                    })),
                }],
            }),
        }),
        Req::JoinFederationExecutionWithNameRequest(p::JoinFederationExecutionWithNameRequest {
            federate_name: format!("F{}", rng.below(4)),
            federate_type: "hostile".into(),
            federation_name: federation,
        }),
        Req::GetObjectClassHandleRequest(p::GetObjectClassHandleRequest {
            object_class_name: "HLAobjectRoot.Food.Drink.Soda".into(),
        }),
        Req::PublishObjectClassAttributesRequest(p::PublishObjectClassAttributesRequest {
            object_class: Some(p::ObjectClassHandle { data: handle(rng.below(20) as u32) }),
            attributes: Some(p::AttributeHandleSet {
                attribute_handle: vec![p::AttributeHandle { data: handle(rng.below(20) as u32) }],
            }),
        }),
        Req::RegisterObjectInstanceRequest(p::RegisterObjectInstanceRequest {
            object_class: Some(p::ObjectClassHandle { data: handle(rng.below(20) as u32) }),
        }),
        Req::EnableTimeRegulationRequest(p::EnableTimeRegulationRequest {
            lookahead: Some(p::LogicalTimeInterval { data: Bytes::from(1.0f64.to_be_bytes().to_vec()) }),
        }),
        Req::ResignFederationExecutionRequest(p::ResignFederationExecutionRequest { resign_action: 3 }),
        Req::DisconnectRequest(p::DisconnectRequest {}),
    ];
    requests.into_iter().map(|request| CallRequest { call_request: Some(request) }).collect()
}

/// How hostile a session is: 0 follows the protocol (its calls may still be refused by the engine), the
/// higher the more often a message is wrong.
#[derive(Clone, Copy)]
struct Hostility(usize);

impl Hostility {
    /// True when this message is to be wrong in some way.
    fn strikes(self, rng: &mut Rng) -> bool {
        self.0 > 0 && rng.below(40) < self.0
    }
}

/// An HLA call payload: the valid calls in order (so that sessions get somewhere), a damaged one or
/// noise.
fn call_payload(rng: &mut Rng, hostility: Hostility, calls: &[CallRequest], position: usize) -> Bytes {
    let in_order = calls[position.min(calls.len() - 1)].encode_to_vec();
    let mut bytes = if !hostility.strikes(rng) {
        in_order
    } else {
        match rng.below(3) {
            0 => rng.pick(calls).encode_to_vec(),
            1 => {
                let mut bytes = in_order;
                mutate(rng, &mut bytes);
                bytes
            }
            _ => {
                let len = rng.size(48);
                rng.bytes(len)
            }
        }
    };
    if rng.one_in(60) {
        // Larger than the maximum message size of the server: dropped and refused alone.
        bytes = vec![0x0a; MAX_MESSAGE_SIZE + rng.below(4096)];
    }
    Bytes::from(bytes)
}

fn sequence(value: u32) -> Option<SequenceNumber> {
    SequenceNumber::new(value)
}

/// What a hostile federate sends once its session exists.
fn session_script(rng: &mut Rng, session: u64, calls: &[CallRequest]) -> Vec<u8> {
    let hostility = Hostility(*rng.pick(&[0, 1, 2, 4, 8, 20]));
    let mut script = Vec::new();
    let mut number = 0u32;
    let mut position = 0;
    for _ in 0..rng.below(20) + 1 {
        number = match hostility.strikes(rng) {
            true if rng.one_in(2) => number.saturating_sub(rng.below(2) as u32),
            true => rng.next_u32(),
            false => number + 1,
        };
        let choice = if hostility.strikes(rng) { rng.below(12) + 12 } else { rng.below(14) };
        let message = match choice {
            0..=11 => {
                position += 1;
                Message::CallRequest(call_payload(rng, hostility, calls, position - 1))
            }
            12 | 13 => Message::Heartbeat,
            14 | 15 => {
                let mut response = microrti_proto::CallbackResponse::default();
                if rng.one_in(2) {
                    response.callback_response =
                        Some(microrti_proto::callback_response::CallbackResponse::CallbackSucceeded(
                            microrti_proto::CallbackSucceeded {},
                        ));
                }
                let random = rng.next_u32();
                let in_response_to = *rng.pick(&[0, 1, 2, 3, 5, 8, 0x8000_0000, random]);
                let mut response = response.encode_to_vec();
                if rng.one_in(20) {
                    // Larger than the maximum message size of the server: counted as a failed callback.
                    response = vec![0x12; MAX_MESSAGE_SIZE + rng.below(4096)];
                }
                Message::CallbackResponse { in_response_to, response: Bytes::from(response) }
            }
            16 => Message::TerminateSession,
            17 => Message::ResumeRequest {
                last_received_rti: sequence(1),
                oldest_available_federate: sequence(0),
            },
            18 => Message::NewSession { protocol_version: 1 },
            19 => Message::CallResponse { in_response_to: 1, response: Bytes::new() },
            _ => {
                // Raw octets: a header of any kind, noise, a message cut short.
                let len = rng.size(40);
                let mut bytes = rng.bytes(len);
                if rng.one_in(2) && bytes.len() >= 24 {
                    bytes[0..4].copy_from_slice(
                        &(*rng.pick(&[0u32, 23, 24, 28, 0xffff_ffff, 1 << 20])).to_be_bytes(),
                    );
                    bytes[8..16].copy_from_slice(&session.to_be_bytes());
                    bytes[20..24].copy_from_slice(&(*rng.pick(&[3u32, 20, 22, 23, 7, 99])).to_be_bytes());
                }
                script.extend(bytes);
                continue;
            }
        };
        let session_id = if hostility.strikes(rng) && rng.one_in(4) { rng.next_u64() } else { session };
        let last_received = if rng.one_in(3) { sequence(rng.below(8) as u32) } else { None };
        let frame = Frame { sequence_number: sequence(number), session_id, last_received, message };
        let mut bytes = frame.encode().expect("encodes").to_vec();
        if hostility.strikes(rng) && rng.one_in(4) {
            mutate(rng, &mut bytes);
        }
        script.extend(bytes);
    }
    if hostility.0 == 0 || rng.one_in(2) {
        // The session is terminated (12.13.4.6): the calls before it are answered first.
        let terminate = Frame {
            sequence_number: sequence(number.wrapping_add(1) & 0x7fff_ffff),
            session_id: session,
            last_received: None,
            message: Message::TerminateSession,
        };
        script.extend_from_slice(&terminate.encode().expect("encodes"));
    }
    script
}

/// What the server sent on one connection, read until it closed the connection.
struct Received {
    frames: Vec<Frame>,
}

/// Sends `script` in pieces, closes the sending side, then reads until the server closes the connection.
fn play(tcp: &mut TcpStream, rng: &mut Rng, script: &[u8], decoder: &mut Decoder) -> Received {
    let mut at = 0;
    while at < script.len() {
        let end = (at + rng.size(256).max(1)).min(script.len());
        if tcp.write_all(&script[at..end]).is_err() {
            break; // The server has closed the connection already.
        }
        at = end;
    }
    let _ = tcp.shutdown(Shutdown::Write);
    read_until_closed(tcp, decoder)
}

fn read_until_closed(tcp: &mut TcpStream, decoder: &mut Decoder) -> Received {
    let deadline = Instant::now() + CLOSE_LIMIT;
    let mut frames = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the server did not close the connection within {CLOSE_LIMIT:?}");
        // macOS refuses the option on a socket the peer has reset: the connection is closed.
        if tcp.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match tcp.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                decoder.feed(&buffer[..read]);
                while let Some(frame) = decoder.decode().expect("the server sends well-formed messages") {
                    frames.push(frame);
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                panic!("the server did not close the connection within {CLOSE_LIMIT:?}")
            }
            // A reset after a bad message is a closed connection too.
            Err(_) => break,
        }
    }
    Received { frames }
}

/// Reads the first message of the server on a new connection.
fn first_frame(tcp: &mut TcpStream, decoder: &mut Decoder) -> Option<Frame> {
    let deadline = Instant::now() + CLOSE_LIMIT;
    let mut buffer = [0u8; 1024];
    loop {
        if let Some(frame) = decoder.decode().expect("the server sends well-formed messages") {
            return Some(frame);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no answer to the new session request");
        if tcp.set_read_timeout(Some(left)).is_err() {
            return None;
        }
        match tcp.read(&mut buffer) {
            Ok(0) | Err(_) => return None,
            Ok(read) => decoder.feed(&buffer[..read]),
        }
    }
}

/// Calls answered without an exception, over the whole campaign.
static SUCCEEDED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Checks what the server sent: no call was answered with the failure that a panic in the service
/// leaves behind, and every message belongs to the session (or to none, when it refuses one).
fn check_received(received: &Received, session: u64) {
    for frame in &received.frames {
        assert!(frame.session_id == session || frame.session_id == 0, "{frame:?}");
        if let Message::CallResponse { response, .. } = &frame.message {
            let response = CallResponse::decode(response.as_ref()).expect("a response the server encoded");
            match &response.call_response {
                Some(call_response::CallResponse::ExceptionData(exception)) => assert!(
                    !exception.details.contains("failed to execute the service"),
                    "the service failed: {exception:?}"
                ),
                Some(_) => {
                    SUCCEEDED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                None => panic!("a response without content"),
            }
        }
    }
}

fn new_session_request(rng: &mut Rng) -> Vec<u8> {
    let version = if rng.one_in(10) { *rng.pick(&[0u32, 2, u32::MAX]) } else { 1 };
    let frame = Frame {
        sequence_number: Some(SequenceNumber::ZERO),
        session_id: 0,
        last_received: None,
        message: Message::NewSession { protocol_version: version },
    };
    frame.encode().expect("encodes").to_vec()
}

/// One hostile peer: noise from the start, or a session that goes wrong, sometimes followed by a resume
/// request on a new connection.
fn hostile_peer(rng: &mut Rng, address: SocketAddr, calls: &[CallRequest]) {
    let mut tcp = TcpStream::connect(address).expect("connect to the RTI");
    let _ = tcp.set_nodelay(true);
    let mut decoder = Decoder::new(usize::MAX >> 1);
    if rng.one_in(5) {
        let len = rng.size(200);
        let mut noise = rng.bytes(len);
        if rng.one_in(2) {
            noise.splice(0..0, new_session_request(rng).into_iter().take(rng.below(28)));
        }
        let received = play(&mut tcp, rng, &noise, &mut decoder);
        check_received(&received, 0);
        return;
    }
    tcp.write_all(&new_session_request(rng)).expect("send the new session request");
    let Some(status) = first_frame(&mut tcp, &mut decoder) else { return };
    let session = match status.message {
        Message::NewSessionStatus { status: NewSessionStatus::Success } => status.session_id,
        Message::NewSessionStatus { .. } => {
            check_received(&read_until_closed(&mut tcp, &mut decoder), 0);
            return;
        }
        other => panic!("not a new session status: {other:?}"),
    };
    let script = session_script(rng, session, calls);
    let received = play(&mut tcp, rng, &script, &mut decoder);
    check_received(&received, session);
    if rng.one_in(3) {
        // Resume the session, which may have ended, with any numbers.
        let mut tcp = TcpStream::connect(address).expect("connect to the RTI");
        let mut decoder = Decoder::new(usize::MAX >> 1);
        let request = Frame {
            sequence_number: if rng.one_in(8) { None } else { sequence(rng.below(20) as u32) },
            session_id: if rng.one_in(8) { rng.next_u64() } else { session },
            last_received: sequence(rng.below(10) as u32),
            message: Message::ResumeRequest {
                last_received_rti: if rng.one_in(6) { None } else { sequence(rng.below(10) as u32) },
                oldest_available_federate: sequence(rng.below(10) as u32),
            },
        };
        let asked = request.session_id;
        let mut script = request.encode().expect("encodes").to_vec();
        script.extend(session_script(rng, session, calls));
        let received = play(&mut tcp, rng, &script, &mut decoder);
        check_received(&received, asked);
    }
}

/// How many callbacks of `federate` satisfy `predicate`.
fn count(federate: &Federate, predicate: impl Fn(&Callback) -> bool) -> usize {
    federate.callbacks().iter().filter(|callback| predicate(callback)).count()
}

/// Waits until `federate` has more than `before` callbacks that satisfy `predicate`.
fn wait_more(federate: &Federate, what: &str, before: usize, predicate: impl Fn(&Callback) -> bool) {
    let deadline = Instant::now() + common::WAIT;
    while count(federate, &predicate) <= before {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        if federate.rti.callback_model() == Some(CallbackModel::Evoked) {
            let _ =
                federate.rti.evoke_multiple_callbacks(Duration::from_millis(5), Duration::from_millis(50));
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Save files of the server's save directory (`FileSnapshotStore`) replaced by damaged copies, cut
/// copies, noise and the files of other saves: Request Federation Restore refuses them (4.28) or, when the
/// damage still decodes, restores them; the RTI goes on serving the federation either way. Most damaged
/// copies get their checksum computed again, as a deliberate edit would, so that decoding goes deep; a
/// copy damaged in place without it is always refused.
fn damaged_save_files(campaign: &Campaign) -> (usize, usize) {
    let directory = std::env::temp_dir().join(format!("microrti-hostile-saves-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let rti = TestRti::with(|settings| settings.save_directory = Some(directory.clone()));
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    let federates: Vec<Federate> = ["A", "B"]
        .into_iter()
        .map(|name| {
            let federate = Federate::connect(&rti.address(TransportKind::Tcp));
            if name == "A" {
                federate.rti.create_federation_execution("Saved", &fom).expect("created");
            }
            federate.rti.join_federation_execution_with_name(name, "test", "Saved").expect("joined");
            federate
        })
        .collect();
    let saved = |callback: &Callback| matches!(callback, Callback::FederationSaved);
    let instructed = |callback: &Callback| matches!(callback, Callback::InitiateFederateSave { .. });
    let before: Vec<usize> = federates.iter().map(|federate| count(federate, instructed)).collect();
    federates[0].rti.request_federation_save("S").expect("save requested");
    for (federate, before) in federates.iter().zip(&before) {
        wait_more(federate, "the instruction to save", *before, instructed);
        federate.rti.federate_save_begun().expect("save begun");
        federate.rti.federate_save_complete().expect("save complete");
    }
    for federate in &federates {
        wait_more(federate, "the end of the save", 0, saved);
    }
    let file = microrti::FileSnapshotStore::open(&directory).expect("the store").path_of("Saved", "S");
    let good = std::fs::read(&file).expect("the save file");
    let (mut refused, mut restored) = (0, 0);
    let answered = |callback: &Callback| {
        matches!(
            callback,
            Callback::RequestFederationRestoreSucceeded { .. }
                | Callback::RequestFederationRestoreFailed { .. }
        )
    };
    let succeeded =
        |callback: &Callback| matches!(callback, Callback::RequestFederationRestoreSucceeded { .. });
    let to_restore = |callback: &Callback| matches!(callback, Callback::InitiateFederateRestore { .. });
    let ended = |callback: &Callback| {
        matches!(callback, Callback::FederationRestored | Callback::FederationNotRestored { .. })
    };
    for number in campaign.numbers() {
        let mut rng = campaign.rng(number);
        let mut bytes = good.clone();
        // Now and then the intact file, which must be restored: the witness that restores do happen.
        let intact = number % 10 == 0;
        let mut unsealed = false;
        match if intact { 4 } else { rng.below(4) } {
            4 => {}
            0 => bytes.truncate(rng.below(bytes.len())),
            1 => {
                let len = rng.size(64);
                bytes = rng.bytes(len);
            }
            _ => {
                // In place, between the format version and the checksum.
                let mut body = good[..good.len() - 4].to_vec();
                for _ in 0..rng.below(4) + 1 {
                    let at = 9 + rng.below(body.len() - 9);
                    body[at] = rng.next_u64() as u8;
                }
                if rng.one_in(4) {
                    unsealed = body != good[..good.len() - 4];
                    body.extend_from_slice(&good[good.len() - 4..]);
                    bytes = body;
                } else {
                    bytes = common::resealed_save(&body);
                }
            }
        }
        std::fs::write(&file, &bytes).expect("write the damaged save");
        let requester = &federates[rng.below(2)];
        let [answers, successes] = [count(requester, answered), count(requester, succeeded)];
        let progress: Vec<(usize, usize)> =
            federates.iter().map(|federate| (count(federate, to_restore), count(federate, ended))).collect();
        requester.rti.request_federation_restore("S").expect("restore requested");
        wait_more(requester, "the answer to the restore request", answers, answered);
        let restored_now =
            |federate: &Federate| count(federate, |c| matches!(c, Callback::FederationRestored));
        let restorations = restored_now(requester);
        if count(requester, succeeded) > successes {
            // Confirmed: each federate is told to restore, or the RTI could not use the saved state
            // after all (Federation Not Restored, `RTI_UNABLE_TO_RESTORE`).
            for (federate, (instructions, ends)) in federates.iter().zip(&progress) {
                let told_or_ended = |c: &Callback| to_restore(c) || ended(c);
                wait_more(
                    federate,
                    "the instruction to restore or the end",
                    instructions + ends,
                    told_or_ended,
                );
                if count(federate, to_restore) > *instructions {
                    federate.rti.federate_restore_complete().expect("restore complete");
                }
            }
            for (federate, (_, ends)) in federates.iter().zip(&progress) {
                wait_more(federate, "the end of the restore", *ends, ended);
            }
        }
        if restored_now(requester) > restorations {
            restored += 1;
        } else {
            assert!(!intact, "the intact save file was not restored; {}", campaign.replay_hint(number));
            refused += 1;
        }
        if unsealed {
            assert_eq!(count(requester, succeeded), successes, "{}", campaign.replay_hint(number));
        }
        // The federation is served after the restore or its refusal.
        let class = federates[0].rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Soda");
        assert!(class.is_ok(), "{}: {class:?}", campaign.replay_hint(number));
    }
    for federate in federates {
        let _ = federate.rti.resign_federation_execution(ResignAction::CancelThenDeleteThenDivest);
        federate.disconnect();
    }
    rti.shutdown();
    let _ = std::fs::remove_dir_all(&directory);
    (refused, restored)
}

#[test]
fn a_real_server_survives_hostile_peers_and_serves_the_others() {
    fuzz::watch_panics();
    let before = fuzz::panics();
    let rti = TestRti::with(|settings| {
        settings.rti_timeout_purge = Duration::from_millis(300);
        settings.max_message_size = MAX_MESSAGE_SIZE;
    });
    let address = rti.socket_addr(TransportKind::Tcp);
    let fom = restaurant();
    let campaign = Campaign::new("server-peers", 500);
    let report = campaign.run(|rng, _| {
        let calls = sample_calls(rng, &fom);
        hostile_peer(rng, address, &calls);
        assert_eq!(fuzz::panics(), before, "a thread of the server panicked");
    });
    // Every hostile session ends: terminated, ended by a bad message, or purged once inactive.
    let status = rti.wait_until("every hostile session is gone", |status| status.sessions == 0);
    assert!(status.sessions_opened > report.cases / 2, "{status:?}");
    let succeeded = SUCCEEDED.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("server-peers: {} sessions, {succeeded} calls succeeded", status.sessions_opened);
    if report.cases >= 200 {
        // The hostile sessions get somewhere: many of their calls are executed.
        assert!(succeeded as u64 > report.cases / 2, "{succeeded} calls succeeded");
    }
    // A federate that follows the rules is served, over every transport.
    for transport in [TransportKind::Tcp, TransportKind::WebSocket, TransportKind::Tls] {
        let federate = Federate::connect(&rti.address(transport));
        basic_scenario(&federate);
        federate.disconnect();
    }
    assert_eq!(fuzz::panics(), before, "a thread of the server panicked");
    rti.shutdown();

    let (refused, restored) = damaged_save_files(&Campaign::new("server-save-files", 40));
    eprintln!("server-save-files: {refused} damaged save files refused, {restored} restored");
    assert!(refused > 0 && restored > 0, "{refused} save files refused, {restored} restored");
    assert_eq!(fuzz::panics(), before, "a thread of the server panicked");
}
