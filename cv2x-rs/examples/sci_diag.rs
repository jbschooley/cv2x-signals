//! Per-capture SCI diagnosis: one CSV line per capture with the SCI fields, the PSSCH transport-block
//! size and whether it decoded (and to what), for finding why large messages (MAP) fail.
//!   cargo run --release --example sci_diag -- <raw.bin> > diag.csv

use cv2x::{l2, phy, Parser};

fn main() {
    let path = std::env::args().nth(1).expect("usage: sci_diag <raw.bin>");
    let mut t = phy::Tables::new();
    println!("i,seq,fs,samples,foff,sci,nid,prb,start,len,mcs,retx,tbs_bits,ok,msg,res,gap");
    for (i, r) in Parser::new().feed(&std::fs::read(path).unwrap()).into_iter().enumerate() {
        let head = format!("{i},{},{},{},{}", r.seq, r.sample_rate, r.iq.len(), r.foff_hz);
        let Some(mut s) = phy::receive_sci(&r.iq, r.sample_rate, r.foff_hz, &mut t) else {
            println!("{head},0,,,,,,,,,,,");
            continue;
        };
        let f = phy::sci_fields(&s.sci);
        let (start, len) = phy::riv_decode(f[2]).unwrap_or((99, 0));
        let a = phy::pssch_plan(&mut s, &mut t).map(|p| p.0.a).unwrap_or(0);
        let tb = phy::decode_pssch(&mut s, &mut t);
        let msg = match &tb {
            None => String::new(),
            Some(tb) => match l2::decode(tb, 2026) {
                Ok(ms) => ms.iter().map(|m| match m {
                    l2::Message::Map(x) => format!("MAP {}", x.id),
                    l2::Message::Spat(x) => format!("SPAT {}", x.id),
                }).collect::<Vec<_>>().join(" "),
                Err(e) => format!("STOP {}", e.0),
            },
        };
        println!("{head},1,{:04x},{},{start},{len},{},{},{a},{},{msg},{},{}", s.n_id_x, s.prb, f[4], f[5], tb.is_some() as u8, f[1], f[3]);
    }
}
