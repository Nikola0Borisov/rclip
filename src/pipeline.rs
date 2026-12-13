//! Capture + encode pipeline. Everything ends in two appsinks that push
//! encoded packets into the ring buffer.
//!
//!  pipewiresrc → queue → videorate → [videoscale] → videoconvert → H.264 encoder → h264parse → appsink
//!  pulsesrc(monitor) [+ pulsesrc(mic) → audiomixer] → audioconvert → AAC encoder → aacparse → appsink

use crate::config::Config;
use crate::ring::Ring;
use anyhow::{Context, Result, anyhow, bail};
use gst::prelude::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
pub enum VideoSource {
    Portal { fd: i32, node_id: u32 },
    Test,
}

fn make(factory: &str) -> Result<gst::Element> {
    gst::ElementFactory::make(factory).build().with_context(|| {
        format!("GStreamer element '{factory}' is missing (see README for packages)")
    })
}

fn exists(factory: &str) -> bool {
    gst::ElementFactory::find(factory).is_some()
}

/// Set a property only if the element has it (property names vary a bit
/// between GStreamer versions).
fn set_if(e: &gst::Element, name: &str, value: &str) {
    if e.find_property(name).is_some() {
        e.set_property_from_str(name, value);
    }
}

fn caps_filter(caps: &str) -> Result<gst::Element> {
    let caps: gst::Caps = caps.parse().map_err(|_| anyhow!("bad caps {caps}"))?;
    Ok(gst::ElementFactory::make("capsfilter")
        .property("caps", caps)
        .build()?)
}

/// Returns (encoder element, raw format it wants, human name).
fn make_encoder(cfg: &Config) -> Result<(gst::Element, &'static str, String)> {
    let gop = (cfg.fps * cfg.keyframe_interval_secs).to_string();
    let kbps = cfg.bitrate_kbps.to_string();
    let want = cfg.encoder.to_lowercase();

    let candidates: Vec<&str> = match want.as_str() {
        "nvenc" | "nvidia" => vec!["nvh264enc", "nvcudah264enc"],
        "vaapi" | "va" | "amd" | "intel" => vec!["vah264enc", "vah264lpenc", "vaapih264enc"],
        "x264" | "software" | "cpu" => vec!["x264enc"],
        _ => vec![
            "nvh264enc",
            "nvcudah264enc",
            "vah264enc",
            "vah264lpenc",
            "vaapih264enc",
            "x264enc",
        ],
    };

    for name in candidates {
        if !exists(name) {
            continue;
        }
        let e = match make(name) {
            Ok(e) => e,
            Err(_) => continue,
        };
        // Probe: hardware encoders can be registered but fail to open.
        if e.set_state(gst::State::Ready).is_err() {
            let _ = e.set_state(gst::State::Null);
            eprintln!("rclip: encoder {name} present but failed to open, trying next");
            continue;
        }
        let _ = e.set_state(gst::State::Null);

        match name {
            "nvh264enc" | "nvcudah264enc" => {
                set_if(&e, "preset", "p4");
                set_if(&e, "tune", "low-latency");
                set_if(&e, "rc-mode", "cbr");
                set_if(&e, "bitrate", &kbps);
                set_if(&e, "gop-size", &gop);
                set_if(&e, "bframes", "0");
                set_if(&e, "zerolatency", "true");
            }
            "vah264enc" | "vah264lpenc" => {
                set_if(&e, "rate-control", "cbr");
                set_if(&e, "bitrate", &kbps);
                set_if(&e, "key-int-max", &gop);
                set_if(&e, "b-frames", "0");
            }
            "vaapih264enc" => {
                set_if(&e, "rate-control", "cbr");
                set_if(&e, "bitrate", &kbps);
                set_if(&e, "keyframe-period", &gop);
                set_if(&e, "max-bframes", "0");
            }
            _ => {
                set_if(&e, "tune", "zerolatency");
                set_if(&e, "speed-preset", "veryfast");
                set_if(&e, "bitrate", &kbps);
                set_if(&e, "key-int-max", &gop);
                set_if(&e, "bframes", "0");
                set_if(&e, "threads", "0");
            }
        }
        let fmt = if name == "x264enc" { "I420" } else { "NV12" };
        return Ok((e, fmt, name.to_string()));
    }
    bail!(
        "no usable H.264 encoder for encoder = \"{}\". Install gst-plugins-bad (NVENC/VA) or gst-plugins-ugly (x264)",
        cfg.encoder
    )
}

fn make_aac_encoder() -> Option<gst::Element> {
    for name in ["fdkaacenc", "avenc_aac", "voaacenc", "faac"] {
        if let Ok(e) = make(name) {
            set_if(&e, "bitrate", "160000");
            return Some(e);
        }
    }
    None
}

