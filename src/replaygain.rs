//! ReplayGain 2.0: each song's loudness measured with ffmpeg's EBU R128
//! filter, the album's from its songs. Written as tags; the audio isn't changed.

use std::path::Path;

use crate::tools;

/// ReplayGain 2.0's reference loudness: a gain brings a song to it.
const REFERENCE: f64 = -18.0;

/// A song's or an album's loudness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    /// Integrated loudness, in LUFS.
    pub lufs: f64,
    /// Sample peak, linear (1.0 is full scale; lossy audio can exceed it).
    pub peak: f64,
}

impl Loudness {
    /// From the tags: "-6.52 dB" and "1.244515".
    pub fn from_tags(gain: &str, peak: &str) -> Option<Loudness> {
        let gain: f64 = gain.trim().trim_end_matches("dB").trim().parse().ok()?;
        let peak: f64 = peak.trim().parse().ok()?;
        (gain.is_finite() && peak.is_finite()).then_some(Loudness { lufs: REFERENCE - gain, peak })
    }

    /// The gain and peak tags.
    pub fn tags(self) -> (String, String) {
        (format!("{:.2} dB", REFERENCE - self.lufs), format!("{:.6}", self.peak))
    }
}

/// Measures a file with ffmpeg (`bin`: its folder); about a second for a long song.
pub fn measure(bin: &Path, file: &Path) -> Result<Loudness, String> {
    let out = tools::command(bin.join(tools::ffmpeg_name()))
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(file)
        .args(["-map", "0:a:0", "-af", "ebur128=peak=sample:framelog=quiet", "-f", "null", "-"])
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse(&stderr).ok_or_else(|| {
        let last = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no output");
        format!("loudness not measured: {last}")
    })
}

/// The summary ebur128 prints at the end: "I: -12.1 LUFS", "Peak: 0.9 dBFS".
fn parse(stderr: &str) -> Option<Loudness> {
    let value = |prefix: &str, unit: &str| {
        let line = stderr.lines().rev().map(str::trim).find(|l| l.starts_with(prefix) && l.ends_with(unit))?;
        line[prefix.len()..line.len() - unit.len()].trim().parse::<f64>().ok()
    };
    let lufs = value("I:", "LUFS")?;
    let peak = value("Peak:", "dBFS")?;
    // Silence: -70 LUFS, a peak of -inf dBFS (0).
    Some(Loudness { lufs: lufs.max(-70.0), peak: 10f64.powf(peak / 20.0) })
}

/// An album's loudness from its songs' and their lengths: the energy mean
/// (close to measuring the whole album, without decoding it again), and
/// the highest peak.
pub fn album(songs: &[(Loudness, f64)]) -> Option<Loudness> {
    let total: f64 = songs.iter().map(|(_, secs)| secs.max(0.0)).sum();
    let weight = |secs: f64| if total > 0.0 { secs.max(0.0) / total } else { 1.0 / songs.len() as f64 };
    let energy: f64 = songs.iter().map(|(l, secs)| weight(*secs) * 10f64.powf(l.lufs / 10.0)).sum();
    let peak = songs.iter().map(|(l, _)| l.peak).fold(None, |max: Option<f64>, p| Some(max.map_or(p, |m| m.max(p))))?;
    Some(Loudness { lufs: (10.0 * energy.log10()).max(-70.0), peak })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMMARY: &str = "[Parsed_ebur128_0 @ 0000] Summary:

  Integrated loudness:
    I:         -12.1 LUFS
    Threshold: -22.3 LUFS

  Loudness range:
    LRA:         3.2 LU
    Threshold: -32.3 LUFS
    LRA low:   -13.5 LUFS
    LRA high:  -10.3 LUFS

  Sample peak:
    Peak:        0.9 dBFS
[out#0/null @ 0000] video:0KiB audio:47440KiB subtitle:0KiB other streams:0KiB
size=N/A time=00:04:35.38 bitrate=N/A speed= 967x";

    #[test]
    fn parses_the_summary() {
        let l = parse(SUMMARY).unwrap();
        assert_eq!(l.lufs, -12.1);
        assert!((l.peak - 1.109175).abs() < 1e-6, "{}", l.peak);
        assert_eq!(l.tags(), ("-5.90 dB".into(), "1.109175".into()));
        let silent = SUMMARY.replace("-12.1 LUFS", "-70.0 LUFS").replace("0.9 dBFS", "-inf dBFS");
        assert_eq!(parse(&silent), Some(Loudness { lufs: -70.0, peak: 0.0 }));
        assert_eq!(parse("Error opening input"), None);
    }

    #[test]
    fn tags_round_trip() {
        let l = Loudness::from_tags("-5.90 dB", "1.109175").unwrap();
        assert!((l.lufs + 12.1).abs() < 1e-9);
        assert_eq!(l.tags(), ("-5.90 dB".into(), "1.109175".into()));
        assert_eq!(Loudness::from_tags("+2.5 dB", "0.5").unwrap().lufs, -20.5);
        assert_eq!(Loudness::from_tags("loud", "1"), None);
    }

    #[test]
    fn album_loudness() {
        let song = |lufs, peak| Loudness { lufs, peak };
        // Equal songs: the album is as loud.
        let same = album(&[(song(-10.0, 0.5), 100.0), (song(-10.0, 0.9), 200.0)]).unwrap();
        assert!((same.lufs + 10.0).abs() < 1e-9 && same.peak == 0.9);
        // A long quiet song and a short loud one: weighted by length, in energy.
        let mixed = album(&[(song(-20.0, 0.3), 300.0), (song(-10.0, 1.1), 100.0)]).unwrap();
        assert!((mixed.lufs + 14.88).abs() < 0.01, "{}", mixed.lufs);
        assert_eq!(album(&[]), None);
    }
}
