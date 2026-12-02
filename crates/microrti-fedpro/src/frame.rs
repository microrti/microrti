//! Message framing of the Federate Protocol session layer (IEEE 1516.1-2025, 12.13.4.5), without any I/O.
//!
//! Every message starts with a 24-byte big-endian header (Table 33) followed by a payload whose layout
//! depends on the message type (Tables 34 to 46). [`Frame`] is one decoded message, [`Frame::encode`]
//! produces its wire form and [`Decoder`] extracts messages from a byte stream in which they may be
//! concatenated or split at arbitrary positions.
//!
//! The payloads of the four HLA message types are the protobuf encodings of
//! [`CallRequest`], [`CallResponse`], [`CallbackRequest`] and [`CallbackResponse`]; this module carries
//! them as opaque bytes and offers typed constructors and accessors.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse, Message as _};

use crate::seq::SequenceNumber;

/// Size of the message header in bytes.
pub const HEADER_SIZE: usize = 24;

/// Protocol version announced in `CTRL_NEW_SESSION` for HLA 4.
pub const PROTOCOL_VERSION: u32 = 1;

/// Session identifier meaning "no session".
pub const NO_SESSION_ID: u64 = 0;

/// Default bound on the size of one message, header included (64 MiB).
pub const DEFAULT_MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

/// Largest allocation made for a message of which only the header has arrived.
const EAGER_RESERVE: usize = 1024 * 1024;

/// Offset of the last-received field in an encoded message.
const LAST_RECEIVED_OFFSET: usize = 16;

/// The twelve message types (Table 34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageType {
    /// `CTRL_NEW_SESSION` (1), federate to RTI.
    NewSession,
    /// `CTRL_NEW_SESSION_STATUS` (2), RTI to federate.
    NewSessionStatus,
    /// `CTRL_HEARTBEAT` (3), federate to RTI.
    Heartbeat,
    /// `CTRL_HEARTBEAT_RESPONSE` (4), RTI to federate.
    HeartbeatResponse,
    /// `CTRL_TERMINATE_SESSION` (5), federate to RTI.
    TerminateSession,
    /// `CTRL_SESSION_TERMINATED` (6), RTI to federate.
    SessionTerminated,
    /// `CTRL_RESUME_REQUEST` (10), federate to RTI.
    ResumeRequest,
    /// `CTRL_RESUME_STATUS` (11), RTI to federate.
    ResumeStatus,
    /// `HLA_CALL_REQUEST` (20), federate to RTI.
    CallRequest,
    /// `HLA_CALL_RESPONSE` (21), RTI to federate.
    CallResponse,
    /// `HLA_CALLBACK_REQUEST` (22), RTI to federate.
    CallbackRequest,
    /// `HLA_CALLBACK_RESPONSE` (23), federate to RTI.
    CallbackResponse,
}

impl MessageType {
    /// All message types, in the order of Table 34.
    pub const ALL: [MessageType; 12] = [
        MessageType::NewSession,
        MessageType::NewSessionStatus,
        MessageType::Heartbeat,
        MessageType::HeartbeatResponse,
        MessageType::TerminateSession,
        MessageType::SessionTerminated,
        MessageType::ResumeRequest,
        MessageType::ResumeStatus,
        MessageType::CallRequest,
        MessageType::CallResponse,
        MessageType::CallbackRequest,
        MessageType::CallbackResponse,
    ];

    /// The value of the message type field.
    pub const fn code(self) -> u32 {
        match self {
            MessageType::NewSession => 1,
            MessageType::NewSessionStatus => 2,
            MessageType::Heartbeat => 3,
            MessageType::HeartbeatResponse => 4,
            MessageType::TerminateSession => 5,
            MessageType::SessionTerminated => 6,
            MessageType::ResumeRequest => 10,
            MessageType::ResumeStatus => 11,
            MessageType::CallRequest => 20,
            MessageType::CallResponse => 21,
            MessageType::CallbackRequest => 22,
            MessageType::CallbackResponse => 23,
        }
    }

    /// The message type for a field value, `None` for values outside Table 34.
    pub const fn from_code(code: u32) -> Option<MessageType> {
        Some(match code {
            1 => MessageType::NewSession,
            2 => MessageType::NewSessionStatus,
            3 => MessageType::Heartbeat,
            4 => MessageType::HeartbeatResponse,
            5 => MessageType::TerminateSession,
            6 => MessageType::SessionTerminated,
            10 => MessageType::ResumeRequest,
            11 => MessageType::ResumeStatus,
            20 => MessageType::CallRequest,
            21 => MessageType::CallResponse,
            22 => MessageType::CallbackRequest,
            23 => MessageType::CallbackResponse,
            _ => return None,
        })
    }

    /// The name used by the standard.
    pub const fn name(self) -> &'static str {
        match self {
            MessageType::NewSession => "CTRL_NEW_SESSION",
            MessageType::NewSessionStatus => "CTRL_NEW_SESSION_STATUS",
            MessageType::Heartbeat => "CTRL_HEARTBEAT",
            MessageType::HeartbeatResponse => "CTRL_HEARTBEAT_RESPONSE",
            MessageType::TerminateSession => "CTRL_TERMINATE_SESSION",
            MessageType::SessionTerminated => "CTRL_SESSION_TERMINATED",
            MessageType::ResumeRequest => "CTRL_RESUME_REQUEST",
            MessageType::ResumeStatus => "CTRL_RESUME_STATUS",
            MessageType::CallRequest => "HLA_CALL_REQUEST",
            MessageType::CallResponse => "HLA_CALL_RESPONSE",
            MessageType::CallbackRequest => "HLA_CALLBACK_REQUEST",
            MessageType::CallbackResponse => "HLA_CALLBACK_RESPONSE",
        }
    }

    /// `true` for the four HLA service message types, `false` for the eight control message types.
    pub const fn is_hla(self) -> bool {
        matches!(
            self,
            MessageType::CallRequest
                | MessageType::CallResponse
                | MessageType::CallbackRequest
                | MessageType::CallbackResponse
        )
    }

    /// `true` when only the federate may send this message type (12.13.4.6).
    pub const fn sent_by_federate(self) -> bool {
        matches!(
            self,
            MessageType::NewSession
                | MessageType::Heartbeat
                | MessageType::TerminateSession
                | MessageType::ResumeRequest
                | MessageType::CallRequest
                | MessageType::CallbackResponse
        )
    }

    /// Checks a payload length against the layout of this message type.
    const fn accepts_payload_len(self, len: usize) -> bool {
        match self {
            MessageType::Heartbeat | MessageType::TerminateSession | MessageType::SessionTerminated => {
                len == 0
            }
            MessageType::NewSession | MessageType::NewSessionStatus | MessageType::HeartbeatResponse => {
                len == 4
            }
            MessageType::ResumeRequest | MessageType::ResumeStatus => len == 8,
            MessageType::CallRequest | MessageType::CallbackRequest => true,
            MessageType::CallResponse | MessageType::CallbackResponse => len >= 4,
        }
    }
}

