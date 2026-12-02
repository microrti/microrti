//! Hostile input generated in mass against what the Federate Protocol reads from the network
//! (12.13.4.5 framing, 12.13.4.7 bad messages, the protobuf payloads of Annex D) and against the TLS
//! material an RTI is given: nothing panics, a decoder fails for good after a bad message, the result of
//! decoding a byte stream does not depend on how it is cut, and an announced length is not allocated.
//!
//! The campaigns use the harness of `tests/fuzz/mod.rs`: `MICRORTI_FUZZ_ITERATIONS`, `MICRORTI_FUZZ_SEED`
//! and `MICRORTI_FUZZ_CASE` set their length, their seed and replay one case.

mod common;
mod fuzz;

use bytes::Bytes;
use fuzz::{Campaign, Rng, mutate};
use microrti_fedpro::frame::{
    DEFAULT_MAX_MESSAGE_SIZE, Decoder, Frame, FrameError, HEADER_SIZE, Header, Message, MessageType,
    NewSessionStatus, ResumeStatus, decode_call_request, decode_call_response, decode_callback_request,
    decode_callback_response,
};
use microrti_fedpro::{Endpoint, SequenceNumber, ServerTls};
use microrti_proto::{
    AttributeHandle, AttributeHandleValue, AttributeHandleValueMap, CallRequest, CallResponse,
    CallbackRequest, CallbackResponse, CallbackSucceeded, DiscoverObjectInstance, ExceptionData,
    GetObjectClassHandleRequest, JoinFederationExecutionWithNameRequest, LogicalTime, Message as _,
    ObjectClassHandle, ObjectInstanceHandle, TimeAdvanceGrant, UpdateAttributeValuesRequest, call_request,
    call_response, callback_request, callback_response,
};

/// Packet sizes at the edges of what a header may announce.
const PACKET_SIZES: [u32; 14] =
    [0, 1, 23, 24, 25, 27, 28, 31, 32, 0x7fff_ffff, 0x8000_0000, 0xffff_fffe, 0xffff_ffff, 1024 * 1024];

/// Message type codes: the twelve of Table 34 and values next to them.
const TYPE_CODES: [u32; 20] =
    [1, 2, 3, 4, 5, 6, 10, 11, 20, 21, 22, 23, 0, 7, 9, 12, 19, 24, 99, 0xffff_ffff];

/// Maximum message sizes of the decoders under test.
const MAX_SIZES: [usize; 8] = [0, 24, 27, 28, 64, 1024, 65536, DEFAULT_MAX_MESSAGE_SIZE];

fn sequence_field(rng: &mut Rng) -> u32 {
    {
        let random = rng.next_u32();
        *rng.pick(&[0, 1, 2, 0x7fff_fffe, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, random])
    }
}

fn sequence_number(rng: &mut Rng) -> Option<SequenceNumber> {
    SequenceNumber::new(sequence_field(rng))
}

/// Valid encodings of the four HLA payloads, as seeds of the mutations.
fn sample_payloads() -> Vec<Vec<u8>> {
    use call_request::CallRequest as Req;
    use call_response::CallResponse as Resp;
    use callback_request::CallbackRequest as Cb;
    let handle = |n: u8| Bytes::from(vec![0, 0, 0, n]);
    let values = AttributeHandleValueMap {
        attribute_handle_value: vec![
            AttributeHandleValue {
                attribute_handle: Some(AttributeHandle { data: handle(3) }),
                value: handle(7),
            },
            AttributeHandleValue {
                attribute_handle: Some(AttributeHandle { data: handle(4) }),
                value: Bytes::from_static(b"\x00\x00\x00\x02ab"),
            },
        ],
    };
    let requests = [
        Req::GetObjectClassHandleRequest(GetObjectClassHandleRequest {
            object_class_name: "HLAobjectRoot.Food.Drink".into(),
        }),
        Req::JoinFederationExecutionWithNameRequest(JoinFederationExecutionWithNameRequest {
            federate_name: "Chef".into(),
            federate_type: "Cook".into(),
            federation_name: "Lunch".into(),
        }),
        Req::UpdateAttributeValuesRequest(UpdateAttributeValuesRequest {
            object_instance: Some(ObjectInstanceHandle { data: Bytes::from(vec![0, 0, 0, 0, 0, 0, 0, 9]) }),
            attribute_values: Some(values),
            user_supplied_tag: Bytes::from_static(b"tag"),
        }),
    ];
    let mut payloads: Vec<Vec<u8>> = requests
        .into_iter()
        .map(|request| CallRequest { call_request: Some(request) }.encode_to_vec())
        .collect();
    payloads.push(
        CallResponse {
            call_response: Some(Resp::ExceptionData(ExceptionData {
                exception_name: "NameNotFound".into(),
                details: "no such class".into(),
            })),
        }
        .encode_to_vec(),
    );
    payloads.push(
        CallbackRequest {
            callback_request: Some(Cb::DiscoverObjectInstance(DiscoverObjectInstance {
                object_instance: Some(ObjectInstanceHandle { data: handle(1) }),
                object_class: Some(ObjectClassHandle { data: handle(2) }),
                object_instance_name: "Soup".into(),
                producing_federate: None,
            })),
        }
        .encode_to_vec(),
    );
    payloads.push(
        CallbackRequest {
            callback_request: Some(Cb::TimeAdvanceGrant(TimeAdvanceGrant {
                time: Some(LogicalTime { data: Bytes::from(1.5f64.to_be_bytes().to_vec()) }),
            })),
        }
        .encode_to_vec(),
    );
    payloads.push(
        CallbackResponse {
            callback_response: Some(callback_response::CallbackResponse::CallbackSucceeded(
                CallbackSucceeded {},
            )),
        }
        .encode_to_vec(),
    );
    payloads
}

