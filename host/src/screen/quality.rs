//! How a screen session's picture travels: the ICE path the helper reports, the encoding profile
//! that path and the link's estimated bandwidth get, and the numbers kept for `remote_screen_finished`.
//!
//! Measured with the Mac helper's encoder (`libwebrtc` + `VideoToolbox` H.264, scrolling text, 2026-12-03):
//! `VideoToolbox` sends about 250 kbps for a scrolling page whatever the target from 400 kbps up, and QP
//! rises with size (2096 px: 48–51, 1600: 41, 1280: 36), so the long-edge cap alone sharpens text and
//! shrinks keyframes. Below about 200 kbps the frame rate breaks down at size (100 kbps: 2096 px 9 fps,
//! 1600 px 24 fps, 1280 px 30 fps), hence the narrow step. `balanced` (fps fell to 3, size never changed)
//! and `maintainFramerate` (down to 400 px) did worse than keeping resolution, so the encoder always does.

use maneki_screen_protocol::{Encoding, Sample};
use serde_json::Value;
use std::net::IpAddr;

/// The network path of a session's selected ICE candidate pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    /// Both ends on private, link-local or loopback addresses, no relay.
    Lan,
    /// Over a Tailscale address (100.64.0.0/10, `fd7a:115c:a1e0::/48`).
    Tailscale,
    /// Direct over the internet (a public address on either side).
    Internet,
    /// Through a TURN server.
    Relay,
}

impl Path {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
            Self::Internet => "internet",
            Self::Relay => "relay",
        }
    }

    /// Classifies a pair from both candidates' types (`host`, `srflx`, `prflx`, `relay`) and addresses.
    /// A remote address that isn't an IP (an mDNS `.local` name) only resolves on the same link, and two
    /// global IPv6 addresses in one /64 are on one home network.
    pub fn of(local_type: &str, local: Option<&str>, remote_type: &str, remote: Option<&str>) -> Self {
        if local_type == "relay" || remote_type == "relay" {
            return Self::Relay;
        }
        let local = local.and_then(|a| a.parse::<IpAddr>().ok());
        let remote = remote.and_then(|a| a.parse::<IpAddr>().ok());
        if local.into_iter().chain(remote).any(crate::service::is_tailscale) {
            return Self::Tailscale;
        }
        let remote_private = match remote {
            Some(ip) => private(ip),
            None => remote_type == "host",
        };
        let same_v6_link = match (local, remote) {
            (Some(IpAddr::V6(l)), Some(IpAddr::V6(r))) => l.segments()[..4] == r.segments()[..4],
            _ => false,
        };
        if (local.is_some_and(private) && remote_private) || same_v6_link { Self::Lan } else { Self::Internet }
    }
}

fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// The encoding a session gets: full size on the LAN; elsewhere a lower bitrate, frame rate and size,
/// and a smaller size again while the link is narrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Lan,
    Remote,
    /// Remote, while the estimated bandwidth is below [`NARROW_BPS`].
    Narrow,
}

/// Below this estimate a remote session steps down to [`Profile::Narrow`] at once.
const NARROW_BPS: f64 = 300_000.0;
/// It steps back up after [`WIDE_SAMPLES`] reports in a row above this (each step costs a keyframe).
const WIDE_BPS: f64 = 600_000.0;
const WIDE_SAMPLES: u32 = 3;

impl Profile {
    /// What the helper is told to encode (`answer` and `tune`).
    pub fn encoding(self) -> Encoding {
        let (max_bitrate_bps, max_framerate, max_long_edge) = match self {
            Self::Lan => (16_000_000, 60, 0),
            Self::Remote => (4_000_000, 30, 1600),
            Self::Narrow => (4_000_000, 30, 1280),
        };
        Encoding { max_bitrate_bps, max_framerate, max_long_edge }
    }
}

/// Picks a session's profile from its reports.
#[derive(Debug)]
pub struct Tuner {
    profile: Profile,
    /// Reports in a row above [`WIDE_BPS`] while narrow.
    wide: u32,
    /// A `tune` failed already (each report asks again): later failures only go to `debug`.
    failed: bool,
}