impl std::fmt::Display for MessageType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Result of a new session request (Table 36).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NewSessionStatus {
    /// 0: the session was created.
    Success,
    /// 1: the RTI does not support the requested protocol version.
    UnsupportedProtocolVersion,
    /// 2: the RTI cannot host another session.
    OutOfResources,
    /// 99: any other failure.
    OtherError,
    /// A value that Table 36 does not define; treated as a failure.
    Unassigned(u32),
}

impl NewSessionStatus {
    /// The value on the wire.
    pub const fn code(self) -> u32 {
        match self {
            NewSessionStatus::Success => 0,
            NewSessionStatus::UnsupportedProtocolVersion => 1,
            NewSessionStatus::OutOfResources => 2,
            NewSessionStatus::OtherError => 99,
            NewSessionStatus::Unassigned(code) => code,
        }
    }

    /// The status for a wire value.
    pub const fn from_code(code: u32) -> NewSessionStatus {
        match code {
            0 => NewSessionStatus::Success,
            1 => NewSessionStatus::UnsupportedProtocolVersion,
            2 => NewSessionStatus::OutOfResources,
            99 => NewSessionStatus::OtherError,
            other => NewSessionStatus::Unassigned(other),
        }
    }
}

impl std::fmt::Display for NewSessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NewSessionStatus::Success => f.write_str("success"),
            NewSessionStatus::UnsupportedProtocolVersion => f.write_str("unsupported protocol version"),
            NewSessionStatus::OutOfResources => f.write_str("out of resources"),
            NewSessionStatus::OtherError => f.write_str("other error"),
            NewSessionStatus::Unassigned(code) => write!(f, "unassigned reason {code}"),
        }
    }
}

/// Result of a resume request (Table 42).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResumeStatus {
    /// 0: the session is resumed.
    Ok,
    /// 1: the RTI has no such session.
    InvalidSession,
    /// 2: lost messages are no longer available in a history buffer.
    NotEnoughBufferedMessages,
    /// 99: any other failure.
    OtherError,
    /// A value that Table 42 does not define; treated as a failure.
    Unassigned(u32),
}

impl ResumeStatus {
    /// The value on the wire.
    pub const fn code(self) -> u32 {
        match self {
            ResumeStatus::Ok => 0,
            ResumeStatus::InvalidSession => 1,
            ResumeStatus::NotEnoughBufferedMessages => 2,
            ResumeStatus::OtherError => 99,
            ResumeStatus::Unassigned(code) => code,
        }
    }

    /// The status for a wire value.
    pub const fn from_code(code: u32) -> ResumeStatus {
        match code {
            0 => ResumeStatus::Ok,
            1 => ResumeStatus::InvalidSession,
            2 => ResumeStatus::NotEnoughBufferedMessages,
            99 => ResumeStatus::OtherError,
            other => ResumeStatus::Unassigned(other),
        }
    }
}

impl std::fmt::Display for ResumeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResumeStatus::Ok => f.write_str("OK to resume"),
            ResumeStatus::InvalidSession => f.write_str("invalid session"),
            ResumeStatus::NotEnoughBufferedMessages => f.write_str("not enough buffered messages"),
            ResumeStatus::OtherError => f.write_str("other error"),
            ResumeStatus::Unassigned(code) => write!(f, "unassigned status {code}"),
        }
    }
}

/// Why bytes are not a valid message ("incorrect format" in 12.13.4.7).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FrameError {
    /// The packet size field is smaller than the header itself.
    #[error("packet size {0} is smaller than the 24-byte header")]
    PacketTooSmall(u32),
    /// The packet size field of a control message exceeds the configured maximum (an HLA service message
    /// is dropped instead, see [`Message::Oversized`]), or a message is too large to be encoded.
    #[error("packet size {size} exceeds the maximum message size {max}")]
    PacketTooLarge {
        /// Announced size of the message.
        size: u64,
        /// Configured maximum.
        max: usize,
    },
    /// The message type field holds a value outside Table 34.
    #[error("unknown message type {0}")]
    UnknownMessageType(u32),
    /// The payload length does not fit the layout of the message type.
    #[error("{message_type} cannot have a payload of {len} bytes")]
    PayloadLength {
        /// Message type of the header.
        message_type: MessageType,
        /// Payload length derived from the packet size.
        len: usize,
    },
    /// The input does not hold exactly one message.
    #[error("expected one message of {expected} bytes, found {found} bytes")]
    Length {
        /// Size announced by the header (or the header size when even the header is incomplete).
        expected: usize,
        /// Bytes supplied.
        found: usize,
    },
    /// An HLA payload is not a valid protobuf encoding of the expected message.
    #[error("invalid {message_type} payload: {detail}")]
    Payload {
        /// Message type whose payload was decoded.
        message_type: MessageType,
        /// Decoder diagnostic.
        detail: String,
    },
    /// The decoder met an invalid message earlier; a byte stream cannot be resynchronised.
    #[error("the decoder already failed on an earlier message")]
    Poisoned,
}

/// The message header (Table 33).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Total size of the message in bytes, header included.
    pub packet_size: u32,
    /// Sequence number given by the sender; `None` when the field holds an invalid number.
    pub sequence_number: Option<SequenceNumber>,
    /// Session identifier assigned by the RTI, 0 for "no session".
    pub session_id: u64,
    /// Sequence number of the last HLA message received from the peer; `None` when there is none.
    pub last_received: Option<SequenceNumber>,
    /// Type of the message.
    pub message_type: MessageType,
}

