use std::ops;
use std::result::Result as StdResult;
use std::time::SystemTime;

use crate::error::{Error, Result};
use crate::message::headers::{CSeq, CallId, From as FromHeader, Header, Headers, To, Via};
use crate::message::{Request, Response};
use crate::parser::HeaderParse;

use core::fmt;
use std::io::Write;
use std::net::SocketAddr;

use bytes::{BufMut, Bytes, BytesMut};
use utils::encode::Encode;

use crate::message::SipBody;
use crate::message::headers::ContentLength;
use crate::message::uri::HostPort;

use crate::transport::{TransportHandle, TransportProtocol};

pub(crate) mod framing;
pub(crate) mod decode;

/// A message received through a transport.
#[derive(Clone)]
pub struct TransportMessage {
    /// Transport that received the packet.
    pub transport: TransportHandle,
    /// The raw packet data and metadata.
    pub packet: Packet,
}

/// A raw network packet.
#[derive(Clone)]
pub struct Packet {
    /// Raw packet payload.
    pub data: Bytes,
    /// Remote address of the sender.
    pub source: SocketAddr,
    /// Time when the packet was received.
    pub time: SystemTime,
}

impl Packet {
    /// Creates a new `Packet` whith the given `data` and `source` addr.
    pub fn new(data: Bytes, source: SocketAddr) -> Self {
        Self {
            data,
            source,
            time: SystemTime::now(),
        }
    }
}

#[derive(Clone)]
pub enum IncomingMessage {
    Request(IncomingRequest),
    Response(IncomingResponse),
}

/// This type represents an received SIP request.
#[derive(Clone)]
pub struct IncomingRequest {
    /// The SIP message.
    pub request: Request,
    /// Incoming message info.
    pub incoming_info: Box<IncomingInfo>,
}

impl ops::Deref for IncomingRequest {
    type Target = Request;
    fn deref(&self) -> &Self::Target {
        &self.request
    }
}

impl ops::DerefMut for IncomingRequest {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.request
    }
}

/// This type represents an received SIP response.
#[derive(Clone)]
pub struct IncomingResponse {
    /// The SIP message.
    pub response: Response,
    /// Incoming message info.
    pub incoming_info: Box<IncomingInfo>,
}

impl ops::Deref for IncomingResponse {
    type Target = Response;
    fn deref(&self) -> &Self::Target {
        &self.response
    }
}

impl ops::DerefMut for IncomingResponse {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.response
    }
}

/// Incoming message info.
#[derive(Clone)]
pub struct IncomingInfo {
    /// The mandatory headers extracted from the message.
    pub mandatory_headers: MandatoryHeaders,
    /// The received transport packet.
    pub transport_msg: TransportMessage,
}

/// Represents the mandatory headers that every SIP message must contain.
#[derive(Clone)]
pub struct MandatoryHeaders {
    /// The topmost `Via` header.
    pub via: Via,
    /// The `From` header.
    pub from: FromHeader,
    /// The `To` header.
    pub to: To,
    /// The `Call-ID` header.
    pub call_id: CallId,
    /// The `CSeq` header.
    pub cseq: CSeq,
}

impl MandatoryHeaders {
    pub fn from_headers(headers: &Headers) -> Result<Self> {
        Self::try_from(headers)
    }
    pub fn into_headers(self) -> Headers {
        let mut headers = Headers::with_capacity(5);
        headers.push(Header::Via(self.via));
        headers.push(Header::From(self.from));
        headers.push(Header::To(self.to));
        headers.push(Header::CallId(self.call_id));
        headers.push(Header::CSeq(self.cseq));
        headers
    }
    /// Extracts a mandatory header.
    pub fn required<T>(header: Option<T>, name: &'static str) -> Result<T> {
        header.ok_or(Error::MissingHeader(name))
    }
}

impl TryFrom<&Headers> for MandatoryHeaders {
    type Error = Error;