/// A protobuf payload: a sample, a mutated sample or noise.
fn payload(rng: &mut Rng, samples: &[Vec<u8>]) -> Vec<u8> {
    match rng.below(3) {
        0 => rng.pick(samples).clone(),
        1 => {
            let mut bytes = rng.pick(samples).clone();
            mutate(rng, &mut bytes);
            bytes
        }
        _ => {
            let len = rng.size(64);
            rng.bytes(len)
        }
    }
}

/// A well-formed message of any of the twelve types with random header fields.
fn valid_frame(rng: &mut Rng, samples: &[Vec<u8>]) -> Vec<u8> {
    let message = match rng.below(12) {
        0 => {
            let random = rng.next_u32();
            Message::NewSession { protocol_version: *rng.pick(&[0, 1, 2, random]) }
        }
        1 => Message::NewSessionStatus { status: NewSessionStatus::from_code(*rng.pick(&[0, 1, 2, 99, 5])) },
        2 => Message::Heartbeat,
        3 => Message::HeartbeatResponse { in_response_to: sequence_field(rng) },
        4 => Message::TerminateSession,
        5 => Message::SessionTerminated,
        6 => Message::ResumeRequest {
            last_received_rti: sequence_number(rng),
            oldest_available_federate: sequence_number(rng),
        },
        7 => Message::ResumeStatus {
            status: ResumeStatus::from_code(*rng.pick(&[0, 1, 2, 99, 7])),
            last_received_federate: sequence_number(rng),
        },
        8 => Message::CallRequest(Bytes::from(payload(rng, samples))),
        9 => Message::CallResponse {
            in_response_to: sequence_field(rng),
            response: payload(rng, samples).into(),
        },
        10 => Message::CallbackRequest(Bytes::from(payload(rng, samples))),
        _ => Message::CallbackResponse {
            in_response_to: sequence_field(rng),
            response: payload(rng, samples).into(),
        },
    };
    let frame = Frame {
        sequence_number: sequence_number(rng),
        session_id: {
            let random = rng.next_u64();
            *rng.pick(&[0, 1, u64::MAX, random])
        },
        last_received: sequence_number(rng),
        message,
    };
    frame.encode().expect("a small message encodes").to_vec()
}

/// A header with every field chosen freely, followed by a payload whose length need not match it.
fn raw_frame(rng: &mut Rng) -> Vec<u8> {
    let mut bytes = Vec::new();
    let packet_size = if rng.one_in(2) { *rng.pick(&PACKET_SIZES) } else { 24 + rng.size(40) as u32 };
    bytes.extend_from_slice(&packet_size.to_be_bytes());
    bytes.extend_from_slice(&sequence_field(rng).to_be_bytes());
    bytes.extend_from_slice(&rng.next_u64().to_be_bytes());
    bytes.extend_from_slice(&sequence_field(rng).to_be_bytes());
    bytes.extend_from_slice(&rng.pick(&TYPE_CODES).to_be_bytes());
    let len = rng.size(48);
    bytes.extend(rng.bytes(len));
    bytes
}