impl Header {
    /// Encodes the header.
    pub fn encode(&self) -> [u8; HEADER_SIZE] {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&self.packet_size.to_be_bytes());
        bytes[4..8].copy_from_slice(&SequenceNumber::to_wire(self.sequence_number).to_be_bytes());
        bytes[8..16].copy_from_slice(&self.session_id.to_be_bytes());
        bytes[16..20].copy_from_slice(&SequenceNumber::to_wire(self.last_received).to_be_bytes());
        bytes[20..24].copy_from_slice(&self.message_type.code().to_be_bytes());
        bytes
    }

    /// Decodes and validates a header: packet size, message type and the payload length for that type.
    pub fn decode(bytes: &[u8; HEADER_SIZE]) -> Result<Header, FrameError> {
        let packet_size = be_u32(&bytes[0..4]);
        if (packet_size as usize) < HEADER_SIZE {
            return Err(FrameError::PacketTooSmall(packet_size));
        }
        let type_code = be_u32(&bytes[20..24]);
        let message_type =
            MessageType::from_code(type_code).ok_or(FrameError::UnknownMessageType(type_code))?;
        let header = Header {
            packet_size,
            sequence_number: SequenceNumber::from_wire(be_u32(&bytes[4..8])),
            session_id: u64::from_be_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
            ]),
            last_received: SequenceNumber::from_wire(be_u32(&bytes[16..20])),
            message_type,
        };
        if !message_type.accepts_payload_len(header.payload_len()) {
            return Err(FrameError::PayloadLength { message_type, len: header.payload_len() });
        }
        Ok(header)
    }

    /// Length of the payload that follows the header.
    pub fn payload_len(&self) -> usize {
        (self.packet_size as usize).saturating_sub(HEADER_SIZE)
    }
}

fn be_u32(bytes: &[u8]) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[..4]);
    u32::from_be_bytes(raw)
}

/// Payload of a message: one alternative per message type (Tables 35 to 46).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// `CTRL_NEW_SESSION`: the federate asks for a session.
    NewSession {
        /// Requested protocol version ([`PROTOCOL_VERSION`] for HLA 4).
        protocol_version: u32,
    },
    /// `CTRL_NEW_SESSION_STATUS`: the RTI answers; on success the header carries the new session identifier.
    NewSessionStatus {
        /// Outcome of the request.
        status: NewSessionStatus,
    },
    /// `CTRL_HEARTBEAT`: the federate keeps the connection alive.
    Heartbeat,
    /// `CTRL_HEARTBEAT_RESPONSE`: the RTI answers a heartbeat.
    HeartbeatResponse {
        /// Sequence number of the heartbeat that is answered (raw field value).
        in_response_to: u32,
    },
    /// `CTRL_TERMINATE_SESSION`: the federate ends the session.
    TerminateSession,
    /// `CTRL_SESSION_TERMINATED`: the RTI confirms the end of the session.
    SessionTerminated,
    /// `CTRL_RESUME_REQUEST`: the federate asks to continue a session on a new connection.
    ResumeRequest {
        /// LRR: last HLA message of the RTI that the federate received.
        last_received_rti: Option<SequenceNumber>,
        /// OAF: oldest HLA message available in the federate's history buffer.
        oldest_available_federate: Option<SequenceNumber>,
    },
    /// `CTRL_RESUME_STATUS`: the RTI accepts or refuses a resume request.
    ResumeStatus {
        /// Outcome of the request.
        status: ResumeStatus,
        /// LRF: last HLA message of the federate that the RTI received.
        last_received_federate: Option<SequenceNumber>,
    },
    /// `HLA_CALL_REQUEST`: an encoded [`CallRequest`].
    CallRequest(Bytes),
    /// `HLA_CALL_RESPONSE`: an encoded [`CallResponse`].
    CallResponse {
        /// Sequence number of the call request that is answered (raw field value).
        in_response_to: u32,
        /// The encoded response.
        response: Bytes,
    },
    /// `HLA_CALLBACK_REQUEST`: an encoded [`CallbackRequest`].
    CallbackRequest(Bytes),
    /// `HLA_CALLBACK_RESPONSE`: an encoded [`CallbackResponse`].
    CallbackResponse {
        /// Sequence number of the callback request that is answered (raw field value).
        in_response_to: u32,
        /// The encoded response.
        response: Bytes,
    },
    /// An HLA service message larger than the receiving [`Decoder`] accepts. Its header was valid; its
    /// payload was read and dropped without being kept, so the next message is decoded in step (the
    /// header gives the length). The standard sets no size limit (12.13.4.5): the receiver decides what
    /// to do, the message is not a bad message of 12.13.4.7. Only a decoder produces it, and it cannot be
    /// encoded.
    Oversized {
        /// The type in the header, one of the four HLA service message types.
        message_type: MessageType,
        /// The packet size of the header: the size of the whole message.
        size: u32,
        /// The maximum message size of the decoder.
        max: usize,
        /// The in-response-to field of an `HLA_CALL_RESPONSE` or `HLA_CALLBACK_RESPONSE`, which leads
        /// the payload; `None` for the two request types.
        in_response_to: Option<u32>,
    },
}

impl Message {
    /// The message type of this payload.
    pub const fn message_type(&self) -> MessageType {
        match self {
            Message::NewSession { .. } => MessageType::NewSession,
            Message::NewSessionStatus { .. } => MessageType::NewSessionStatus,
            Message::Heartbeat => MessageType::Heartbeat,
            Message::HeartbeatResponse { .. } => MessageType::HeartbeatResponse,
            Message::TerminateSession => MessageType::TerminateSession,
            Message::SessionTerminated => MessageType::SessionTerminated,
            Message::ResumeRequest { .. } => MessageType::ResumeRequest,
            Message::ResumeStatus { .. } => MessageType::ResumeStatus,
            Message::CallRequest(_) => MessageType::CallRequest,
            Message::CallResponse { .. } => MessageType::CallResponse,
            Message::CallbackRequest(_) => MessageType::CallbackRequest,
            Message::CallbackResponse { .. } => MessageType::CallbackResponse,
            Message::Oversized { message_type, .. } => *message_type,
        }
    }

    /// Length of the encoded payload in bytes (for [`Message::Oversized`], of the payload that was
    /// dropped).
    pub fn payload_len(&self) -> usize {
        match self {
            Message::Heartbeat | Message::TerminateSession | Message::SessionTerminated => 0,
            Message::NewSession { .. }
            | Message::NewSessionStatus { .. }
            | Message::HeartbeatResponse { .. } => 4,
            Message::ResumeRequest { .. } | Message::ResumeStatus { .. } => 8,
            Message::CallRequest(body) | Message::CallbackRequest(body) => body.len(),
            Message::CallResponse { response, .. } | Message::CallbackResponse { response, .. } => {
                4 + response.len()
            }
            Message::Oversized { size, .. } => (*size as usize).saturating_sub(HEADER_SIZE),
        }
    }

    /// An `HLA_CALL_REQUEST` payload for `request`.
    pub fn call_request(request: &CallRequest) -> Message {
        Message::CallRequest(Bytes::from(request.encode_to_vec()))
    }

    /// An `HLA_CALL_RESPONSE` payload answering the call request numbered `in_response_to`.
    pub fn call_response(in_response_to: SequenceNumber, response: &CallResponse) -> Message {
        Message::CallResponse {
            in_response_to: in_response_to.get(),
            response: Bytes::from(response.encode_to_vec()),
        }
    }

