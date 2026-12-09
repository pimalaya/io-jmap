//! # Scripted net module
//!
//! [`NetServer`], a net module for test catalogues standing in for the
//! servers: each read is answered with the next canned reply, every
//! request kept in [`NetServer::log`] for the test to look at.

use std::collections::VecDeque;

use io_free::{
    app::{self, Serve, ServeAsync},
    buffer::HostBuffers,
    net::{
        Handle, Net, NetClose, NetError, NetIo, NetRead, NetWrite, NetYield,
        connect::{NetConnect, NetConnectTo, NetEndpoint},
    },
    pump::Answer,
    slot,
    vocab::Yields,
};

/// The replies to come, and what the module saw.
#[derive(Debug, Default)]
pub struct NetServer {
    /// The bytes each read gets, in order, whatever its stream; none left
    /// ends the stream.
    pub replies: VecDeque<Vec<u8>>,
    /// Every byte written, every stream together.
    pub written: Vec<u8>,
    /// Every request, as `connect host:port 0`, `write 0`, `read 0` or
    /// `close 0`; a read checking an idle stream, answered as timed out,
    /// is left out.
    pub log: Vec<String>,
    /// How many connections were opened, numbering the next handle.
    connects: u32,
}

impl NetServer {
    /// Adds `replies` to the ones to come.
    pub fn reply<'a>(&mut self, replies: impl IntoIterator<Item = &'a [u8]>) {
        self.replies.extend(replies.into_iter().map(<[u8]>::to_vec));
    }

    /// The request lines written, in order.
    pub fn lines(&self) -> Vec<String> {
        let written = String::from_utf8_lossy(&self.written);
        let lines = written
            .split("\r\n")
            .filter(|line| line.ends_with(" HTTP/1.1"));
        lines.map(String::from).collect()
    }

    /// Checks every reply was read.
    pub fn done(&self) {
        let left = self.replies.len();
        assert_eq!(left, 0, "{left} replies never read: {:?}", self.log);
    }
}

impl app::Module<'_> for NetServer {
    type Vocab = Net;
    type View = ();

    fn new((): ()) -> Self {
        Self::default()
    }
}

impl<V: NetIo> Serve<Net, V> for NetServer {
    fn serve<B: HostBuffers>(&mut self, ask: NetYield, mut answer: Answer<'_, V, B>) {
        match ask {
            NetYield::Connect(NetConnectTo { endpoint, .. }) => {
                let handle = Handle(self.connects);
                self.connects += 1;
                self.log
                    .push(format!("connect {} {}", show(&endpoint), handle.0));
                answer.reply(<V as Yields<NetConnect>>::reply(Ok(handle)));
            }
            NetYield::Write(params) => {
                self.log.push(format!("write {}", params.handle.0));
                self.written.extend_from_slice(&params.bytes);
                answer.reply(<V as Yields<NetWrite>>::reply(Ok(())));
            }
            NetYield::Read(params) if params.timeout.is_some_and(|t| t.is_zero()) => {
                answer.fail::<NetRead>(NetError::TimedOut);
            }
            NetYield::Read(params) => {
                let handle = params.handle;
                self.log.push(format!("read {}", handle.0));

                let reply = self.replies.pop_front().unwrap_or_default();
                let mut rest = reply.as_slice();

                loop {
                    let spare = answer.spare(handle).expect("read buffer full");
                    let n = spare.len().min(rest.len());
                    spare[..n].copy_from_slice(&rest[..n]);
                    rest = &rest[n..];

                    if rest.is_empty() {
                        break answer.filled(handle, n);
                    }

                    answer.buffers().filled(handle, n);
                }
            }
            NetYield::Close(handle) => {
                self.log.push(format!("close {}", handle.0));
                answer.buffers().remove(handle);
                answer.reply(<V as Yields<NetClose>>::reply(Ok(())));
            }
            _ => panic!("unexpected network request"),
        }
    }
}

impl<V: NetIo> ServeAsync<Net, V> for NetServer {
    async fn serve<B: HostBuffers>(&mut self, ask: NetYield, answer: Answer<'_, V, B>) {
        Serve::serve(self, ask, answer)
    }
}

/// The module a test catalogue reads.
pub type Module<'a> = NetServer;

/// Its slot.
pub type Slot = slot::Net;

fn show(endpoint: &NetEndpoint) -> String {
    match endpoint {
        NetEndpoint::Tcp { host, port } => format!("{host}:{port}"),
        NetEndpoint::Tls { host, port, alpn } => format!("tls {host}:{port} {alpn:?}"),
        endpoint => format!("{endpoint:?}"),
    }
}