    fn try_from(headers: &Headers) -> StdResult<Self, Self::Error> {
        let mut via: Option<Via> = None;
        let mut cseq: Option<CSeq> = None;
        let mut from: Option<FromHeader> = None;
        let mut call_id: Option<CallId> = None;
        let mut to: Option<To> = None;

        for header in headers.iter() {
            match header {
                Header::Via(v) if via.is_none() => via = Some(v.clone()),
                Header::From(f) => from = Some(f.clone()),
                Header::To(t) => to = Some(t.clone()),
                Header::CallId(c) => call_id = Some(c.clone()),
                Header::CSeq(c) => cseq = Some(*c),
                _ => (),
            }
        }
        let via = Self::required(via, Via::NAME)?;
        let from = Self::required(from, FromHeader::NAME)?;
        let to = Self::required(to, To::NAME)?;
        let call_id = Self::required(call_id, CallId::NAME)?;
        let cseq = Self::required(cseq, CSeq::NAME)?;

        Ok(MandatoryHeaders {
            via,
            from,
            to,
            call_id,
            cseq,
        })
    }
}

/// This type represents an outbound SIP request.
pub struct OutgoingRequest {
    /// The SIP request.
    pub request: Request,
    /// Metadata about how the message will be sent.
    pub target_info: TargetTransportInfo,
    /// Message encoded representation.
    pub encoded: Bytes,
}

/// This type represents an outgoing SIP response.
pub struct OutgoingResponse {
    /// The SIP response.
    pub response: Response,
    /// Metadata about how the message will be sent.
    pub(crate) dest_info: OutgoingDestInfo,
    /// Message encoded representation.
    pub(crate) encoded: Bytes,
}

/// Outgoing message info.
#[derive(Clone)]
pub struct TargetTransportInfo {
    /// The socket this message should be sent to.
    pub socket_addr: SocketAddr,
    /// The transport to use for sending the message.
    pub transport: TransportHandle,
}

#[derive(Clone)]
pub struct OutgoingDestInfo {
    pub host_port: (HostPort, TransportProtocol),
    pub transport: Option<TargetTransportInfo>,
}

impl fmt::Display for OutgoingDestInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(TargetTransportInfo { socket_addr, .. }) = self.transport {
            write!(f, "{socket_addr}")?;
        } else {
            write!(f, "{}", self.host_port.0.host)?;
        }

        Ok(())
    }
}

impl ops::Deref for OutgoingRequest {
    type Target = Request;
    fn deref(&self) -> &Self::Target {
        &self.request
    }
}

impl ops::DerefMut for OutgoingRequest {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.request
    }
}

impl OutgoingResponse {
    pub fn encoded_str(&self) -> &str {
        // SAFETY: An parsed OutgoingResponse is aways a correctly
        // encoded UTF-8 string.
        unsafe { std::str::from_utf8_unchecked(&self.encoded) }
    }
}

impl ops::Deref for OutgoingResponse {
    type Target = Response;
    fn deref(&self) -> &Self::Target {
        &self.response
    }
}

impl ops::DerefMut for OutgoingResponse {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.response
    }
}

impl Encode for OutgoingResponse {
    type Buffer = Bytes;
    type Error = std::io::Error;

    fn encode(&self) -> std::result::Result<Self::Buffer, std::io::Error> {
        let response = &self.response;
        let buf = BytesMut::new();
        let mut writer = buf.writer();

        write!(
            writer,
            "SIP/2.0 {} {}\r\n",
            response.status_line.code.as_u16(),
            response.status_line.reason.as_str()
        )?;
        write!(writer, "{}", response.headers)?;
        write_body(&mut writer, response.body.as_ref())?;

        Ok(writer.into_inner().freeze())
    }
}

impl Encode for OutgoingRequest {
    type Buffer = Bytes;
    type Error = std::io::Error;

    fn encode(&self) -> std::result::Result<Self::Buffer, std::io::Error> {
        let request = &self.request;
        let buf = BytesMut::new();
        let mut writer = buf.writer();

        write!(writer, "{}", request.req_line)?;
        write!(writer, "{}", request.headers)?;
        write_body(&mut writer, request.body.as_ref())?;

        Ok(writer.into_inner().freeze())
    }
}

fn write_body<W: Write>(writer: &mut W, body: Option<&SipBody>) -> std::io::Result<()> {
    const CONTENT_LENGTH: &str = ContentLength::NAME;
    if let Some(body) = body {
        write!(writer, "{CONTENT_LENGTH}: {}\r\n", body.len())?;
        write!(writer, "\r\n")?;
        writer.write_all(body)?;
    } else {
        write!(writer, "{CONTENT_LENGTH}: 0\r\n")?;
        write!(writer, "\r\n")?;
    }
    Ok(())
}