    /// An `HLA_CALLBACK_REQUEST` payload for `request`.
    pub fn callback_request(request: &CallbackRequest) -> Message {
        Message::CallbackRequest(Bytes::from(request.encode_to_vec()))
    }

    /// An `HLA_CALLBACK_RESPONSE` payload answering the callback request numbered `in_response_to`.
    pub fn callback_response(in_response_to: SequenceNumber, response: &CallbackResponse) -> Message {
        Message::CallbackResponse {
            in_response_to: in_response_to.get(),
            response: Bytes::from(response.encode_to_vec()),
        }
    }

    fn write_payload(&self, out: &mut BytesMut) {
        match self {
            Message::Heartbeat | Message::TerminateSession | Message::SessionTerminated => {}
            Message::NewSession { protocol_version } => out.put_u32(*protocol_version),
            Message::NewSessionStatus { status } => out.put_u32(status.code()),
            Message::HeartbeatResponse { in_response_to } => out.put_u32(*in_response_to),
            Message::ResumeRequest { last_received_rti, oldest_available_federate } => {
                out.put_u32(SequenceNumber::to_wire(*last_received_rti));
                out.put_u32(SequenceNumber::to_wire(*oldest_available_federate));
            }
            Message::ResumeStatus { status, last_received_federate } => {
                out.put_u32(status.code());
                out.put_u32(SequenceNumber::to_wire(*last_received_federate));
            }
            Message::CallRequest(body) | Message::CallbackRequest(body) => out.put_slice(body),
            Message::CallResponse { in_response_to, response }
            | Message::CallbackResponse { in_response_to, response } => {
                out.put_u32(*in_response_to);
                out.put_slice(response);
            }
            // Refused by `Frame::header` before any byte is written.
            Message::Oversized { .. } => {}
        }
    }

    /// Builds the payload of `message_type` from bytes whose length the header validation accepted.
    fn read_payload(message_type: MessageType, payload: Bytes) -> Message {
        let word = |index: usize| be_u32(&payload[index * 4..index * 4 + 4]);
        match message_type {
            MessageType::NewSession => Message::NewSession { protocol_version: word(0) },
            MessageType::NewSessionStatus => {
                Message::NewSessionStatus { status: NewSessionStatus::from_code(word(0)) }
            }
            MessageType::Heartbeat => Message::Heartbeat,
            MessageType::HeartbeatResponse => Message::HeartbeatResponse { in_response_to: word(0) },
            MessageType::TerminateSession => Message::TerminateSession,
            MessageType::SessionTerminated => Message::SessionTerminated,
            MessageType::ResumeRequest => Message::ResumeRequest {
                last_received_rti: SequenceNumber::from_wire(word(0)),
                oldest_available_federate: SequenceNumber::from_wire(word(1)),
            },
            MessageType::ResumeStatus => Message::ResumeStatus {
                status: ResumeStatus::from_code(word(0)),
                last_received_federate: SequenceNumber::from_wire(word(1)),
            },
            MessageType::CallRequest => Message::CallRequest(payload),
            MessageType::CallResponse => {
                Message::CallResponse { in_response_to: word(0), response: payload.slice(4..) }
            }
            MessageType::CallbackRequest => Message::CallbackRequest(payload),
            MessageType::CallbackResponse => {
                Message::CallbackResponse { in_response_to: word(0), response: payload.slice(4..) }
            }
        }
    }
}

fn payload_error(message_type: MessageType, error: microrti_proto::prost::DecodeError) -> FrameError {
    FrameError::Payload { message_type, detail: error.to_string() }
}

/// Decodes the protobuf payload of an `HLA_CALL_REQUEST`.
pub fn decode_call_request(payload: &[u8]) -> Result<CallRequest, FrameError> {
    CallRequest::decode(payload).map_err(|error| payload_error(MessageType::CallRequest, error))
}

/// Decodes the protobuf payload of an `HLA_CALL_RESPONSE`.
pub fn decode_call_response(payload: &[u8]) -> Result<CallResponse, FrameError> {
    CallResponse::decode(payload).map_err(|error| payload_error(MessageType::CallResponse, error))
}

/// Decodes the protobuf payload of an `HLA_CALLBACK_REQUEST`.
pub fn decode_callback_request(payload: &[u8]) -> Result<CallbackRequest, FrameError> {
    CallbackRequest::decode(payload).map_err(|error| payload_error(MessageType::CallbackRequest, error))
}

/// Decodes the protobuf payload of an `HLA_CALLBACK_RESPONSE`.
pub fn decode_callback_response(payload: &[u8]) -> Result<CallbackResponse, FrameError> {
    CallbackResponse::decode(payload).map_err(|error| payload_error(MessageType::CallbackResponse, error))
}

/// One protocol message: the variable header fields and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Sequence number given by the sender; `None` encodes an invalid number.
    pub sequence_number: Option<SequenceNumber>,
    /// Session identifier, 0 for "no session".
    pub session_id: u64,
    /// Last HLA message received from the peer, `None` when there is none.
    pub last_received: Option<SequenceNumber>,
    /// The payload; it determines the message type.
    pub message: Message,
}

impl Frame {
    /// A frame with the given header fields.
    pub fn new(
        sequence_number: SequenceNumber,
        session_id: u64,
        last_received: Option<SequenceNumber>,
        message: Message,
    ) -> Frame {
        Frame { sequence_number: Some(sequence_number), session_id, last_received, message }
    }

    /// The message type.
    pub const fn message_type(&self) -> MessageType {
        self.message.message_type()
    }

    /// Size of the encoded message, header included.
    pub fn encoded_len(&self) -> usize {
        HEADER_SIZE + self.message.payload_len()
    }

    /// The header of the encoded message; fails when the message does not fit the 32-bit packet size, and
    /// for a [`Message::Oversized`], whose payload is gone.
    pub fn header(&self) -> Result<Header, FrameError> {
        if let Message::Oversized { size, max, .. } = self.message {
            return Err(FrameError::PacketTooLarge { size: u64::from(size), max });
        }
        let size = self.encoded_len();
        let packet_size = u32::try_from(size)
            .map_err(|_| FrameError::PacketTooLarge { size: size as u64, max: u32::MAX as usize })?;
        Ok(Header {
            packet_size,
            sequence_number: self.sequence_number,
            session_id: self.session_id,
            last_received: self.last_received,
            message_type: self.message_type(),
        })
    }