/// A byte stream of a few pieces, valid or not.
fn hostile_stream(rng: &mut Rng, samples: &[Vec<u8>]) -> Vec<u8> {
    let mut stream = Vec::new();
    for _ in 0..rng.below(6) + 1 {
        match rng.below(6) {
            0 | 1 => stream.extend(valid_frame(rng, samples)),
            2 => stream.extend(raw_frame(rng)),
            3 => {
                let len = rng.size(64);
                stream.extend(rng.bytes(len));
            }
            4 => {
                let mut frame = valid_frame(rng, samples);
                frame.truncate(rng.below(frame.len()));
                stream.extend(frame);
            }
            _ => {
                let mut frame = valid_frame(rng, samples);
                mutate(rng, &mut frame);
                stream.extend(frame);
            }
        }
    }
    stream
}

/// What a decoder makes of a stream: the messages up to the first error, the error, and whether the
/// stream ends between two messages.
#[derive(Debug, PartialEq)]
struct Outcome {
    frames: Vec<Frame>,
    error: Option<FrameError>,
    between_messages: bool,
}

/// Checks one decoded message: its encoding decodes to itself, and its payload can be handed to the
/// protobuf decoders.
fn check_frame(frame: &Frame, max: usize) {
    if let Message::Oversized { message_type, size, .. } = &frame.message {
        assert!(message_type.is_hla(), "only an HLA message is dropped: {frame:?}");
        assert!(*size as usize > max.max(HEADER_SIZE), "{frame:?} is not larger than {max}");
        assert!(frame.encode().is_err(), "an oversized message cannot be encoded");
        return;
    }
    let encoded = frame.encode().expect("a decoded message encodes");
    assert!(encoded.len() <= max.max(HEADER_SIZE));
    assert_eq!(Frame::decode(&encoded, max).as_ref(), Ok(frame));
    let header = Header::decode(encoded[..HEADER_SIZE].try_into().expect("a header")).expect("valid header");
    assert_eq!(header.message_type, frame.message_type());
    match &frame.message {
        Message::CallRequest(body) => {
            let _ = decode_call_request(body);
        }
        Message::CallResponse { response, .. } => {
            let _ = decode_call_response(response);
        }
        Message::CallbackRequest(body) => {
            let _ = decode_callback_request(body);
        }
        Message::CallbackResponse { response, .. } => {
            let _ = decode_callback_response(response);
        }
        _ => {}
    }
}

/// Decodes a stream, given in pieces whose sizes `pieces` draws (all at once when `None`).
fn decode_stream(stream: &[u8], max: usize, mut pieces: Option<&mut Rng>) -> Outcome {
    let mut decoder = Decoder::new(max);
    let mut outcome = Outcome { frames: Vec::new(), error: None, between_messages: true };
    let mut fed = 0;
    while fed < stream.len() && outcome.error.is_none() {
        let piece = match pieces.as_deref_mut() {
            Some(rng) => rng.size(40).max(1),
            None => stream.len(),
        };
        let end = (fed + piece).min(stream.len());
        decoder.feed(&stream[fed..end]);
        fed = end;
        loop {
            match decoder.decode() {
                Ok(Some(frame)) => {
                    check_frame(&frame, max);
                    outcome.frames.push(frame);
                }
                Ok(None) => break,
                Err(error) => {
                    assert_ne!(error, FrameError::Poisoned, "the first error names the defect");
                    assert_eq!(decoder.decode(), Err(FrameError::Poisoned), "the decoder stays failed");
                    outcome.error = Some(error);
                    break;
                }
            }
        }
        // Nothing is reserved on the word of a header: what is held stays near what was received.
        let capacity = decoder.buffer_mut().capacity();
        assert!(capacity <= 4 * fed + 2 * 1024 * 1024, "{capacity} octets reserved for {fed} received");
        assert!(decoder.buffered() <= fed);
    }
    outcome.between_messages = outcome.error.is_none() && decoder.is_between_messages();
    outcome
}

#[test]
fn hostile_byte_streams_never_panic_and_decode_the_same_whatever_their_cuts() {
    let samples = sample_payloads();
    let mut messages = 0;
    let mut errors = 0;
    let report = Campaign::new("fedpro-streams", 50000).run(|rng, _| {
        let stream = hostile_stream(rng, &samples);
        let max = *rng.pick(&MAX_SIZES);
        let whole = decode_stream(&stream, max, None);
        let cut = decode_stream(&stream, max, Some(rng));
        assert_eq!(whole, cut, "decoding depends on how the stream is cut");
        messages += whole.frames.len();
        errors += usize::from(whole.error.is_some());
    });
    // The generator reaches both sides: many messages are decoded and many streams are refused.
    if report.cases >= 1000 {
        assert!(messages > report.cases as usize / 4, "{messages} messages in {} streams", report.cases);
        assert!(errors > report.cases as usize / 10, "{errors} refused streams in {}", report.cases);
    }
}

