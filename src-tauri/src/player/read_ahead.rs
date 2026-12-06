use std::{
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
};

use anyhow::{Context, Result, bail, ensure};

use crate::media::{Block, Format};

const QUEUE_BLOCKS: usize = 16;
const BLOCKS_PER_SECOND: u32 = 50;

pub(super) enum Read {
    Block(Format),
    Waiting,
    Ended,
}

pub(super) struct ReadAhead {
    ready: Receiver<Result<Option<Block>>>,
    recycle: Sender<Block>,
    format: Format,
}

impl ReadAhead {
    pub fn spawn(
        mut decode: impl FnMut(&mut Block) -> Result<Option<Format>> + Send + 'static,
        format: Format,
    ) -> Result<Self> {
        let (send, ready) = mpsc::sync_channel(QUEUE_BLOCKS);
        let (recycle, reusable) = mpsc::channel::<Block>();
        // Use blocks of about 20 ms so the queue covers the same time at every rate.
        let block_samples =
            format.rate.div_ceil(BLOCKS_PER_SECOND) as usize * format.channels as usize;
        thread::Builder::new()
            .name("bitstream-dsd-conversion".into())
            .spawn(move || {
                let mut decoded = Block::default();
                let mut queued = Block(Vec::with_capacity(block_samples));
                let result = (|| {
                    while let Some(decoded_format) = decode(&mut decoded)? {
                        ensure!(
                            decoded_format == format,
                            "PCM format changed within the track"
                        );
                        let mut samples = decoded.0.as_slice();
                        while !samples.is_empty() {
                            let take = (block_samples - queued.0.len()).min(samples.len());
                            let (head, tail) = samples.split_at(take);
                            queued.0.extend_from_slice(head);
                            samples = tail;
                            if queued.0.len() == block_samples {
                                // Dropping the receiver on stop, seek, or a track change
                                // wakes a producer waiting for space.
                                if send.send(Ok(Some(queued))).is_err() {
                                    return Ok(());
                                }
                                queued = reusable
                                    .try_recv()
                                    .unwrap_or_else(|_| Block(Vec::with_capacity(block_samples)));
                                queued.0.clear();
                            }
                        }
                    }
                    if !queued.0.is_empty() && send.send(Ok(Some(queued))).is_err() {
                        return Ok(());
                    }
                    let _ = send.send(Ok(None));
                    Ok(())
                })();
                if let Err(error) = result {
                    let _ = send.send(Err(error));
                }
            })
            .context("Could not start read-ahead for DSD conversion")?;
        Ok(Self {
            ready,
            recycle,
            format,
        })
    }

    pub fn next(&self, block: &mut Block) -> Result<Read> {
        match self.ready.try_recv() {
            Ok(Ok(Some(ready))) => {
                let _ = self.recycle.send(std::mem::replace(block, ready));
                Ok(Read::Block(self.format))
            }
            Ok(Ok(None)) => Ok(Read::Ended),
            Ok(Err(error)) => Err(error),
            Err(TryRecvError::Empty) => Ok(Read::Waiting),
            Err(TryRecvError::Disconnected) => bail!("The DSD conversion thread stopped"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn slow_conversion_never_blocks_the_output_reader() {
        let format = Format {
            rate: 44_100,
            channels: 2,
            mask: 3,
            depth: 24,
            floating: false,
        };
        let (continue_decode, wait) = mpsc::channel();
        let mut next = 0;
        let source = ReadAhead::spawn(
            move |decoded| {
                if next == 0 {
                    wait.recv_timeout(Duration::from_secs(2))?;
                    decoded.0 = (0..2_007 * 2).collect();
                    next += 1;
                    Ok(Some(format))
                } else {
                    Ok(None)
                }
            },
            format,
        )
        .unwrap();
        assert!(matches!(
            source.next(&mut Block::default()).unwrap(),
            Read::Waiting
        ));
        continue_decode.send(()).unwrap();
        let mut actual = Vec::new();
        let mut block = Block::default();
        while let Some(message) = source
            .ready
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
        {
            let _ = source.recycle.send(std::mem::replace(&mut block, message));
            actual.extend_from_slice(&block.0);
        }
        assert_eq!(actual, (0..2_007 * 2).collect::<Vec<_>>());
    }
}
