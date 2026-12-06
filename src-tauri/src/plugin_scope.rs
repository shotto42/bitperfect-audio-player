use std::{collections::VecDeque, ops::Range, sync::Arc};

use anyhow::{Result, ensure};

use super::BLOCK_FRAMES;

const POINT_BYTES: usize = size_of::<[f32; 2]>();
const HISTORY_POINTS: usize = 8192;

pub(super) struct ScopeBuffer {
    ptr: usize,
    generation: u32,
    end: u64,
    points: VecDeque<[f32; 2]>,
}

#[derive(Clone)]
pub(super) struct ScopeSnapshot {
    generation: u32,
    end: u64,
    points: Arc<[[f32; 2]]>,
}

impl ScopeBuffer {
    pub(super) fn new(ptr: usize, pcm: Range<usize>, memory_size: usize) -> Result<Self> {
        ensure!(
            ptr.is_multiple_of(4),
            "Scope buffer must be four-byte aligned"
        );
        let end = ptr
            .checked_add(BLOCK_FRAMES * POINT_BYTES)
            .filter(|&end| end <= memory_size)
            .ok_or_else(|| anyhow::anyhow!("Scope buffer must fit in plugin memory"))?;
        ensure!(
            end <= pcm.start || ptr >= pcm.end,
            "Scope buffer overlaps PCM"
        );
        Ok(Self {
            ptr,
            generation: 0,
            end: 0,
            points: VecDeque::with_capacity(HISTORY_POINTS),
        })
    }

    pub(super) fn capture(&mut self, memory: &[u8], frames: usize) {
        let overflow = (self.points.len() + frames).saturating_sub(HISTORY_POINTS);
        self.points.drain(..overflow);
        let bytes = &memory[self.ptr..self.ptr + frames * POINT_BYTES];
        self.points
            .extend(bytes.as_chunks::<POINT_BYTES>().0.iter().map(|point| {
                let words = point.as_chunks::<4>().0;
                [words[0], words[1]].map(|word| {
                    let value = f32::from_le_bytes(word);
                    if value.is_finite() { value } else { 0.0 }
                })
            }));
        self.end += frames as u64;
    }

    pub(super) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.end = 0;
        self.points.clear();
    }

    pub(super) fn publish(&self, snapshot: &mut Option<ScopeSnapshot>) {
        if snapshot
            .as_ref()
            .is_some_and(|last| last.end == self.end && last.generation == self.generation)
        {
            return;
        }
        *snapshot = Some(ScopeSnapshot {
            generation: self.generation,
            end: self.end,
            points: self.points.iter().copied().collect(),
        });
    }
}

#[cfg(feature = "desktop")]
mod transport {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Serialize};

    use super::{POINT_BYTES, ScopeSnapshot};
    use crate::plugin::PluginView;

    #[derive(Deserialize)]
    pub struct ScopeCursor {
        generation: u32,
        end: u64,
    }

    #[derive(Serialize)]
    pub struct ScopeTrace {
        generation: u32,
        start: u64,
        end: u64,
        points: String,
    }

    impl PluginView {
        pub fn scope_trace(&self, cursor: Option<ScopeCursor>) -> Option<ScopeTrace> {
            self.scope_data.as_ref()?.trace(cursor)
        }
    }

    impl ScopeSnapshot {
        pub(super) fn trace(&self, cursor: Option<ScopeCursor>) -> Option<ScopeTrace> {
            let oldest = self.end - self.points.len() as u64;
            let start = match cursor {
                Some(cursor) if cursor.generation == self.generation && cursor.end <= self.end => {
                    if cursor.end == self.end {
                        return None;
                    }
                    cursor.end.max(oldest)
                }
                _ => oldest,
            };
            let mut bytes = Vec::with_capacity((self.end - start) as usize * POINT_BYTES);
            for &[x, y] in &self.points[(start - oldest) as usize..] {
                bytes.extend_from_slice(&x.to_le_bytes());
                bytes.extend_from_slice(&y.to_le_bytes());
            }
            Some(ScopeTrace {
                generation: self.generation,
                start,
                end: self.end,
                points: STANDARD.encode(bytes),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::plugin::scope::{HISTORY_POINTS, ScopeBuffer};

        #[test]
        fn scope_transport_sends_only_new_points_and_reports_gaps_and_resets() {
            let mut scope = ScopeBuffer::new(0, 4096..8192, 8192).unwrap();
            let mut memory = [0; 4096];
            memory[..4].copy_from_slice(&0.25_f32.to_le_bytes());
            memory[4..8].copy_from_slice(&(-0.5_f32).to_le_bytes());
            let mut snapshot = None;
            scope.capture(&memory, 1);
            scope.publish(&mut snapshot);
            let first = snapshot.as_ref().unwrap().trace(None).unwrap();
            assert_eq!((first.generation, first.start, first.end), (0, 0, 1));
            assert_eq!(STANDARD.decode(first.points).unwrap(), &memory[..8]);

            let cursor = || {
                Some(ScopeCursor {
                    generation: 0,
                    end: 1,
                })
            };
            assert!(snapshot.as_ref().unwrap().trace(cursor()).is_none());
            scope.capture(&memory, 2);
            scope.publish(&mut snapshot);
            let delta = snapshot.as_ref().unwrap().trace(cursor()).unwrap();
            assert_eq!((delta.start, delta.end), (1, 3));

            for _ in 0..HISTORY_POINTS / crate::plugin::BLOCK_FRAMES {
                scope.capture(&memory, crate::plugin::BLOCK_FRAMES);
            }
            scope.publish(&mut snapshot);
            let retained = snapshot.as_ref().unwrap().trace(cursor()).unwrap();
            assert_eq!(
                (retained.start, retained.end),
                (3, HISTORY_POINTS as u64 + 3)
            );

            scope.reset();
            scope.publish(&mut snapshot);
            let reset = snapshot.as_ref().unwrap().trace(cursor()).unwrap();
            assert_eq!((reset.generation, reset.start, reset.end), (1, 0, 0));
            assert!(reset.points.is_empty());
        }
    }
}

#[cfg(feature = "desktop")]
pub use transport::{ScopeCursor, ScopeTrace};