    /// Encodes the message: header followed by the payload.
    pub fn encode(&self) -> Result<Bytes, FrameError> {
        let header = self.header()?;
        let mut out = BytesMut::with_capacity(header.packet_size as usize);
        out.put_slice(&header.encode());
        self.message.write_payload(&mut out);
        Ok(out.freeze())
    }

    /// Decodes exactly one message from `bytes`, accepting any size up to `max_message_size`.
    pub fn decode(bytes: &[u8], max_message_size: usize) -> Result<Frame, FrameError> {
        let mut decoder = Decoder::new(max_message_size);
        decoder.feed(bytes);
        match decoder.decode()? {
            Some(frame) if decoder.buffered() == 0 => Ok(frame),
            Some(frame) => Err(FrameError::Length { expected: frame.encoded_len(), found: bytes.len() }),
            None => {
                let expected = match bytes.get(0..4) {
                    Some(size) => be_u32(size) as usize,
                    None => HEADER_SIZE,
                };
                Err(FrameError::Length { expected: expected.max(HEADER_SIZE), found: bytes.len() })
            }
        }
    }
}

/// Overwrites the last-received field of an encoded message (used when a buffered message is sent again).
///
/// Returns `false`, leaving `encoded` untouched, when it is shorter than a header.
pub fn set_last_received(encoded: &mut [u8], last_received: Option<SequenceNumber>) -> bool {
    match encoded.get_mut(LAST_RECEIVED_OFFSET..LAST_RECEIVED_OFFSET + 4) {
        Some(field) => {
            field.copy_from_slice(&SequenceNumber::to_wire(last_received).to_be_bytes());
            true
        }
        None => false,
    }
}

/// Incremental decoder: turns a byte stream into messages.
///
/// Bytes are appended with [`Decoder::feed`] (or read straight into [`Decoder::buffer_mut`]) in whatever
/// pieces the transport delivers them; [`Decoder::decode`] returns the next complete message, if any. The
/// header is validated as soon as its 24 bytes are present, before the payload arrives. After an error the
/// decoder stays failed: a stream that produced a bad message cannot be trusted any more.
///
/// An HLA service message larger than the maximum message size is not an error: its payload is dropped
/// as it arrives, never kept, and the message comes out as [`Message::Oversized`] once its last byte has
/// been read. A control message larger than the maximum is an error ([`FrameError::PacketTooLarge`]).
#[derive(Debug)]
pub struct Decoder {
    buffer: BytesMut,
    max_message_size: usize,
    /// Header of the message being received, once validated.
    pending: Option<Header>,
    /// The oversized message whose payload is being dropped.
    skipping: Option<Skipping>,
    failed: bool,
}

/// An oversized HLA message whose payload the decoder is dropping.
#[derive(Debug)]
struct Skipping {
    header: Header,
    /// The in-response-to field, once read (responses only).
    in_response_to: Option<u32>,
    /// Bytes of the message still to be dropped.
    remaining: usize,
}

impl Decoder {
    /// A decoder for messages of at most `max_message_size` bytes (header included); larger HLA service
    /// messages are dropped and reported as [`Message::Oversized`].
    pub fn new(max_message_size: usize) -> Decoder {
        Decoder {
            buffer: BytesMut::new(),
            max_message_size: max_message_size.max(HEADER_SIZE),
            pending: None,
            skipping: None,
            failed: false,
        }
    }

    /// The configured maximum message size.
    pub fn max_message_size(&self) -> usize {
        self.max_message_size
    }

    /// Appends received bytes.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The internal buffer, for transports that read directly into it.
    pub fn buffer_mut(&mut self) -> &mut BytesMut {
        &mut self.buffer
    }

    /// Number of received bytes that are not yet returned as messages.
    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    /// `true` when the bytes received so far end with a complete message: nothing is buffered and no
    /// oversized message is being dropped.
    pub fn is_between_messages(&self) -> bool {
        self.buffer.is_empty() && self.skipping.is_none()
    }

    /// Returns the next complete message, `Ok(None)` when more bytes are needed.
    pub fn decode(&mut self) -> Result<Option<Frame>, FrameError> {
        if self.failed {
            return Err(FrameError::Poisoned);
        }
        if self.skipping.is_some() {
            return Ok(self.skip());
        }
        let header = match self.pending {
            Some(header) => header,
            None => {
                let Some(raw) = self.buffer.first_chunk::<HEADER_SIZE>() else { return Ok(None) };
                let header = match self.check_header(raw) {
                    Ok(header) => header,
                    Err(error) => {
                        self.failed = true;
                        return Err(error);
                    }
                };
                self.pending = Some(header);
                header
            }
        };
        let size = header.packet_size as usize;
        if size > self.max_message_size {
            // `check_header` lets only HLA service messages through: drop this one as it arrives.
            self.pending = None;
            self.buffer.advance(HEADER_SIZE);
            self.skipping =
                Some(Skipping { header, in_response_to: None, remaining: size.saturating_sub(HEADER_SIZE) });
            return Ok(self.skip());
        }
        if self.buffer.len() < size {
            // Reserve ahead, but let a large message arrive before it gets a large allocation.
            self.buffer.reserve((size - self.buffer.len()).min(EAGER_RESERVE));
            return Ok(None);
        }
        self.pending = None;
        let mut message = self.buffer.split_to(size).freeze();
        let payload = message.split_off(HEADER_SIZE);
        Ok(Some(Frame {
            sequence_number: header.sequence_number,
            session_id: header.session_id,
            last_received: header.last_received,
            message: Message::read_payload(header.message_type, payload),
        }))
    }

    /// Drops the buffered bytes of the oversized message (keeping the in-response-to field of a
    /// response); returns the message once its last byte is gone.
    fn skip(&mut self) -> Option<Frame> {
        let skipping = self.skipping.as_mut()?;
        let is_response =
            matches!(skipping.header.message_type, MessageType::CallResponse | MessageType::CallbackResponse);
        if is_response && skipping.in_response_to.is_none() {
            // The header validation guarantees that a response payload holds this field.
            let field = *self.buffer.first_chunk::<4>()?;
            skipping.in_response_to = Some(u32::from_be_bytes(field));
            self.buffer.advance(4);
            skipping.remaining = skipping.remaining.saturating_sub(4);
        }
        let dropped = skipping.remaining.min(self.buffer.len());
        self.buffer.advance(dropped);
        skipping.remaining -= dropped;
        if skipping.remaining > 0 {
            return None;
        }
        let Skipping { header, in_response_to, .. } = self.skipping.take()?;
        Some(Frame {
            sequence_number: header.sequence_number,
            session_id: header.session_id,
            last_received: header.last_received,
            message: Message::Oversized {
                message_type: header.message_type,
                size: header.packet_size,
                max: self.max_message_size,
                in_response_to,
            },
        })
    }