#[test]
fn an_announced_length_is_not_reserved() {
    // Every packet size of a well-formed HLA header, against every maximum size: the decoder holds no
    // more than what arrived, plus at most a megabyte reserved ahead.
    for max in MAX_SIZES {
        for size in PACKET_SIZES.into_iter().chain([64 * 1024 * 1024, 64 * 1024 * 1024 + 1]) {
            for code in [20u32, 21, 22, 23] {
                let mut header = Vec::new();
                header.extend_from_slice(&size.to_be_bytes());
                header.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 9, 0x80, 0, 0, 0]);
                header.extend_from_slice(&code.to_be_bytes());
                header.extend_from_slice(&[0, 0, 0, 1, 2, 3]);
                let mut decoder = Decoder::new(max);
                decoder.feed(&header);
                let _ = decoder.decode();
                let capacity = decoder.buffer_mut().capacity();
                assert!(
                    capacity <= 2 * 1024 * 1024,
                    "{capacity} octets for a header announcing {size} (max {max})"
                );
            }
        }
    }
}

#[test]
fn hostile_protobuf_payloads_never_panic() {
    let samples = sample_payloads();
    let mut accepted = 0usize;
    let report = Campaign::new("fedpro-protobuf", 50000).run(|rng, _| {
        let bytes = payload(rng, &samples);
        if let Ok(request) = decode_call_request(&bytes) {
            accepted += 1;
            assert_eq!(decode_call_request(&request.encode_to_vec()), Ok(request));
        }
        if let Ok(response) = decode_call_response(&bytes) {
            assert_eq!(decode_call_response(&response.encode_to_vec()), Ok(response));
        }
        if let Ok(callback) = decode_callback_request(&bytes) {
            assert_eq!(decode_callback_request(&callback.encode_to_vec()), Ok(callback));
        }
        if let Ok(answer) = decode_callback_response(&bytes) {
            assert_eq!(decode_callback_response(&answer.encode_to_vec()), Ok(answer));
        }
    });
    if report.cases >= 1000 {
        assert!(accepted > report.cases as usize / 10, "{accepted} call requests decoded");
    }
    // A length-delimited field that announces more than there is fails without reserving it.
    let mut huge = vec![0x0a, 0xff, 0xff, 0xff, 0xff, 0x07];
    huge.extend_from_slice(&[0; 16]);
    for decode in [
        |b: &[u8]| decode_call_request(b).err(),
        |b: &[u8]| decode_call_response(b).err(),
        |b: &[u8]| decode_callback_request(b).err(),
        |b: &[u8]| decode_callback_response(b).err(),
    ] {
        assert!(matches!(decode(&huge), Some(FrameError::Payload { .. })));
    }
}

#[test]
fn message_type_codes_outside_table_34_are_refused_whatever_follows() {
    let mut rng = Rng::new(0x1516_1213_4500_0007);
    for code in (0u32..64).chain([0x7fff_ffff, 0x8000_0000, 0xffff_ffff]) {
        for _ in 0..8 {
            let mut bytes = Vec::new();
            let size = 24 + rng.size(16) as u32;
            bytes.extend_from_slice(&size.to_be_bytes());
            bytes.extend(rng.bytes(16));
            bytes.extend_from_slice(&code.to_be_bytes());
            bytes.extend(rng.bytes(size as usize - 24));
            let result = Frame::decode(&bytes, 1024);
            match MessageType::from_code(code) {
                None => assert_eq!(result, Err(FrameError::UnknownMessageType(code))),
                Some(message_type) => {
                    if let Ok(frame) = result {
                        assert_eq!(frame.message_type(), message_type);
                    }
                }
            }
        }
    }
}

// --- TLS material and addresses --------------------------------------------------------------------------

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (i, b)| word | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                text.push(char::from(BASE64[(word >> (18 - 6 * i)) as usize & 63]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

fn unbase64(text: &str) -> Vec<u8> {
    let sextets: Vec<u32> =
        text.bytes().filter_map(|c| BASE64.iter().position(|b| *b == c).map(|p| p as u32)).collect();
    let mut bytes = Vec::new();
    for chunk in sextets.chunks(4) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (i, s)| word | (s << (18 - 6 * i)));
        for i in 0..chunk.len().saturating_sub(1) {
            bytes.push((word >> (16 - 8 * i)) as u8);
        }
    }
    bytes
}

