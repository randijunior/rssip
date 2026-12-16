use std::net::SocketAddr;

use tokio::io::{AsyncRead, AsyncWrite, ReadHalf};
use tokio_stream::StreamExt;
use tokio_util::codec::FramedRead;

use crate::Result;
use self::decode::{FramedMessage, StreamingDecoder};
use crate::transport::message::{Packet, TransportMessage};
use crate::transport::{
    KEEPALIVE_RESPONSE, TransportHandle, TransportLayer,
};

pub(crate)mod decode;

pub async fn read<S>(
    mut framed: FramedRead<ReadHalf<S>, StreamingDecoder>,
    peer: SocketAddr,
    transport: TransportHandle,
    transports: TransportLayer,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite,
{
    loop {
        match framed.next().await {
            Some(Ok(FramedMessage::Complete(data))) => {
                let packet = Packet::new(data, peer);
                let transport = transport.clone();
                let msg = TransportMessage { transport, packet };

                transports.receive_message(msg);
            }
            Some(Ok(FramedMessage::KeepaliveRequest)) => {
                transport.send_msg(KEEPALIVE_RESPONSE, &peer).await?;
            }
            Some(Ok(FramedMessage::KeepaliveResponse)) => (),
            Some(Err(err)) => {
                return Err(err.into());
            }
            None => {
                log::info!("TCP connection disconnected: {}", peer);
                transports.remove_transport(&transport.key());
                break;
            }
        };
    }

    Ok(())
}
