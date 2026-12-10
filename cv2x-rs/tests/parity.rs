//! Parity with the verified Python/Java decoders on their shared fixtures (real captures).

use std::fs;

use cv2x::{l2, phy, Decoder, Parser};
use serde_json::Value;

const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../v2x-capture-android/app/src/test/resources/");

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// Real captures (UDOT RSUs and the MK6) decode to the same transport blocks as the Python.
#[test]
fn phy_matches_python_on_fixture_captures() {
    let recs = Parser::new().feed(&fs::read(format!("{FIX}phy_records.bin")).unwrap());
    let exp: Vec<Vec<String>> = fs::read_to_string(format!("{FIX}phy_expected.csv")).unwrap()
        .lines().map(|l| l.split(',').map(String::from).collect()).collect();
    assert_eq!(recs.len(), exp.len());
    let mut d = Decoder::new();
    let (mut want, mut same, mut extra) = (0, 0, 0);
    for (r, e) in recs.iter().zip(&exp) {
        assert_eq!(r.seq.to_string(), e[0]);
        let got = d.decode_tb(&r.iq, r.sample_rate, r.foff_hz, r.gapfree);
        if e[2] == "-" {
            // the Python lacks the off-centre per-symbol phase fix (phy.rs prepare), so it misses some of those
            assert!(got.is_none() || r.foff_hz != 0, "seq {} decoded but the Python didn't", r.seq);
            extra += got.is_some() as usize;
        } else {
            want += 1;
            if got.as_deref() == Some(&hex(&e[2])[..]) { same += 1; } else { eprintln!("seq {}: differs", r.seq); }
        }
    }
    eprintln!("phy parity: {same}/{want} expected TBs identical, {extra} more off-centre");
    assert_eq!(same, want);
}

fn same_map(e: &Value, g: &Value) {
    assert_eq!(e["id"], g["id"]);
    assert_eq!(e["name"], g["name"]);
    for k in ["lat", "lon"] { assert!((e[k].as_f64().unwrap() - g[k].as_f64().unwrap()).abs() < 1e-9, "{k}"); }
    assert_eq!(e["laneWidthCm"], g["laneWidthCm"]);
    let (el, gl) = (e["lanes"].as_array().unwrap(), g["lanes"].as_array().unwrap());
    assert_eq!(el.len(), gl.len(), "lane count");
    for (a, b) in el.iter().zip(gl) {
        for k in ["id", "ingress", "egress", "groups", "conn"] { assert_eq!(a[k], b[k], "lane {} {k}", a["id"]); }
        assert_eq!(a["approach"].as_i64().unwrap_or(0), b["approach"].as_i64().unwrap_or(0));
        let (ap, bp) = (a["points"].as_array().unwrap(), b["points"].as_array().unwrap());
        assert_eq!(ap.len(), bp.len());
        for (p, q) in ap.iter().zip(bp) {
            for j in 0..2 { assert!((p[j].as_f64().unwrap() - q[j].as_f64().unwrap()).abs() < 2e-7); }
        }
    }
}

/// Every L2/J2735 case the Python chain produced decodes to the same app-format messages.
#[test]
fn l2_matches_python_chain() {
    let (mut maps, mut spats) = (0, 0);
    for line in fs::read_to_string(format!("{FIX}l2_cases.jsonl")).unwrap().lines() {
        let c: Value = serde_json::from_str(line).unwrap();
        let exp = c["expect"].as_array().unwrap();
        let got = match l2::decode(&hex(c["tb"].as_str().unwrap()), 2026) {
            Ok(g) => g,
            Err(e) => { assert!(exp.is_empty(), "{} stopped: {e:?}", c["msg"]); continue; }
        };
        assert_eq!(exp.len(), got.len(), "{}", c["msg"]);
        for (e, g) in exp.iter().zip(&got) {
            let g: Value = serde_json::from_str(&g.to_json()).unwrap();
            if let Some(es) = e.get("spat") {
                spats += 1;
                for k in ["t", "id", "now", "groups"] { assert_eq!(es[k], g["spat"][k], "{k}"); }
            } else {
                maps += 1;
                same_map(&e["map"], &g["map"]);
            }
        }
    }
    eprintln!("l2 parity: {maps} MAP intersections, {spats} SPaT identical");
    assert!(maps >= 16 && spats >= 40);
}