/// The label and the DER of the first PEM block of `pem`.
fn first_block(pem: &str) -> (String, Vec<u8>) {
    let begin = pem.find("-----BEGIN ").expect("a PEM block");
    let label_end = pem[begin + 11..].find("-----").expect("a PEM label") + begin + 11;
    let label = pem[begin + 11..label_end].to_owned();
    let body_end = pem.find("-----END ").expect("the end of a PEM block");
    (label, unbase64(&pem[label_end + 5..body_end]))
}

fn pem(label: &str, der: &[u8]) -> String {
    let body = base64(der);
    let lines: Vec<&str> =
        body.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).expect("ascii")).collect();
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
}

/// A PEM text derived from `original`: its DER mutated, its text mutated, its label changed, cut, or
/// replaced by noise.
fn mutated_pem(rng: &mut Rng, original: &str) -> Vec<u8> {
    let (label, der) = first_block(original);
    match rng.below(5) {
        0 | 1 => {
            let mut der = der;
            mutate(rng, &mut der);
            pem(&label, &der).into_bytes()
        }
        2 => {
            let mut text = original.as_bytes().to_vec();
            mutate(rng, &mut text);
            text
        }
        3 => {
            let other = rng.pick(&["CERTIFICATE", "PRIVATE KEY", "EC PRIVATE KEY", "RSA PRIVATE KEY", "X"]);
            let mut der = der;
            if rng.one_in(2) {
                mutate(rng, &mut der);
            }
            pem(other, &der).into_bytes()
        }
        _ => {
            let len = rng.size(200);
            pem(&label, &rng.bytes(len)).into_bytes()
        }
    }
}

#[test]
fn hostile_tls_material_is_refused_without_panicking() {
    let algorithms = [&rcgen::PKCS_ECDSA_P256_SHA256, &rcgen::PKCS_ECDSA_P384_SHA384, &rcgen::PKCS_ED25519];
    let material: Vec<(String, String)> = algorithms
        .iter()
        .map(|algorithm| {
            let key = rcgen::KeyPair::generate_for(algorithm).expect("a key pair");
            let params = rcgen::CertificateParams::new(vec!["localhost".to_owned()]).expect("parameters");
            let certificate = params.self_signed(&key).expect("a certificate");
            (certificate.pem(), key.serialize_pem())
        })
        .collect();
    for (certificate, key) in &material {
        assert_eq!(ServerTls::from_pem(certificate.clone(), key.clone()).check(), Ok(()));
    }
    let mut refused = 0;
    let report = Campaign::new("fedpro-tls", 2000).run(|rng, _| {
        let (certificate, key) = rng.pick(&material).clone();
        let (certificate, key) = match rng.below(3) {
            0 => (mutated_pem(rng, &certificate), key.into_bytes()),
            1 => (certificate.into_bytes(), mutated_pem(rng, &key)),
            _ => (mutated_pem(rng, &certificate), mutated_pem(rng, &key)),
        };
        let tls = ServerTls::from_pem(certificate, key);
        let _ = tls.private_key_is_encrypted();
        if let Err(error) = tls.check() {
            refused += 1;
            assert!(matches!(error, microrti_fedpro::FedProError::Config(_)), "{error:?}");
            assert!(!error.to_string().is_empty());
        }
    });
    if report.cases >= 300 {
        assert!(refused > report.cases as usize / 2, "only {refused} of {} refused", report.cases);
    }
}

#[test]
fn hostile_addresses_are_refused_without_panicking() {
    const PIECES: [&str; 24] = [
        "tcp://",
        "tls://",
        "ws://",
        "wss://",
        "http://",
        "://",
        "[",
        "]",
        "::1",
        "localhost",
        "127.0.0.1",
        ":",
        ":0",
        ":65535",
        ":65536",
        ":-1",
        "/",
        "/path",
        "?",
        "#",
        "@",
        "%",
        "é",
        " ",
    ];
    let mut parsed = 0;
    Campaign::new("fedpro-addresses", 10000).run(|rng, _| {
        let mut text = String::new();
        for _ in 0..rng.below(6) {
            if rng.one_in(4) {
                text.push(char::from_u32(rng.below(0x3000) as u32).unwrap_or('x'));
            } else {
                text.push_str(PIECES[rng.below(PIECES.len())]);
            }
        }
        if let Ok(endpoint) = text.parse::<Endpoint>() {
            parsed += 1;
            assert!(!endpoint.host.is_empty() && endpoint.port != 0, "{text:?}");
            let _ = (endpoint.to_string(), endpoint.authority());
        }
    });
    assert!(parsed > 0);
}

