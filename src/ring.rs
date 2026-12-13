//! The rolling buffer: encoded packets for the last N seconds.

use gst::ClockTime;
use std::collections::VecDeque;

#[derive(Default)]
pub struct Track {
    pub caps: Option<gst::Caps>,
    pub pkts: VecDeque<gst::Buffer>,
}

impl Track {
    pub fn bytes(&self) -> usize {
        self.pkts.iter().map(|b| b.size()).sum()
    }

    /// Bytes actually allocated for the packets (>= `bytes()` when an
    /// element hands out buffers bigger than their payload).
    pub fn alloc_bytes(&self) -> usize {
        self.pkts
            .iter()
            .flat_map(|b| b.iter_memories())
            .map(|m| m.maxsize())
            .sum()
    }
}

pub fn ts(b: &gst::BufferRef) -> Option<ClockTime> {
    b.pts().or(b.dts())
}

fn is_key(b: &gst::BufferRef) -> bool {
    !b.flags().contains(gst::BufferFlags::DELTA_UNIT)
}

pub struct Ring {
    pub keep: ClockTime,
    pub video: Track,
    pub audio: Track,
}

/// A copy of the buffer at one instant, handed to the saver thread.
/// Cloning gst::Buffer only bumps a refcount, so this is cheap.
pub struct Snapshot {
    pub video: Track,
    pub audio: Track,
}

impl Ring {
    pub fn new(seconds: u32) -> Self {
        Self {
            keep: ClockTime::from_seconds(seconds as u64),
            video: Track::default(),
            audio: Track::default(),
        }
    }

    pub fn push_video(&mut self, caps: Option<gst::Caps>, buf: gst::Buffer) {
        if caps.is_some() && self.video.caps != caps {
            // Resolution change etc: old packets can't be muxed with new caps.
            if self.video.caps.is_some() {
                self.video.pkts.clear();
            }
            self.video.caps = caps;
        }
        // Don't start the buffer on a delta frame.
        if self.video.pkts.is_empty() && !is_key(&buf) {
            return;
        }
        self.video.pkts.push_back(buf);
        self.trim_video();
    }

    pub fn push_audio(&mut self, caps: Option<gst::Caps>, buf: gst::Buffer) {
        if caps.is_some() {
            self.audio.caps = caps;
        }
        self.audio.pkts.push_back(buf);
        self.trim_audio();
    }