    fn check_header(&self, raw: &[u8; HEADER_SIZE]) -> Result<Header, FrameError> {
        let announced = be_u32(&raw[0..4]);
        let header = Header::decode(raw);
        // Only a well-formed HLA service message may be larger than the maximum (it is then dropped).
        let droppable = matches!(&header, Ok(header) if header.message_type.is_hla());
        if announced as usize > self.max_message_size && !droppable {
            return Err(FrameError::PacketTooLarge {
                size: u64::from(announced),
                max: self.max_message_size,
            });
        }
        header
    }
}

#[cfg(test)]
mod tests {
    use microrti_proto::{
        CallbackSucceeded, ExceptionData, GetObjectClassHandleRequest, call_request, call_response,
        callback_response,
    };

    use super::*;

    fn seq(value: u32) -> SequenceNumber {
        SequenceNumber::new(value).expect("valid sequence number")
    }

    fn sample_call_request() -> CallRequest {
        CallRequest {
            call_request: Some(call_request::CallRequest::GetObjectClassHandleRequest(
                GetObjectClassHandleRequest { object_class_name: "HLAobjectRoot.Food".into() },
            )),
        }
    }

    fn sample_call_response() -> CallResponse {
        CallResponse {
            call_response: Some(call_response::CallResponse::ExceptionData(ExceptionData {
                exception_name: "NameNotFound".into(),
                details: "no such class".into(),
            })),
        }
    }

    fn sample_callback_response() -> CallbackResponse {
        CallbackResponse {
            callback_response: Some(callback_response::CallbackResponse::CallbackSucceeded(
                CallbackSucceeded {},
            )),
        }
    }

    /// One frame of each of the twelve message types.
    fn one_of_each() -> Vec<Frame> {
        let session = 0x0102_0304_0506_0708;
        vec![
            Frame {
                sequence_number: Some(seq(0)),
                session_id: 0,
                last_received: None,
                message: Message::NewSession { protocol_version: 1 },
            },
            Frame::new(
                seq(0),
                session,
                None,
                Message::NewSessionStatus { status: NewSessionStatus::Success },
            ),
            Frame::new(seq(7), session, Some(seq(3)), Message::Heartbeat),
            Frame::new(seq(4), session, Some(seq(6)), Message::HeartbeatResponse { in_response_to: 7 }),
            Frame::new(seq(8), session, Some(seq(4)), Message::TerminateSession),
            Frame::new(seq(5), session, Some(seq(6)), Message::SessionTerminated),
            Frame {
                sequence_number: None,
                session_id: session,
                last_received: Some(seq(4)),
                message: Message::ResumeRequest {
                    last_received_rti: Some(seq(4)),
                    oldest_available_federate: None,
                },
            },
            Frame::new(
                seq(6),
                session,
                Some(seq(6)),
                Message::ResumeStatus {
                    status: ResumeStatus::NotEnoughBufferedMessages,
                    last_received_federate: Some(seq(6)),
                },
            ),
            Frame::new(seq(9), session, Some(seq(4)), Message::call_request(&sample_call_request())),
            Frame::new(
                seq(7),
                session,
                Some(seq(9)),
                Message::call_response(seq(9), &sample_call_response()),
            ),
            Frame::new(seq(8), session, Some(seq(9)), Message::callback_request(&CallbackRequest::default())),
            Frame::new(
                SequenceNumber::MAX,
                u64::MAX,
                Some(SequenceNumber::MAX),
                Message::callback_response(seq(8), &sample_callback_response()),
            ),
        ]
    }

    #[test]
    fn message_type_codes_match_table_34() {
        let codes: Vec<u32> = MessageType::ALL.iter().map(|message_type| message_type.code()).collect();
        assert_eq!(codes, vec![1, 2, 3, 4, 5, 6, 10, 11, 20, 21, 22, 23]);
        for message_type in MessageType::ALL {
            assert_eq!(MessageType::from_code(message_type.code()), Some(message_type));
            assert_eq!(message_type.is_hla(), message_type.code() >= 20);
        }
        for code in [0, 7, 8, 9, 12, 19, 24, 99, 999, u32::MAX] {
            assert_eq!(MessageType::from_code(code), None);
        }
        assert_eq!(MessageType::ResumeStatus.to_string(), "CTRL_RESUME_STATUS");
        assert!(MessageType::CallbackResponse.sent_by_federate());
        assert!(!MessageType::CallbackRequest.sent_by_federate());
    }

    #[test]
    fn status_codes_match_tables_36_and_42() {
        for (code, status) in [
            (0, NewSessionStatus::Success),
            (1, NewSessionStatus::UnsupportedProtocolVersion),
            (2, NewSessionStatus::OutOfResources),
            (99, NewSessionStatus::OtherError),
            (3, NewSessionStatus::Unassigned(3)),
        ] {
            assert_eq!(NewSessionStatus::from_code(code), status);
            assert_eq!(status.code(), code);
        }
        for (code, status) in [
            (0, ResumeStatus::Ok),
            (1, ResumeStatus::InvalidSession),
            (2, ResumeStatus::NotEnoughBufferedMessages),
            (99, ResumeStatus::OtherError),
            (50, ResumeStatus::Unassigned(50)),
        ] {
            assert_eq!(ResumeStatus::from_code(code), status);
            assert_eq!(status.code(), code);
        }
    }

    #[test]
    fn header_layout_is_table_33() {
        let frame =
            Frame::new(seq(0x0102_0304), 0x1112_1314_1516_1718, Some(seq(0x2122_2324)), Message::Heartbeat);
        let bytes = frame.encode().unwrap();
        assert_eq!(
            bytes.as_ref(),
            [
                0, 0, 0, 24, // packet size
                1, 2, 3, 4, // sequence number
                0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, // session id
                0x21, 0x22, 0x23, 0x24, // last received message number
                0, 0, 0, 3, // message type
            ]
        );
        let header = frame.header().unwrap();
        assert_eq!(header.packet_size, 24);
        assert_eq!(header.payload_len(), 0);
        assert_eq!(Header::decode(&header.encode()), Ok(header));
    }