// --- a federate against a hostile RTI --------------------------------------------------------------------

/// What a hostile RTI sends after the new session request: a status (valid or not), then messages of
/// the session (valid, out of order, of the wrong session, malformed or noise), then it hangs up.
fn hostile_rti_script(rng: &mut Rng, samples: &[Vec<u8>], session: u64) -> Vec<u8> {
    let mut script = Vec::new();
    if rng.one_in(6) {
        script.extend(hostile_stream(rng, samples));
        return script;
    }
    let status = Frame::new(
        SequenceNumber::new(1).expect("1"),
        session,
        None,
        Message::NewSessionStatus { status: NewSessionStatus::Success },
    );
    script.extend_from_slice(&status.encode().expect("encodes"));
    let mut number = 2u32;
    for _ in 0..rng.below(12) {
        number = match rng.below(8) {
            0 => number.saturating_sub(rng.below(3) as u32),
            1 => rng.next_u32() & 0x7fff_ffff,
            _ => number + 1,
        };
        let callback = || {
            use callback_request::CallbackRequest as Cb;
            CallbackRequest {
                callback_request: Some(Cb::TimeAdvanceGrant(TimeAdvanceGrant {
                    time: Some(LogicalTime { data: Bytes::from(2.0f64.to_be_bytes().to_vec()) }),
                })),
            }
        };
        let in_response_to = *rng.pick(&[0, 1, 2, 3, number, 0x8000_0000]);
        let message = match rng.below(9) {
            0 | 1 => Message::callback_request(&callback()),
            2 => Message::CallbackRequest(Bytes::from(payload(rng, samples))),
            3 => Message::CallResponse { in_response_to, response: Bytes::from(payload(rng, samples)) },
            4 => Message::HeartbeatResponse { in_response_to },
            5 => Message::SessionTerminated,
            6 => Message::ResumeStatus {
                status: ResumeStatus::Ok,
                last_received_federate: sequence_number(rng),
            },
            7 => Message::Heartbeat,
            _ => {
                script.extend(hostile_stream(rng, samples));
                continue;
            }
        };
        let session_id = if rng.one_in(10) { rng.next_u64() } else { session };
        let frame =
            Frame { sequence_number: SequenceNumber::new(number), session_id, last_received: None, message };
        let mut bytes = frame.encode().expect("encodes").to_vec();
        if rng.one_in(10) {
            mutate(rng, &mut bytes);
        }
        script.extend(bytes);
    }
    script
}

/// Bounds one step of a case, so that a step that never ends is named.
async fn step<F: Future>(what: &str, future: F) -> F::Output {
    match tokio::time::timeout(std::time::Duration::from_secs(10), future).await {
        Ok(output) => output,
        Err(_) => panic!("{what} did not end within 10 s"),
    }
}

