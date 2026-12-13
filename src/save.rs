//! Write a ring-buffer snapshot to .mp4 without re-encoding:
//! appsrc(h264) → h264parse ┐
//!                          ├→ mp4mux → filesink
//! appsrc(aac)  → aacparse  ┘

use crate::ring::{Snapshot, ts};
use anyhow::{Context, Result, anyhow, bail};
use gst::ClockTime;
use gst::prelude::*;
use std::path::Path;

fn appsrc(caps: &gst::Caps) -> gst_app::AppSrc {
    gst_app::AppSrc::builder()
        .caps(caps)
        .format(gst::Format::Time)
        .is_live(false)
        .max_bytes(0)
        .block(false)
        .build()
}

fn rebased(buf: &gst::Buffer, base: ClockTime) -> Option<gst::Buffer> {
    let pts = ts(buf)?.checked_sub(base)?;
    let mut b = buf.copy(); // shallow: shares the memory
    {
        let m = b.get_mut()?;
        m.set_pts(pts);
        let dts = buf.dts().and_then(|d| d.checked_sub(base)).unwrap_or(pts);
        m.set_dts(dts);
    }
    Some(b)
}

pub fn write_mp4(snap: Snapshot, path: &Path) -> Result<ClockTime> {
    let vcaps = snap
        .video
        .caps
        .clone()
        .ok_or_else(|| anyhow!("no video yet"))?;
    let base = snap
        .video
        .pkts
        .front()
        .and_then(|b| ts(b))
        .ok_or_else(|| anyhow!("buffer is empty, nothing to save yet"))?;
    let last = snap.video.pkts.back().and_then(|b| ts(b)).unwrap_or(base);

    if std::env::var_os("RCLIP_DEBUG").is_some() {
        eprintln!(
            "rclip: save: {} video pkts, {} audio pkts, audio caps {:?}, v {:?}..{:?} a {:?}..{:?}",
            snap.video.pkts.len(),
            snap.audio.pkts.len(),
            snap.audio.caps,
            base,
            last,
            snap.audio.pkts.front().and_then(|b| ts(b)),
            snap.audio.pkts.back().and_then(|b| ts(b))
        );
    }
    let pipeline = gst::Pipeline::with_name("rclip-save");
    // Headers-first ("faststart") file without `faststart=true`: that mode
    // stages the whole clip in a temp file under /tmp, which is usually tmpfs,
    // i.e. a second copy of the clip in RAM. Instead reserve room for the
    // index at the start of the file; we know the duration up front.
    // The index costs ~5 bytes per packet; reserve 12 per video packet per
    // second (the busiest track), unused space becomes a `free` atom.
    let mux = gst::ElementFactory::make("mp4mux").build()?;
    let dur = last.saturating_sub(base);
    let pkts_per_sec = snap.video.pkts.len() as u64 * 1000 / dur.mseconds().max(1000);
    let per_sec = (pkts_per_sec * 12).clamp(550, 10_000) as u32;
    mux.set_property(
        "reserved-max-duration",
        (dur + ClockTime::from_seconds(5)).nseconds(),
    );
    mux.set_property("reserved-bytes-per-sec", per_sec);
    let sink = gst::ElementFactory::make("filesink")
        .property("location", path.to_string_lossy().to_string())
        .build()?;
    pipeline.add_many([&mux, &sink])?;
    mux.link(&sink)?;

    let vsrc = appsrc(&vcaps);
    let vparse = gst::ElementFactory::make("h264parse").build()?;
    pipeline.add_many([vsrc.upcast_ref(), &vparse])?;
    vsrc.link(&vparse)?;
    vparse.link(&mux).context("linking video to mp4mux")?;

    let audio = match (&snap.audio.caps, snap.audio.pkts.is_empty()) {
        (Some(acaps), false) => {
            let asrc = appsrc(acaps);
            let aparse = gst::ElementFactory::make("aacparse").build()?;
            pipeline.add_many([asrc.upcast_ref(), &aparse])?;
            asrc.link(&aparse)?;
            aparse.link(&mux).context("linking audio to mp4mux")?;
            Some(asrc)
        }
        _ => None,
    };

    pipeline.set_state(gst::State::Playing)?;

    for b in &snap.video.pkts {
        if let Some(b) = rebased(b, base) {
            vsrc.push_buffer(b)
                .map_err(|e| anyhow!("push video: {e:?}"))?;
        }
    }
    vsrc.end_of_stream().ok();

    if let Some(asrc) = &audio {
        for b in &snap.audio.pkts {
            if ts(b).is_some_and(|t| t > last) {
                break;
            }
            if let Some(b) = rebased(b, base) {
                asrc.push_buffer(b)
                    .map_err(|e| anyhow!("push audio: {e:?}"))?;
            }
        }
        asrc.end_of_stream().ok();
    }

    let bus = pipeline.bus().unwrap();
    let res = loop {
        let Some(msg) = bus.timed_pop(ClockTime::from_seconds(60)) else {
            break Err(anyhow!("timed out writing clip"));
        };
        match msg.view() {
            gst::MessageView::Eos(_) => break Ok(()),
            gst::MessageView::Error(e) => {
                break Err(anyhow!("{} ({:?})", e.error(), e.debug()));
            }
            _ => {}
        }
    };
    pipeline.set_state(gst::State::Null)?;
    res?;

    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) == 0 {
        bail!("clip file is empty");
    }
    Ok(last.saturating_sub(base))
}