    /// Drop whole GOPs from the front while the *next* keyframe is still
    /// older than the cutoff, so the buffer always starts on a keyframe and
    /// covers at least `keep`.
    fn trim_video(&mut self) {
        let Some(newest) = self.video.pkts.back().and_then(|b| ts(b)) else {
            return;
        };
        let Some(cutoff) = newest.checked_sub(self.keep) else {
            return;
        };
        loop {
            let next_key = self
                .video
                .pkts
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, b)| is_key(b))
                .map(|(i, b)| (i, ts(b)));
            match next_key {
                Some((i, Some(t))) if t <= cutoff => {
                    self.video.pkts.drain(..i);
                }
                _ => break,
            }
        }
    }

    fn trim_audio(&mut self) {
        // Keep audio aligned to the start of the video, with 1s of slack.
        let start = match self.video.pkts.front().and_then(|b| ts(b)) {
            Some(t) => t.saturating_sub(ClockTime::SECOND),
            None => match self.audio.pkts.back().and_then(|b| ts(b)) {
                Some(n) => n.saturating_sub(self.keep),
                None => return,
            },
        };
        while let Some(front) = self.audio.pkts.front() {
            match ts(front) {
                Some(t) if t < start => {
                    self.audio.pkts.pop_front();
                }
                _ => break,
            }
        }
    }

    pub fn set_seconds(&mut self, s: u32) {
        self.keep = ClockTime::from_seconds(s as u64);
        self.trim_video();
        self.trim_audio();
        // A shorter buffer won't regrow the deques; give the slots back.
        for t in [&mut self.video, &mut self.audio] {
            if t.pkts.capacity() > 2 * t.pkts.len() {
                t.pkts.shrink_to_fit();
            }
        }
    }

    pub fn duration(&self) -> ClockTime {
        let first = self.video.pkts.front().and_then(|b| ts(b));
        let last = self.video.pkts.back().and_then(|b| ts(b));
        match (first, last) {
            (Some(a), Some(b)) => b.saturating_sub(a),
            _ => ClockTime::ZERO,
        }
    }

    /// Snapshot of the last `seconds` (or the whole buffer when None),
    /// starting at the nearest keyframe at or before that point.
    pub fn snapshot(&self, seconds: Option<u32>) -> Snapshot {
        let mut video: VecDeque<gst::Buffer> = self.video.pkts.iter().cloned().collect();
        if let (Some(s), Some(newest)) = (seconds, video.back().and_then(|b| ts(b))) {
            let cutoff = newest.saturating_sub(ClockTime::from_seconds(s as u64));
            // Last keyframe with ts <= cutoff.
            let start = video
                .iter()
                .enumerate()
                .rev()
                .find(|(_, b)| is_key(b) && ts(b).is_some_and(|t| t <= cutoff))
                .map(|(i, _)| i)
                .unwrap_or(0);
            video.drain(..start);
        }
        Snapshot {
            video: Track {
                caps: self.video.caps.clone(),
                pkts: video,
            },
            audio: Track {
                caps: self.audio.caps.clone(),
                pkts: self.audio.pkts.iter().cloned().collect(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(ms: u64, key: bool) -> gst::Buffer {
        let mut b = gst::Buffer::with_size(10).unwrap();
        {
            let m = b.get_mut().unwrap();
            m.set_pts(ClockTime::from_mseconds(ms));
            if !key {
                m.set_flags(gst::BufferFlags::DELTA_UNIT);
            }
        }
        b
    }

    #[test]
    fn keeps_n_seconds_starting_on_keyframe() {
        gst::init().unwrap();
        let mut r = Ring::new(3);
        // 10s at 10fps, keyframe every 1s.
        for i in 0..100u64 {
            r.push_video(None, pkt(i * 100, i % 10 == 0));
        }
        let first = ts(r.video.pkts.front().unwrap()).unwrap();
        let last = ts(r.video.pkts.back().unwrap()).unwrap();
        assert!(is_key(r.video.pkts.front().unwrap()));
        assert!(last - first >= ClockTime::from_seconds(3));
        assert!(last - first <= ClockTime::from_seconds(4));
    }

    #[test]
    fn skips_leading_delta_frames() {
        gst::init().unwrap();
        let mut r = Ring::new(3);
        r.push_video(None, pkt(0, false));
        assert!(r.video.pkts.is_empty());
        r.push_video(None, pkt(100, true));
        assert_eq!(r.video.pkts.len(), 1);
    }

    #[test]
    fn alloc_bytes_counts_whole_allocation() {
        gst::init().unwrap();
        let mut r = Ring::new(10);
        for i in 0..20u64 {
            r.push_video(None, pkt(i * 100, i % 10 == 0));
        }
        assert_eq!(r.video.bytes(), 20 * 10);
        assert!(r.video.alloc_bytes() >= r.video.bytes());
    }

    #[test]
    fn shrinking_buffer_releases_capacity() {
        gst::init().unwrap();
        let mut r = Ring::new(60);
        // 60s at 60fps, keyframe every 1s.
        for i in 0..3600u64 {
            r.push_video(None, pkt(i * 1000 / 60, i % 60 == 0));
        }
        let before = r.video.pkts.capacity();
        r.set_seconds(5);
        assert!(is_key(r.video.pkts.front().unwrap()));
        assert!(r.duration() >= ClockTime::from_seconds(5));
        assert!(r.duration() <= ClockTime::from_seconds(6));
        assert!(r.video.pkts.capacity() < before / 4);
    }

    #[test]
    fn snapshot_shorter_than_buffer() {
        gst::init().unwrap();
        let mut r = Ring::new(10);
        for i in 0..100u64 {
            r.push_video(None, pkt(i * 100, i % 10 == 0));
        }
        let s = r.snapshot(Some(2));
        let first = ts(s.video.pkts.front().unwrap()).unwrap();
        assert!(is_key(s.video.pkts.front().unwrap()));
        assert_eq!(first, ClockTime::from_seconds(7));
    }
}