fn make_appsink(ring: Arc<Mutex<Ring>>, video: bool) -> gst_app::AppSink {
    let sink = gst_app::AppSink::builder()
        .sync(false)
        .max_buffers(0)
        .build();
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let caps = sample.caps().map(|c| c.to_owned());
                if let Some(buf) = sample
                    .buffer_owned()
                    .and_then(|b| to_running_time(&sample, b))
                {
                    let mut r = ring.lock().unwrap();
                    if video {
                        r.push_video(caps, buf);
                    } else {
                        r.push_audio(caps, buf);
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    sink
}

/// Encoders put buffers in their own segment (x264enc/nvenc shift by 1000h
/// to avoid negative DTS), so raw PTS differ between audio and video.
/// Convert both to pipeline running time so they share one timeline.
fn to_running_time(sample: &gst::Sample, mut buf: gst::Buffer) -> Option<gst::Buffer> {
    let Some(seg) = sample
        .segment()
        .and_then(|s| s.downcast_ref::<gst::ClockTime>().cloned())
    else {
        return Some(buf);
    };
    let pts = buf.pts()?;
    let rt = seg.to_running_time(pts)?;
    let shift = |t: gst::ClockTime| -> Option<gst::ClockTime> {
        if rt >= pts {
            Some(t + (rt - pts))
        } else {
            t.checked_sub(pts - rt)
        }
    };
    let dts = buf.dts().and_then(shift);
    let m = buf.make_mut();
    m.set_pts(rt);
    m.set_dts(dts.unwrap_or(rt));
    Some(buf)
}

pub struct Built {
    pub pipeline: gst::Pipeline,
    pub encoder: String,
    pub has_audio: bool,
    /// true = zero-copy GPU capture (DMA-BUF), false = CPU copy path.
    pub gpu: bool,
}

/// Which GPU import path an encoder can use, if any.
fn gpu_path(enc_name: &str) -> Option<&'static str> {
    match enc_name {
        "nvh264enc" | "nvcudah264enc" if exists("glupload") && exists("glcolorconvert") => {
            Some("gl")
        }
        "vah264enc" | "vah264lpenc" if exists("vapostproc") => Some("va"),
        _ => None,
    }
}

pub fn build(
    cfg: &Config,
    src: VideoSource,
    ring: Arc<Mutex<Ring>>,
    want_gpu: bool,
    cap_fps: bool,
) -> Result<Built> {
    let pipeline = gst::Pipeline::with_name("rclip-capture");
    let is_test = matches!(src, VideoSource::Test);
    let (enc, fmt, enc_name) = make_encoder(cfg)?;
    let gpu = if want_gpu && !is_test {
        gpu_path(&enc_name)
    } else {
        None
    };

    // ---------- video ----------
    let vsrc = match src {
        VideoSource::Portal { fd, node_id } => {
            let e = make("pipewiresrc")?;
            e.set_property("fd", fd);
            e.set_property("path", node_id.to_string());
            set_if(&e, "do-timestamp", "true");
            if gpu.is_none() {
                set_if(&e, "always-copy", "true");
            }
            // Re-send the last frame when the screen is static.
            set_if(&e, "keepalive-time", "1000");
            e
        }
        VideoSource::Test => {
            let e = make("videotestsrc")?;
            e.set_property("is-live", true);
            // RCLIP_TEST_PATTERN=snow gives incompressible frames, so the
            // encoder runs at the configured bitrate (useful for memory tests).
            let pattern = std::env::var("RCLIP_TEST_PATTERN").unwrap_or_else(|_| "ball".into());
            e.set_property_from_str("pattern", &pattern);
            e
        }
    };

    // Ask the compositor to capture no faster than we encode. Without this,
    // xdg-desktop-portal-hyprland captures at up to 120 fps, and every
    // capture costs the compositor (and your game) GPU time.
    let mem = match gpu {
        Some(_) => "(memory:DMABuf)",
        None => "",
    };
    // Test source: screen-sized frames, so tests resemble real capture.
    let size = if is_test {
        ",width=1920,height=1080"
    } else {
        ""
    };
    let src_caps = if cap_fps {
        caps_filter(&format!(
            "video/x-raw{mem},max-framerate={}/1{size}",
            cfg.fps
        ))?
    } else {
        caps_filter(&format!("video/x-raw{mem}{size}"))?
    };

    let vq = make("queue")?;
    set_if(&vq, "leaky", "downstream");
    // Raw frames are big (8 MB at 1080p BGRx): keep very few queued.
    set_if(&vq, "max-size-buffers", "2");
    set_if(&vq, "max-size-time", "0");
    set_if(&vq, "max-size-bytes", "0");

    let rate = make("videorate")?;
    set_if(&rate, "skip-to-first", "true");
    let height = if cfg.max_height > 0 {
        format!(",height=[1,{}]", cfg.max_height)
    } else {
        String::new()
    };

    let mut chain = vec![vsrc, src_caps, vq];
    match gpu {
        Some("gl") => {
            // DMA-BUF → GL texture → NVENC. No CPU copy. Format is left to
            // negotiation: imported DMA-BUFs are often external-OES textures
            // that glcolorconvert can only turn into RGBA, which NVENC takes.
            chain.push(make("glupload")?);
            chain.push(make("glcolorconvert")?);
            if cfg.max_height > 0 {
                chain.push(make("glcolorscale")?);
            }
            chain.push(rate);
            chain.push(caps_filter(&format!(
                "video/x-raw(memory:GLMemory),framerate={}/1{height}",
                cfg.fps
            ))?);
        }
        Some(_) => {
            // DMA-BUF → VA surface (convert/scale on the GPU) → VA encoder.
            chain.push(make("vapostproc")?);
            chain.push(rate);
            chain.push(caps_filter(&format!(
                "video/x-raw(memory:VAMemory),format=NV12,framerate={}/1{height}",
                cfg.fps
            ))?);
        }
        None => {
            let scale = make("videoscale")?;
            let conv = make("videoconvert")?;
            set_if(&conv, "n-threads", "0");
            chain.push(rate);
            chain.push(scale);
            chain.push(caps_filter(&format!(
                "video/x-raw,framerate={}/1{height}",
                cfg.fps
            ))?);
            chain.push(conv);
            chain.push(caps_filter(&format!("video/x-raw,format={fmt}"))?);
        }
    }
    // Thread boundary before the encoder. The default limits (200 buffers,
    // 10 MB, 1 s) would let several raw frames pile up when the encoder lags.
    let eq = make("queue")?;
    set_if(&eq, "max-size-buffers", "2");
    set_if(&eq, "max-size-time", "0");
    set_if(&eq, "max-size-bytes", "0");
    chain.push(eq);
    chain.push(enc);
    chain.push(make("h264parse")?);
    chain.push(caps_filter("video/x-h264,stream-format=avc,alignment=au")?);
    chain.push(make_appsink(ring.clone(), true).upcast());
    pipeline.add_many(&chain)?;
    gst::Element::link_many(&chain).context("linking video chain")?;

    // ---------- audio ----------
    let mut audio_inputs: Vec<gst::Element> = Vec::new();
    let mut has_audio = false;

    let aenc = make_aac_encoder();
    if aenc.is_none() && (cfg.system_audio || cfg.microphone) {
        eprintln!("rclip: no AAC encoder (install gst-libav). Recording without audio.");
    }

    if let Some(aenc) = aenc {
        if is_test {
            let e = make("audiotestsrc")?;
            e.set_property("is-live", true);
            e.set_property_from_str("wave", "ticks");
            audio_inputs.push(e);
        } else {
            if cfg.system_audio {
                if exists("pulsesrc") {
                    let e = make("pulsesrc")?;
                    e.set_property("device", "@DEFAULT_MONITOR@");
                    set_if(&e, "client-name", "rclip (desktop audio)");
                    audio_inputs.push(e);
                } else {
                    eprintln!("rclip: pulsesrc missing (gst-plugins-good). No desktop audio.");
                }
            }
            if cfg.microphone && exists("pulsesrc") {
                let e = make("pulsesrc")?;
                if !cfg.mic_device.is_empty() {
                    e.set_property("device", cfg.mic_device.as_str());
                }
                set_if(&e, "client-name", "rclip (microphone)");
                audio_inputs.push(e);
            }
        }

        if !audio_inputs.is_empty() {
            let mix_out: gst::Element;
            if audio_inputs.len() == 1 {
                let src = audio_inputs.remove(0);
                let q = make("queue")?;
                pipeline.add_many([&src, &q])?;
                src.link(&q)?;
                mix_out = q;
            } else {
                let mixer = make("audiomixer")?;
                pipeline.add(&mixer)?;
                for src in audio_inputs.drain(..) {
                    let q = make("queue")?;
                    let c = make("audioconvert")?;
                    let r = make("audioresample")?;
                    let f = caps_filter("audio/x-raw,rate=48000,channels=2")?;
                    pipeline.add_many([&src, &q, &c, &r, &f])?;
                    gst::Element::link_many([&src, &q, &c, &r, &f, &mixer])?;
                }
                mix_out = mixer;
            }
            let c = make("audioconvert")?;
            let r = make("audioresample")?;
            let f = caps_filter("audio/x-raw,rate=48000,channels=2")?;
            let p = make("aacparse")?;
            let asink = make_appsink(ring.clone(), false);
            let tail = [c, r, f, aenc, p, asink.upcast()];
            pipeline.add_many(&tail)?;
            mix_out.link(&tail[0])?;
            gst::Element::link_many(&tail).context("linking audio chain")?;
            has_audio = true;
        }
    }

    Ok(Built {
        pipeline,
        encoder: enc_name,
        has_audio,
        gpu: gpu.is_some(),
    })
}
