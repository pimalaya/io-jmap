//! # Scripted net module
//!
//! [`NetServer`], a net module for the test catalogue standing in for the
//! servers: each read is answered with the next canned reply. A fake kept
//! for `commands_run_as_send_futures` alone, until an async net host
//! serves `ServeAsync<Net, _>`.

use std::collections::VecDeque;

use io_free::{
    app::{self, Serve, ServeAsync},
    buffer::{Handle, HostBuffers},
    pump::Answer,
    vocab::Yields,
};
use io_net::{
    Net, NetAnswer, NetClose, NetError, NetIo, NetRead, NetSlot, NetWrite, NetYield,
    connect::NetConnect,
};

/// The replies to come.
#[derive(Debug, Default)]
pub struct NetServer {
    /// The bytes each read gets, in order, whatever its stream; none left
    /// ends the stream.
    replies: VecDeque<Vec<u8>>,
    /// How many connections were opened, numbering the next handle.
    connects: u32,
}

impl NetServer {
    /// Adds `replies` to the ones to come.
    pub fn reply<'a>(&mut self, replies: impl IntoIterator<Item = &'a [u8]>) {
        self.replies.extend(replies.into_iter().map(<[u8]>::to_vec));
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
            NetYield::Connect(_) => {
                let handle = Handle(self.connects);
                self.connects += 1;
                answer.reply(<V as Yields<NetConnect>>::reply(Ok(handle)));
            }
            NetYield::Write(_) => {
                answer.reply(<V as Yields<NetWrite>>::reply(Ok(())));
            }
            NetYield::Read(params) if params.timeout.is_some_and(|t| t.is_zero()) => {
                answer.fail::<NetRead>(NetError::TimedOut);
            }
            NetYield::Read(params) => {
                let handle = params.handle;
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
            NetYield::Close(_) => {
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
pub type Slot = NetSlot;