/// A real UDOT SPaT whose WSMP header carries extension fields still decodes.
#[test]
fn wsmp_extension_fields() {
    let tb = hex(fs::read_to_string(format!("{FIX}wsmp_ext_spat.hex")).unwrap().trim());
    let got = l2::decode(&tb, 2026).unwrap();
    assert!(matches!(&got[0], l2::Message::Spat(s) if s.id == 6515));
}

/// Real UDOT SPaT whose WSMP header carries extension fields (option bit set) still decodes.
#[test]
fn spat_with_wsmp_extension_fields() {
    let got = l2::decode(&hex(fs::read_to_string(format!("{FIX}wsmp_ext_spat.hex")).unwrap().trim()), 2026).unwrap();
    let g: Value = serde_json::from_str(&got[0].to_json()).unwrap();
    assert_eq!(g["spat"]["id"], 6515); // W Center St & Garden Park
}

fn nibble_to_cs16(raw: &[u8], scale: i16) -> Vec<u8> {
    let s4 = |v: u8| if v > 7 { v as i16 - 16 } else { v as i16 };
    let mut out = Vec::with_capacity(raw.len() * 4);
    for &b in raw {
        let i = s4(b >> 4) * scale;
        let q = s4(b & 15) * scale;
        out.extend_from_slice(&i.to_le_bytes());
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

/// Direct `cs16` input decodes every fixture transport block identically to the 4-bit nibble path.
#[test]
fn phy_cs16_matches_nibble() {
    let recs = Parser::new().feed(&fs::read(format!("{FIX}phy_records.bin")).unwrap());
    let exp: Vec<Vec<String>> = fs::read_to_string(format!("{FIX}phy_expected.csv")).unwrap()
        .lines().map(|l| l.split(',').map(String::from).collect()).collect();
    let mut tables = phy::Tables::new();
    let (mut checked, mut matched) = (0, 0);
    for (r, e) in recs.iter().zip(&exp) {
        if e[2] == "-" {
            continue;
        }
        checked += 1;
        let cs16 = nibble_to_cs16(&r.iq, 256);
        let got = phy::receive_sci_cs16(&cs16, r.sample_rate, r.foff_hz, &mut tables)
            .and_then(|mut s| phy::decode_pssch(&mut s, &mut tables));
        if got.as_deref() == Some(&hex(&e[2])[..]) {
            matched += 1;
        }
    }
    assert_eq!(matched, checked);
}

fn upsample_and_shift(raw: &[u8], conj: bool, fs_in: u32, foff_hz: i32, fs_out: u32) -> Vec<(f64, f64)> {
    let x = phy::iq(raw, conj);
    let n = x.len() / 2;
    let m = (n as f64 * fs_out as f64 / fs_in as f64).floor() as usize;
    let step = fs_in as f64 / fs_out as f64;
    let hw = 16isize;
    let w = 2.0 * std::f64::consts::PI * foff_hz as f64 / fs_out as f64;
    let mut out = Vec::with_capacity(m);
    for j in 0..m {
        let u = j as f64 * step;
        let k0 = u.floor() as isize;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for k in (k0 - hw + 1)..=(k0 + hw) {
            if k < 0 || k as usize >= n {
                continue;
            }
            let t = u - k as f64;
            let tap = if t.abs() < 1e-12 {
                1.0
            } else {
                let a = std::f64::consts::PI * t;
                (a.sin() / a)
                    * (0.42 + 0.5 * (a / hw as f64).cos() + 0.08 * (2.0 * a / hw as f64).cos())
            };
            let ku = k as usize;
            re += x[2 * ku] as f64 * tap;
            im += x[2 * ku + 1] as f64 * tap;
        }
        let (c, s) = ((w * j as f64).cos(), (w * j as f64).sin());
        out.push((re * c - im * s, re * s + im * c));
    }
    out
}

fn to_cs16_bytes(iq: &[(f64, f64)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 * iq.len());
    for &(re, im) in iq {
        let si = (re * 512.0).round().clamp(-32767.0, 32767.0) as i16;
        let sq = (im * 512.0).round().clamp(-32767.0, 32767.0) as i16;
        out.extend_from_slice(&si.to_le_bytes());
        out.extend_from_slice(&sq.to_le_bytes());
    }
    out
}

/// Superimposing two distinct off-air transmitters synchronized on separate sub-channels at 20 MS/s
/// lets `receive_all_scis_cs16` recover both transport blocks from a single 1 ms window.
#[test]
fn multi_sci_decodes_both_superimposed_subchannels() {
    let recs = Parser::new().feed(&fs::read(format!("{FIX}phy_records.bin")).unwrap());
    let mut tables = phy::Tables::new();
    let mut decoded = Vec::new();
    for r in recs {
        if r.sample_rate != 5_000_000 {
            continue;
        }
        if let Some(mut s) = phy::receive_sci(&r.iq, r.sample_rate, r.foff_hz, &mut tables) {
            if let Some(tb) = phy::decode_pssch(&mut s, &mut tables) {
                decoded.push((r, s.sf.conj, tb));
            }
        }
    }
    let (ra, ca, tba) = decoded[0].clone();
    let (rb, cb, tbb) = decoded
        .into_iter()
        .find(|(r, _, tb)| tb != &tba && (r.foff_hz - ra.foff_hz).abs() >= 6_000_000)
        .expect("second fixture record separated by >= 6 MHz");

    let a = upsample_and_shift(&ra.iq, ca, ra.sample_rate, ra.foff_hz, 20_000_000);
    let b = upsample_and_shift(&rb.iq, cb, rb.sample_rate, rb.foff_hz, 20_000_000);
    let sci_a = phy::receive_sci_cs16(&to_cs16_bytes(&a), 20_000_000, 0, &mut tables).expect("solo a");
    let sci_b = phy::receive_sci_cs16(&to_cs16_bytes(&b), 20_000_000, 0, &mut tables).expect("solo b");
    let shift = ((sci_b.t0 - sci_a.t0) as f64 * 20_000_000.0 / 30_720_000.0).round() as isize;

    let mut combined = Vec::with_capacity(4 * a.len());
    for k in 0..a.len() {
        let (br, bi) = usize::try_from(k as isize + shift)
            .ok()
            .and_then(|j| b.get(j))
            .copied()
            .unwrap_or((0.0, 0.0));
        let si = ((a[k].0 + 0.5 * br) * 512.0).round().clamp(-32767.0, 32767.0) as i16;
        let sq = ((a[k].1 + 0.5 * bi) * 512.0).round().clamp(-32767.0, 32767.0) as i16;
        combined.extend_from_slice(&si.to_le_bytes());
        combined.extend_from_slice(&sq.to_le_bytes());
    }

    let scis = phy::receive_all_scis_cs16(&combined, 20_000_000, 0, &mut tables);
    assert!(scis.len() >= 2, "expected >=2 SCIs, got {}", scis.len());
    let tbs: Vec<Vec<u8>> = scis
        .into_iter()
        .filter_map(|mut s| phy::decode_pssch(&mut s, &mut tables))
        .collect();
    assert!(tbs.contains(&tba), "missing first TB in multi-SCI output");
    assert!(tbs.contains(&tbb), "missing second TB in multi-SCI output");
}

/// Real MT7921 20 MS/s burst fixture decodes via `Decoder::decode_all_cs16_attempts` to SPAT 6436.
#[test]
fn mt7921_burst_fixture_decodes_spat_6436() {
    let cs16 = fs::read(format!("{FIX}mt7921_burst_20m.cs16")).unwrap();
    let mut d = Decoder::new();
    assert!(d.decode_all_cs16_attempts(&cs16[..252], 20_000_000, 0).is_empty());
    assert!(d.decode_all_cs16_attempts(&cs16[..258], 20_000_000, 0).is_empty());
    assert!(d.decode_all_cs16_attempts(&cs16, 500_000, 0).is_empty());
    let attempts = d.decode_all_cs16_attempts(&cs16, 20_000_000, 123_456);
    assert!(!attempts.is_empty(), "expected at least one decoded SCI attempt");
    let msgs: Vec<l2::Message> = attempts
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(|tb| l2::decode(&tb, 2026).ok())
        .flatten()
        .collect();
    assert!(
        msgs.iter().any(|m| matches!(m, l2::Message::Spat(s) if s.id == 6436)),
        "expected SPAT:6436, got {msgs:?}"
    );
}
