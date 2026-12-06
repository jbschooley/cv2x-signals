//! Parity with the verified Python/Java decoders on their shared fixtures (real captures).

use std::fs;

use cv2x::{l2, Decoder, Parser};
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

/// A real UDOT SPaT whose WSMP header carries extension fields (option bit set) still decodes.
#[test]
fn spat_with_wsmp_extension_fields() {
    let got = l2::decode(&hex(fs::read_to_string(format!("{FIX}wsmp_ext_spat.hex")).unwrap().trim()), 2026).unwrap();
    let g: Value = serde_json::from_str(&got[0].to_json()).unwrap();
    assert_eq!(g["spat"]["id"], 6515); // W Center St & Garden Park
}