    #[test]
    fn payload_layouts() {
        let new_session = Frame {
            sequence_number: Some(seq(0)),
            session_id: 0,
            last_received: None,
            message: Message::NewSession { protocol_version: 1 },
        };
        let bytes = new_session.encode().unwrap();
        assert_eq!(&bytes[0..4], &[0, 0, 0, 28]);
        assert_eq!(&bytes[16..20], &[0x80, 0, 0, 0], "no last received message");
        assert_eq!(&bytes[24..], &[0, 0, 0, 1]);

        let resume = Frame::new(
            seq(1),
            9,
            None,
            Message::ResumeRequest { last_received_rti: Some(seq(5)), oldest_available_federate: None },
        );
        assert_eq!(&resume.encode().unwrap()[24..], &[0, 0, 0, 5, 0x80, 0, 0, 0]);

        let status = Frame::new(
            seq(1),
            9,
            None,
            Message::ResumeStatus {
                status: ResumeStatus::OtherError,
                last_received_federate: Some(seq(258)),
            },
        );
        assert_eq!(&status.encode().unwrap()[24..], &[0, 0, 0, 99, 0, 0, 1, 2]);

        let response = Frame::new(seq(2), 9, None, Message::call_response(seq(77), &sample_call_response()));
        let bytes = response.encode().unwrap();
        assert_eq!(&bytes[24..28], &[0, 0, 0, 77]);
        assert_eq!(decode_call_response(&bytes[28..]), Ok(sample_call_response()));
    }

    #[test]
    fn round_trip_of_all_twelve_message_types() {
        let frames = one_of_each();
        let types: Vec<MessageType> = frames.iter().map(Frame::message_type).collect();
        assert_eq!(types, MessageType::ALL.to_vec());
        for frame in frames {
            let bytes = frame.encode().unwrap();
            assert_eq!(bytes.len(), frame.encoded_len());
            assert_eq!(Frame::decode(&bytes, DEFAULT_MAX_MESSAGE_SIZE), Ok(frame));
        }
    }

    #[test]
    fn typed_hla_payloads_round_trip() {
        let Message::CallRequest(body) = Message::call_request(&sample_call_request()) else {
            panic!("wrong variant")
        };
        assert_eq!(decode_call_request(&body), Ok(sample_call_request()));
        let Message::CallbackResponse { in_response_to, response } =
            Message::callback_response(seq(12), &sample_callback_response())
        else {
            panic!("wrong variant")
        };
        assert_eq!(in_response_to, 12);
        assert_eq!(decode_callback_response(&response), Ok(sample_callback_response()));
        let Message::CallbackRequest(body) = Message::callback_request(&CallbackRequest::default()) else {
            panic!("wrong variant")
        };
        assert_eq!(decode_callback_request(&body), Ok(CallbackRequest::default()));
        assert!(matches!(
            decode_call_request(&[0xff, 0xff, 0xff]),
            Err(FrameError::Payload { message_type: MessageType::CallRequest, .. })
        ));
    }

    #[test]
    fn decoder_handles_concatenated_messages() {
        let frames = one_of_each();
        let mut stream = Vec::new();
        for frame in &frames {
            stream.extend_from_slice(&frame.encode().unwrap());
        }
        let mut decoder = Decoder::new(DEFAULT_MAX_MESSAGE_SIZE);
        decoder.feed(&stream);
        let mut decoded = Vec::new();
        while let Some(frame) = decoder.decode().unwrap() {
            decoded.push(frame);
        }
        assert_eq!(decoded, frames);
        assert_eq!(decoder.buffered(), 0);
    }

    #[test]
    fn decoder_handles_messages_split_at_every_position() {
        let frames = one_of_each();
        let mut stream = Vec::new();
        for frame in &frames {
            stream.extend_from_slice(&frame.encode().unwrap());
        }
        for chunk_size in [1, 2, 3, 5, 7, 23, 24, 25, 31, 64] {
            let mut decoder = Decoder::new(DEFAULT_MAX_MESSAGE_SIZE);
            let mut decoded = Vec::new();
            for chunk in stream.chunks(chunk_size) {
                decoder.feed(chunk);
                while let Some(frame) = decoder.decode().unwrap() {
                    decoded.push(frame);
                }
            }
            assert_eq!(decoded, frames, "chunk size {chunk_size}");
            assert_eq!(decoder.buffered(), 0);
        }
    }

    #[test]
    fn decoder_waits_for_missing_bytes() {
        let bytes =
            Frame::new(seq(1), 5, None, Message::call_request(&sample_call_request())).encode().unwrap();
        let mut decoder = Decoder::new(DEFAULT_MAX_MESSAGE_SIZE);
        assert_eq!(decoder.decode(), Ok(None));
        decoder.feed(&bytes[..10]);
        assert_eq!(decoder.decode(), Ok(None));
        decoder.feed(&bytes[10..bytes.len() - 1]);
        assert_eq!(decoder.decode(), Ok(None));
        assert_eq!(decoder.buffered(), bytes.len() - 1);
        decoder.buffer_mut().extend_from_slice(&bytes[bytes.len() - 1..]);
        assert!(
            matches!(decoder.decode(), Ok(Some(frame)) if frame.message_type() == MessageType::CallRequest)
        );
        assert_eq!(decoder.decode(), Ok(None));
    }