async fn hostile_rti_case(rng: &mut Rng, samples: &[Vec<u8>]) {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind port 0");
    let port = listener.local_addr().expect("local address").port();
    let session = rng.next_u64() | 1;
    let script = hostile_rti_script(rng, samples, session);
    let pieces: Vec<usize> = (0..script.len()).map(|_| rng.size(64).max(1)).collect();
    let rti = tokio::spawn(async move {
        // One connection only: a reconnection is refused, so the federate gives up soon.
        let Ok((mut tcp, _)) = listener.accept().await else { return };
        drop(listener);
        let mut request = [0u8; 28];
        if tcp.read_exact(&mut request).await.is_err() {
            return;
        }
        let mut at = 0;
        for piece in pieces {
            if at >= script.len() {
                break;
            }
            let end = (at + piece).min(script.len());
            if tcp.write_all(&script[at..end]).await.is_err() {
                return;
            }
            at = end;
        }
        // Read what the federate says for a moment, then hang up.
        let mut sink = [0u8; 4096];
        let _ = tokio::time::timeout(Duration::from_millis(20), tcp.read(&mut sink)).await;
    });
    let mut config = microrti_fedpro::ClientConfig::new(Endpoint::tcp("127.0.0.1", port));
    config.connect_timeout = Duration::from_secs(2);
    config.new_session_timeout = Duration::from_millis(300);
    config.startup_attempts = 1;
    config.fed_timeout_reconnect = Duration::from_millis(200);
    config.reconnect_interval = Duration::from_millis(20);
    config.terminate_timeout = Duration::from_millis(300);
    // Small limits now and then: call responses and callbacks of the script arrive oversized.
    config.max_message_size = *rng.pick(&[64, 300, 4096, DEFAULT_MAX_MESSAGE_SIZE, DEFAULT_MAX_MESSAGE_SIZE]);
    let connected = step("the session start-up", microrti_fedpro::ClientSession::connect(config)).await;
    if let Ok((client, mut callbacks)) = connected {
        let answering = tokio::spawn(async move {
            while let Some(callback) = callbacks.next().await {
                callback.succeed();
            }
        });
        let calls: Vec<_> = (0..3).map(|_| client.start_call(&CallRequest { call_request: None })).collect();
        for call in calls {
            // Every call ends: answered, or failed with the session.
            let _ = step("a call", call.wait()).await;
        }
        if rng.one_in(3) {
            let _ = step("the termination", client.terminate()).await;
        }
        let state = step("the session", client.closed()).await;
        assert!(!state.is_active(), "{state:?}");
        drop(client);
        let _ = step("the callback stream", answering).await;
    }
    // The hostile RTI ends once the federate is gone; it is not the subject of the test.
    rti.abort();
    let _ = rti.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_federate_survives_a_hostile_rti() {
    fuzz::watch_panics();
    let before = fuzz::panics();
    let samples = sample_payloads();
    let campaign = Campaign::new("fedpro-hostile-rti", 100);
    let started = std::time::Instant::now();
    for number in campaign.numbers() {
        let mut rng = campaign.rng(number);
        let case = hostile_rti_case(&mut rng, &samples);
        let bounded = tokio::time::timeout(std::time::Duration::from_secs(20), case);
        // A step that does not end panics in the case: the case is named all the same.
        let ended = match futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(bounded)).await {
            Ok(ended) => ended,
            Err(panic) => {
                eprintln!("{}", campaign.replay_hint(number));
                std::panic::resume_unwind(panic);
            }
        };
        assert!(ended.is_ok(), "the session did not end; {}", campaign.replay_hint(number));
        assert_eq!(fuzz::panics(), before, "a task panicked; {}", campaign.replay_hint(number));
    }
    eprintln!("fedpro-hostile-rti: {} cases in {:?}", campaign.numbers().count(), started.elapsed());
}

// --- an RTI against hostile WebSocket peers --------------------------------------------------------------

/// What a hostile federate sends in its session: calls, heartbeats, callback responses and the end of
/// the session, numbered in order most of the time, mixed with the pieces of a hostile stream.
fn federate_script(rng: &mut Rng, samples: &[Vec<u8>], session: u64) -> Vec<u8> {
    let mut script = Vec::new();
    let mut number = 0u32;
    for _ in 0..rng.below(10) + 1 {
        number = if rng.one_in(10) { rng.next_u32() & 0x7fff_ffff } else { number + 1 };
        let in_response_to = rng.below(6) as u32;
        let message = match rng.below(10) {
            0..=4 => Message::CallRequest(Bytes::from(payload(rng, samples))),
            5 => Message::Heartbeat,
            6 => Message::CallbackResponse { in_response_to, response: Bytes::from(payload(rng, samples)) },
            7 => Message::TerminateSession,
            _ => {
                script.extend(hostile_stream(rng, samples));
                continue;
            }
        };
        let frame = Frame::new(SequenceNumber::new(number).expect("31 bits"), session, None, message);
        script.extend_from_slice(&frame.encode().expect("encodes"));
    }
    script
}

/// Largest message the RTI of the WebSocket campaign accepts.
const WS_MAX_MESSAGE_SIZE: usize = 4096;

