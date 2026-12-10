//! Sparse logical resets for the Roll and Helix histories. Unlike a moving
//! delay tap, these effects can write noncontiguous parts of the same ring.

const PAGE_FRAMES: usize = 64;

pub(crate) struct History {
    tags: Vec<u64>,
    frames: usize,
    generation: u64,
}

impl History {
    pub(crate) fn try_new(frames: usize) -> Option<Self> {
        let pages = frames.div_ceil(PAGE_FRAMES);
        let mut tags = Vec::new();
        tags.try_reserve_exact(pages).ok()?;
        tags.resize(pages, 0);
        Some(Self {
            tags,
            frames,
            generation: 1,
        })
    }

    pub(crate) fn bytes(frames: usize) -> usize {
        frames.div_ceil(PAGE_FRAMES) * std::mem::size_of::<u64>()
    }

    pub(crate) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            // Only on wrap (after 2^64 resets); clear tags, not sample storage.
            self.tags.fill(0);
            self.generation = 1;
        }
    }

    pub(crate) fn view<'a>(&'a mut self, samples: &'a mut [f32]) -> StereoLine<'a> {
        debug_assert_eq!(samples.len(), 2 * self.frames);
        StereoLine {
            samples,
            history: self,
        }
    }

    #[cfg(test)]
    pub(crate) fn eager_reference() -> Self {
        Self {
            tags: Vec::new(),
            frames: 0,
            generation: 0,
        }
    }
}

pub(crate) struct StereoLine<'a> {
    samples: &'a mut [f32],
    history: &'a mut History,
}

impl StereoLine<'_> {
    pub(crate) fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    #[inline]
    pub(crate) fn at(&self, frame: usize) -> [f32; 2] {
        #[cfg(test)]
        let eager = self.history.generation == 0;
        #[cfg(not(test))]
        let eager = false;
        if eager || self.history.tags[frame / PAGE_FRAMES] == self.history.generation {
            [self.samples[frame * 2], self.samples[frame * 2 + 1]]
        } else {
            [0.0; 2]
        }
    }

    /// Zero just the newly touched pages. The writer gets one contiguous slice
    /// so a forward or backward roll capture doesn't check a tag per sample.
    #[inline]
    pub(crate) fn write_range(&mut self, start: usize, count: usize) -> &mut [f32] {
        if count == 0 {
            return &mut self.samples[..0];
        }
        let end = start + count;
        #[cfg(test)]
        if self.history.generation == 0 {
            return &mut self.samples[start * 2..end * 2];
        }
        let first = start / PAGE_FRAMES;
        let last = (end - 1) / PAGE_FRAMES;
        for page in first..=last {
            let tag = &mut self.history.tags[page];
            if *tag != self.history.generation {
                let i = page * PAGE_FRAMES * 2;
                let j = (i + PAGE_FRAMES * 2).min(self.samples.len());
                // The caller overwrites the requested frames before it
                // can read again; don't zero the part it is about to write.
                self.samples[i..i.max(start * 2)].fill(0.0);
                self.samples[j.min(end * 2)..j].fill(0.0);
                *tag = self.history.generation;
            }
        }
        &mut self.samples[start * 2..end * 2]
    }

    #[inline]
    pub(crate) fn put(&mut self, frame: usize, value: [f32; 2]) {
        self.write_range(frame, 1).copy_from_slice(&value);
    }

    #[cfg(test)]
    pub(crate) fn eager_reference<'a>(
        samples: &'a mut [f32],
        backing: &'a mut History,
    ) -> StereoLine<'a> {
        StereoLine {
            samples,
            history: backing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_pages_match_eager_resets_through_overlapping_writes() {
        let frames = PAGE_FRAMES * 5 + 7;
        let mut physical = vec![f32::NAN; frames * 2];
        let mut eager = vec![0.0; frames * 2];
        let mut sparse = History::try_new(frames).unwrap();
        let mut expected = History::eager_reference();
        for _ in 0..3 {
            let mut actual = sparse.view(&mut physical);
            let mut reference = StereoLine::eager_reference(&mut eager, &mut expected);
            for (first, count) in [
                (127, 6),
                (3, 2),
                (65, 2),
                (198, 1),
                (326, 1),
                (0, 71),
                (68, 7),
            ] {
                let values = vec![0.5; count * 2];
                actual.write_range(first, count).copy_from_slice(&values);
                reference.write_range(first, count).copy_from_slice(&values);
                for frame in 0..frames {
                    assert_eq!(actual.at(frame), reference.at(frame), "frame {frame}");
                }
            }
            sparse.reset();
            assert!(physical.iter().any(|v| v.is_nan()), "no full-line clear");
            eager.fill(0.0);
        }
    }
}