    fn raw_message(packet_size: u32, message_type: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&packet_size.to_be_bytes());
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&9u64.to_be_bytes());
        bytes.extend_from_slice(&NO_SEQUENCE_NUMBER_BYTES);
        bytes.extend_from_slice(&message_type.to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    const NO_SEQUENCE_NUMBER_BYTES: [u8; 4] = [0x80, 0, 0, 0];

    #[test]
    fn packet_size_smaller_than_the_header_is_rejected() {
        for size in [0, 1, 23] {
            let mut decoder = Decoder::new(1024);
            decoder.feed(&raw_message(size, 3, &[]));
            assert_eq!(decoder.decode(), Err(FrameError::PacketTooSmall(size)));
        }
    }

    #[test]
    fn oversized_control_message_is_rejected_from_its_header_alone() {
        // Control messages, and headers that are invalid anyway, cannot be larger than the maximum.
        for message_type in [1, 3, 5, 10, 999] {
            let mut decoder = Decoder::new(1024);
            assert_eq!(decoder.max_message_size(), 1024);
            decoder.feed(&raw_message(1025, message_type, &[]));
            assert_eq!(decoder.decode(), Err(FrameError::PacketTooLarge { size: 1025, max: 1024 }));
            assert_eq!(decoder.decode(), Err(FrameError::Poisoned));
        }
        // A message of exactly the maximum size is accepted whole.
        let mut decoder = Decoder::new(1024);
        decoder.feed(&raw_message(1024, 20, &[0u8; 1000]));
        assert!(
            matches!(decoder.decode(), Ok(Some(Frame { message: Message::CallRequest(body), .. })) if body.len() == 1000)
        );
    }

    #[test]
    fn oversized_hla_message_is_dropped_and_the_stream_stays_in_step() {
        const SIZE: u32 = 5000;
        for (code, in_response_to) in [(20, None), (21, Some(0x0102_0304)), (22, None), (23, Some(7))] {
            let mut payload = vec![0xa5u8; SIZE as usize - HEADER_SIZE];
            if let Some(number) = in_response_to {
                payload[..4].copy_from_slice(&u32::to_be_bytes(number));
            }
            let mut stream = raw_message(SIZE, code, &payload);
            let next = Frame::new(seq(2), 9, None, Message::Heartbeat).encode().unwrap();
            stream.extend_from_slice(&next);
            let mut decoder = Decoder::new(1024);
            let mut decoded = Vec::new();
            // Pieces of 3 bytes: the in-response-to field arrives split, and nothing is ever kept.
            for piece in stream.chunks(3) {
                decoder.feed(piece);
                while let Some(frame) = decoder.decode().expect("no error") {
                    decoded.push(frame);
                }
                assert!(decoder.buffered() < HEADER_SIZE + 3, "the dropped payload is not kept");
            }
            let message_type = MessageType::from_code(code).unwrap();
            assert_eq!(
                decoded,
                vec![
                    Frame {
                        sequence_number: Some(seq(1)),
                        session_id: 9,
                        last_received: None,
                        message: Message::Oversized { message_type, size: SIZE, max: 1024, in_response_to },
                    },
                    Frame::new(seq(2), 9, None, Message::Heartbeat),
                ],
                "{message_type}"
            );
            assert!(decoder.is_between_messages());
        }
    }

    #[test]
    fn a_message_announced_larger_than_the_packet_size_allows_is_dropped_as_it_comes() {
        let mut decoder = Decoder::new(1024);
        decoder.feed(&raw_message(u32::MAX, 22, &[1, 2, 3]));
        assert_eq!(decoder.decode(), Ok(None));
        assert_eq!(decoder.buffered(), 0);
        assert!(!decoder.is_between_messages(), "the end of the stream here cuts a message");
        decoder.feed(&[0u8; 4096]);
        assert_eq!(decoder.decode(), Ok(None));
        assert_eq!(decoder.buffered(), 0);
    }

    #[test]
    fn an_oversized_message_cannot_be_encoded() {
        let message = Message::Oversized {
            message_type: MessageType::CallRequest,
            size: 2048,
            max: 1024,
            in_response_to: None,
        };
        assert_eq!(message.message_type(), MessageType::CallRequest);
        assert_eq!(message.payload_len(), 2048 - HEADER_SIZE);
        let frame = Frame::new(seq(1), 9, None, message);
        assert_eq!(frame.encode(), Err(FrameError::PacketTooLarge { size: 2048, max: 1024 }));
        assert_eq!(frame.header(), Err(FrameError::PacketTooLarge { size: 2048, max: 1024 }));
    }

    #[test]
    fn unknown_message_type_is_rejected() {
        for message_type in [0, 7, 12, 24, 999] {
            let mut decoder = Decoder::new(1024);
            decoder.feed(&raw_message(24, message_type, &[]));
            assert_eq!(decoder.decode(), Err(FrameError::UnknownMessageType(message_type)));
        }
    }

    #[test]
    fn payload_length_is_checked_per_message_type() {
        // (message type, payload lengths that are wrong)
        let cases: [(u32, &[usize]); 10] = [
            (1, &[0, 3, 5, 8]),
            (2, &[0, 2, 8]),
            (3, &[1, 4]),
            (4, &[0, 5]),
            (5, &[4]),
            (6, &[1]),
            (10, &[0, 4, 7, 9, 12]),
            (11, &[0, 4, 12]),
            (21, &[0, 3]),
            (23, &[0, 1, 2, 3]),
        ];
        for (message_type, wrong_lengths) in cases {
            for &len in wrong_lengths {
                let mut decoder = Decoder::new(1024);
                decoder.feed(&raw_message(24 + len as u32, message_type, &vec![0u8; len]));
                let expected = MessageType::from_code(message_type).unwrap();
                assert_eq!(decoder.decode(), Err(FrameError::PayloadLength { message_type: expected, len }));
            }
        }
        // Empty HLA requests and responses reduced to the in-response-to field are well formed.
        for (message_type, len) in [(20, 0), (22, 0), (21, 4), (23, 4)] {
            let mut decoder = Decoder::new(1024);
            decoder.feed(&raw_message(24 + len as u32, message_type, &vec![0u8; len]));
            assert!(matches!(decoder.decode(), Ok(Some(_))));
        }
    }

    #[test]
    fn decoder_stays_failed_after_a_bad_message() {
        let mut decoder = Decoder::new(1024);
        decoder.feed(b"GET / HTTP/1.1\r\nHost: example\r\n\r\n");
        assert!(decoder.decode().is_err());
        decoder.feed(&Frame::new(seq(1), 5, None, Message::Heartbeat).encode().unwrap());
        assert_eq!(decoder.decode(), Err(FrameError::Poisoned));
    }

    #[test]
    fn single_message_decoding_requires_the_exact_length() {
        let bytes =
            Frame::new(seq(1), 5, None, Message::HeartbeatResponse { in_response_to: 3 }).encode().unwrap();
        assert_eq!(Frame::decode(&bytes[..27], 1024), Err(FrameError::Length { expected: 28, found: 27 }));
        let mut two = bytes.to_vec();
        two.extend_from_slice(&bytes);
        assert_eq!(Frame::decode(&two, 1024), Err(FrameError::Length { expected: 28, found: 56 }));
        assert_eq!(Frame::decode(&[], 1024), Err(FrameError::Length { expected: 24, found: 0 }));
    }

    #[test]
    fn invalid_sequence_numbers_decode_as_absent() {
        let mut bytes = Frame::new(seq(1), 5, Some(seq(2)), Message::Heartbeat).encode().unwrap().to_vec();
        bytes[4] = 0xff;
        let frame = Frame::decode(&bytes, 1024).unwrap();
        assert_eq!(frame.sequence_number, None);
        assert_eq!(frame.last_received, Some(seq(2)));
    }

    #[test]
    fn last_received_field_can_be_rewritten() {
        let mut bytes = Frame::new(seq(1), 5, None, Message::call_request(&sample_call_request()))
            .encode()
            .unwrap()
            .to_vec();
        assert!(set_last_received(&mut bytes, Some(seq(41))));
        let frame = Frame::decode(&bytes, 1024).unwrap();
        assert_eq!(frame.last_received, Some(seq(41)));
        assert_eq!(frame.sequence_number, Some(seq(1)));
        assert!(set_last_received(&mut bytes, None));
        assert_eq!(Frame::decode(&bytes, 1024).unwrap().last_received, None);
        assert!(!set_last_received(&mut [0u8; 10], None));
    }
}