async fn websocket_peer(rng: &mut Rng, url: &str, samples: &[Vec<u8>]) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let (mut websocket, _) = step("the WebSocket handshake", tokio_tungstenite::connect_async(url))
        .await
        .expect("WebSocket handshake");
    let mut decoder = Decoder::new(DEFAULT_MAX_MESSAGE_SIZE);
    let script = if rng.one_in(5) {
        hostile_stream(rng, samples)
    } else {
        let request = Frame {
            sequence_number: Some(SequenceNumber::ZERO),
            session_id: 0,
            last_received: None,
            message: Message::NewSession { protocol_version: 1 },
        }
        .encode()
        .expect("encodes");
        let cut = rng.below(request.len());
        for piece in [request.slice(..cut), request.slice(cut..)] {
            websocket.send(WsMessage::Binary(piece)).await.expect("send the new session request");
        }
        let status = loop {
            match step("the new session status", websocket.next()).await {
                Some(Ok(WsMessage::Binary(data))) => {
                    decoder.feed(&data);
                    if let Some(frame) = decoder.decode().expect("the RTI sends well-formed messages") {
                        break frame;
                    }
                }
                Some(Ok(WsMessage::Text(_))) => panic!("the RTI sent a text frame"),
                Some(Ok(_)) => {}
                Some(Err(error)) => panic!("no new session status: {error}"),
                None => panic!("no new session status: the connection was closed"),
            }
        };
        assert_eq!(status.message, Message::NewSessionStatus { status: NewSessionStatus::Success });
        federate_script(rng, samples, status.session_id)
    };
    // The script in binary messages of any size, with control frames, text frames and messages far above
    // the limit now and then.
    let mut at = 0;
    while at < script.len() {
        let end = (at + rng.size(80).max(1)).min(script.len());
        let message = match rng.below(40) {
            0 => WsMessage::Text("not the protocol".into()),
            1 => WsMessage::Ping(Bytes::from_static(b"ping")),
            2 => WsMessage::Pong(Bytes::new()),
            3 => WsMessage::Binary(Bytes::from(vec![0u8; WS_MAX_MESSAGE_SIZE + 1024 * 1024 + 1])),
            _ => {
                let piece = Bytes::copy_from_slice(&script[at..end]);
                at = end;
                WsMessage::Binary(piece)
            }
        };
        if websocket.send(message).await.is_err() {
            break; // The RTI has ended the session already.
        }
    }
    if rng.one_in(4) {
        // A peer that has said everything may also just leave.
        return;
    }
    // A peer that follows the protocol may stay as long as it likes: this one closes the connection
    // (12.13.5.2), and whatever the RTI sends until it closes its side is binary and well formed.
    let _ = websocket.close(None).await;
    loop {
        match step("the end of the connection", websocket.next()).await {
            Some(Ok(WsMessage::Binary(data))) => {
                decoder.feed(&data);
                while decoder.decode().expect("the RTI sends well-formed messages").is_some() {}
            }
            Some(Ok(WsMessage::Text(_))) => panic!("the RTI sent a text frame"),
            Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => break,
            Some(Ok(_)) => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_rti_survives_hostile_websocket_peers_and_serves_the_others() {
    use std::time::Duration;

    fuzz::watch_panics();
    let before = fuzz::panics();
    let mut config =
        microrti_fedpro::ServerConfig::new(vec![microrti_fedpro::ListenerConfig::ws(common::loopback())]);
    config.max_message_size = WS_MAX_MESSAGE_SIZE;
    config.rti_timeout_purge = Duration::from_millis(200);
    config.handshake_timeout = Duration::from_secs(3);
    let server = common::TestServer::start(config).await;
    let port = server.addr().port();
    let url = format!("ws://127.0.0.1:{port}/");
    let samples = sample_payloads();
    let campaign = Campaign::new("fedpro-websocket-peers", 60);
    for number in campaign.numbers() {
        let mut rng = campaign.rng(number);
        let peer = websocket_peer(&mut rng, &url, &samples);
        if let Err(panic) = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(peer)).await {
            eprintln!("{}", campaign.replay_hint(number));
            std::panic::resume_unwind(panic);
        }
        assert_eq!(fuzz::panics(), before, "a task of the RTI panicked; {}", campaign.replay_hint(number));
    }
    // Every hostile session ends, and a federate that follows the rules is served.
    common::wait_until("every hostile session is gone", || server.handle.session_count() == 0).await;
    let endpoint = Endpoint::ws("127.0.0.1", port);
    let (client, _callbacks) =
        microrti_fedpro::ClientSession::connect(common::client_config(endpoint)).await.expect("a session");
    let response = client.call(common::echo_request("afterwards")).await.expect("a response");
    assert_eq!(common::echoed(&response), "afterwards");
    client.terminate().await.expect("terminated");
    let service = server.stop().await;
    assert!(service.violations().is_empty(), "{:?}", service.violations());
    assert_eq!(fuzz::panics(), before, "a task of the RTI panicked");
}