impl Tuner {
    pub fn new(profile: Profile) -> Self {
        Self { profile, wide: 0, failed: false }
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// The helper didn't apply `tried`: back to `previous`, unless a later report has moved on already.
    /// Whether it's the session's first failed `tune`.
    pub fn revert(&mut self, tried: Profile, previous: Profile) -> bool {
        if self.profile == tried {
            self.profile = previous;
            self.wide = 0;
        }
        !std::mem::replace(&mut self.failed, true)
    }

    /// The profile to switch to after `sample` (whose pair is on `path`), when it differs from the current one.
    pub fn next(&mut self, sample: &Sample, path: Option<Path>) -> Option<Profile> {
        let remote = match path {
            Some(path) => path != Path::Lan,
            None => self.profile != Profile::Lan,
        };
        let bps = sample.available_bitrate;
        let next = match (remote, self.profile) {
            (false, _) => Profile::Lan,
            (true, Profile::Narrow) => {
                self.wide = if bps.is_some_and(|b| b > WIDE_BPS) { self.wide + 1 } else { 0 };
                if self.wide >= WIDE_SAMPLES { Profile::Remote } else { Profile::Narrow }
            }
            (true, _) if bps.is_some_and(|b| b < NARROW_BPS) => Profile::Narrow,
            (true, _) => Profile::Remote,
        };
        if next != Profile::Narrow {
            self.wide = 0;
        }
        (next != self.profile).then(|| {
            self.profile = next;
            next
        })
    }
}

/// The pair's path, once the helper knows the selected pair.
pub fn path_of(sample: &Sample) -> Option<Path> {
    Some(Path::of(
        sample.local_type.as_deref()?,
        sample.local_address.as_deref(),
        sample.remote_type.as_deref()?,
        sample.remote_address.as_deref(),
    ))
}

/// One `debug` line per report (every 5 s): production keeps only the session's end
/// ([`Summary`], `screen session ended`). The viewer's address stays out: its type and the path say enough.
pub fn log(session: &str, sample: &Sample, path: Option<Path>) {
    tracing::debug!(
        session,
        path = path.map(Path::as_str),
        local_type = sample.local_type.as_deref(),
        local_address = sample.local_address.as_deref(),
        protocol = sample.local_protocol.as_deref(),
        remote_type = sample.remote_type.as_deref(),
        rtt_ms = sample.rtt_ms,
        fraction_lost = sample.fraction_lost,
        packets_lost = sample.packets_lost,
        packets_sent = sample.packets_sent,
        available_kbps = sample.available_bitrate.map(|b| (b / 1000.0).round()),
        fps = sample.fps,
        width = sample.width,
        height = sample.height,
        limited_by = sample.quality_limitation.as_deref(),
        pli = sample.pli,
        keyframes = sample.keyframes,
        dtls = sample.tls_version.as_deref(),
        "screen stats"
    );
}

/// The helper's `stats` cadence.
const REPORT_SECS: u32 = 5;

/// Bounds the RTT samples kept for the median: hours of 5-second samples.
const MAX_RTTS: usize = 2048;

/// What a session's samples add up to, for `remote_screen_finished`.
#[derive(Debug, Default)]
pub struct Summary {
    pub path: Option<Path>,
    rtts: Vec<f64>,
    fps_sum: f64,
    fps_count: u32,
    /// The smallest and largest frames sent (width, height), by long edge.
    pub min_size: Option<(u32, u32)>,
    max_size: Option<(u32, u32)>,
    /// Reports that said what held the encoder back (macOS), and those where something did (bandwidth, CPU).
    reported_limits: u32,
    limited: u32,
    packets_lost: f64,
    packets_sent: f64,
}

impl Summary {
    pub fn add(&mut self, sample: &Sample, path: Option<Path>) {
        self.path = path.or(self.path);
        if let Some(rtt) = sample.rtt_ms
            && self.rtts.len() < MAX_RTTS
        {
            self.rtts.push(rtt);
        }
        if let Some(fps) = sample.fps {
            self.fps_sum += fps;
            self.fps_count += 1;
        }
        if let (Some(w), Some(h)) = (sample.width, sample.height)
            && w > 0
            && h > 0
        {
            let long = w.max(h);
            if self.min_size.is_none_or(|(mw, mh)| long < mw.max(mh)) {
                self.min_size = Some((w, h));
            }
            if self.max_size.is_none_or(|(mw, mh)| long > mw.max(mh)) {
                self.max_size = Some((w, h));
            }
        }
        if let Some(limit) = sample.quality_limitation.as_deref() {
            self.reported_limits += 1;
            self.limited += u32::from(limit != "none");
        }
        // Cumulative counters: the last sample has the session's totals.
        self.packets_lost = sample.packets_lost.unwrap_or(self.packets_lost);
        self.packets_sent = sample.packets_sent.unwrap_or(self.packets_sent);
    }

    pub fn median_rtt_ms(&self) -> Option<f64> {
        let mut rtts = self.rtts.clone();
        rtts.sort_by(f64::total_cmp);
        rtts.get(rtts.len() / 2).copied()
    }

    pub fn avg_fps(&self) -> Option<f64> {
        (self.fps_count > 0).then(|| self.fps_sum / f64::from(self.fps_count))
    }

    /// How long bandwidth or CPU held the picture back, in seconds (a report covers [`REPORT_SECS`]); none when
    /// the helper doesn't say (Linux).
    pub fn degraded_secs(&self) -> Option<u32> {
        (self.reported_limits > 0).then(|| self.limited * REPORT_SECS)
    }

    /// Packets the viewer reported lost, out of those sent (0–1).
    pub fn loss(&self) -> Option<f64> {
        (self.packets_sent > 0.0).then(|| self.packets_lost.max(0.0) / self.packets_sent)
    }

    /// What was measured, as `remote_screen_finished` and `screen session ended` carry it: the selected pair's
    /// path, median RTT, packet loss, average frame rate, the smallest and largest frames sent and how long
    /// bandwidth or CPU held the picture back.
    pub fn fields(&self) -> serde_json::Map<String, Value> {
        let mut p = serde_json::Map::new();
        let tenths = |x: f64| (x * 10.0).round() / 10.0;
        if let Some(path) = self.path {
            p.insert("path".into(), path.as_str().into());
        }
        if let Some(rtt) = self.median_rtt_ms() {
            p.insert("rtt_ms".into(), rtt.round().into());
        }
        if let Some(loss) = self.loss() {
            p.insert("loss_pct".into(), tenths(loss * 100.0).into());
        }
        if let Some(fps) = self.avg_fps() {
            p.insert("avg_fps".into(), tenths(fps).into());
        }
        if let Some((w, h)) = self.min_size {
            p.insert("min_width".into(), w.into());
            p.insert("min_height".into(), h.into());
        }
        if let Some((w, h)) = self.max_size {
            p.insert("max_width".into(), w.into());
            p.insert("max_height".into(), h.into());
        }
        if let Some(secs) = self.degraded_secs() {
            p.insert("degraded_secs".into(), secs.into());
        }
        p
    }
}
