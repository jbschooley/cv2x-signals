//! Transport block -> SPaT/MAP in the drive view's format.
//! L2: MAC (36.321) -> RLC UM 5-bit SN (36.322) -> PDCP SLRB non-IP (36.323) -> V2X family
//! (24.386) -> WSMP (1609.3) -> 1609.2 (signatures not verified) -> J2735 MessageFrame. SPAT and
//! MapData use a hand-written UPER reader for the ETSI DSRC (ISO 19091) types they reach; unknown
//! extensions and regional parts are skipped by their open-type lengths. Every read is bounds
//! checked: malformed input gives `Err(Stop)`, never a panic.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Parsing stopped: not a SPAT/MAP we can read, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop(pub String);

fn stop<T>(why: &str) -> Result<T, Stop> {
    Err(Stop(why.to_string()))
}

type R<T> = Result<T, Stop>;

fn at(b: &[u8], i: usize) -> R<u8> {
    b.get(i).copied().ok_or_else(|| Stop("ran past the end".into()))
}

/// SPaT for one intersection: `groups` = "group:state:minEnd:maxEnd|..." (the app's format).
#[derive(Debug, Clone, PartialEq)]
pub struct Spat {
    pub t: i64,
    pub id: u32,
    pub now: i64,
    pub groups: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub id: u32,
    pub ingress: bool,
    pub egress: bool,
    pub approach: Option<u32>,
    pub groups: Vec<u32>,
    /// (signal group, movements "SLRU")
    pub conn: Vec<(u32, String)>,
    pub points: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Intersection {
    pub id: u32,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub lane_width_cm: u32,
    pub lanes: Vec<Lane>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Spat(Spat),
    Map(Intersection),
}

// ── L2 ───────────────────────────────────────────────────────────────────────

/// Extract `(src, dst, Vec<(lcid, mac_sdu_slice)>)` for all non-padding SDUs in a MAC PDU.
pub fn mac_sdus(b: &[u8]) -> R<([u8; 3], [u8; 3], Vec<(u8, &[u8])>)> {
    if b.len() < 8 || b[0] >> 4 != 3 {
        return stop("mac version");
    }
    let src = [b[1], b[2], b[3]];
    let dst = [b[4], b[5], b[6]];
    let mut i = 7;
    let mut subs: Vec<(u8, Option<usize>)> = Vec::new();
    loop {
        let h = at(b, i)?;
        let (e, lcid) = ((h >> 5) & 1, h & 0x1f);
        i += 1;
        if e == 1 && lcid != 31 {
            let l0 = at(b, i)?;
            let ln = if l0 & 0x80 != 0 {
                i += 2;
                ((l0 as usize & 0x7f) << 8) | at(b, i - 1)? as usize
            } else {
                i += 1;
                l0 as usize
            };
            subs.push((lcid, Some(ln)));
        } else {
            subs.push((lcid, None));
        }
        if e == 0 {
            break;
        }
        if subs.len() > b.len() {
            return stop("mac: too many subheaders");
        }
    }
    let mut sdus = Vec::new();
    for (lcid, ln) in subs {
        if lcid == 31 {
            continue; // padding
        }
        let ln = ln.unwrap_or(b.len().saturating_sub(i));
        if i + ln > b.len() {
            return stop("mac sdu past end");
        }
        sdus.push((lcid, &b[i..i + ln]));
        i += ln;
    }
    if sdus.is_empty() {
        return stop("mac: no sdu");
    }
    Ok((src, dst, sdus))
}

/// Transport block -> J2735 MessageFrame bytes (first complete SDU only; see `RlcReassembler` for split messages).
pub fn unwrap(b: &[u8]) -> R<&[u8]> {
    let (_, _, sdus) = mac_sdus(b)?;
    let sdu = rlc_um5(sdus[0].1)?;
    unwrap_sdu(sdu)
}

/// Complete RLC SDU (PDCP SLRB header onward) -> J2735 MessageFrame bytes.
pub fn unwrap_sdu(sdu: &[u8]) -> R<&[u8]> {
    // PDCP SLRB, non-IP: 5-byte header with SDU type 3 in the top bits
    if at(sdu, 0)? >> 5 != 3 {
        return stop("pdcp: not non-IP");
    }
    let p = 5;
    if at(sdu, p)? != 1 {
        return stop("not IEEE 1609");
    }
    unwrap_wsmp(&sdu[p + 1..])
}

/// WSMP (IEEE 1609.3) payload -> J2735 MessageFrame bytes (shared by C-V2X and 802.11p DSRC).
pub fn unwrap_wsmp(wsmp: &[u8]) -> R<&[u8]> {
    let mut p = 0usize;
    let nh = at(wsmp, p)?;
    if nh & 7 != 3 {
        return stop("wsmp header");
    }
    p += 1;
    if nh & 8 != 0 {
        // WAVE extension fields (channel, data rate, tx power): count, then id + length + value each
        let count = at(wsmp, p)?;
        p += 1;
        for _ in 0..count {
            p += 2 + at(wsmp, p + 1)? as usize;
        }
    }
    if at(wsmp, p)? != 0 {
        return stop("wsmp TPID");
    }
    p += 1;
    let f0 = at(wsmp, p)?;
    let n = if f0 < 0x80 { 1 } else if f0 < 0xc0 { 2 } else if f0 < 0xe0 { 3 } else { 4 };
    // PSID as transmitted (p-encoded): SPAT 80 02, MAP e0 00 00 17 on UDOT RSUs; WSA etc. stop here
    let mut psid = 0u32;
    for k in 0..n {
        psid = (psid << 8) | at(wsmp, p + k)? as u32;
    }
    if psid != 0x8002 && psid != 0xe000_0017 {
        return Err(Stop(format!("psid {psid:x}")));
    }
    p += n;
    let l0 = at(wsmp, p)?;
    let ln = if l0 & 0x80 != 0 {
        p += 2;
        ((l0 as usize & 0x3f) << 8) | at(wsmp, p - 1)? as usize
    } else {
        p += 1;
        l0 as usize
    };
    if p + ln > wsmp.len() {
        return stop("wsmp length");
    }
    dot2(&wsmp[..p + ln], p, 0)
}

/// WSMP (IEEE 1609.3) payload -> J2735 SPAT/MapData messages paired with their raw J2735 UPER body bytes.
pub fn decode_wsmp_with_uper(wsmp: &[u8], year: i32) -> R<Vec<(Message, Vec<u8>)>> {
    let frame = unwrap_wsmp(wsmp)?;
    decode_message_frame_with_uper(frame, year)
}

/// WSMP (IEEE 1609.3) payload -> J2735 SPAT/MapData messages (used by 802.11p DSRC).
pub fn decode_wsmp(wsmp: &[u8], year: i32) -> R<Vec<Message>> {
    Ok(decode_wsmp_with_uper(wsmp, year)?.into_iter().map(|(m, _)| m).collect())
}

/// Parse an RLC UM PDU with 5-bit SN into `(fi, sn, elements)`.
pub fn rlc_um5_elements(pdu: &[u8]) -> R<(u8, u8, Vec<&[u8]>)> {
    let h = at(pdu, 0)?;
    let (fi, mut ext, sn) = (h >> 6, (h >> 5) & 1, h & 0x1f);
    let mut bit = 8usize;
    let mut lis: Vec<usize> = Vec::new();
    let get = |q: usize| at(pdu, q / 8).map(|v| (v >> (7 - q % 8)) & 1);
    while ext != 0 {
        ext = get(bit)?;
        let mut li = 0usize;
        for k in 1..12 {
            li = (li << 1) | get(bit + k)? as usize;
        }
        lis.push(li);
        bit += 12;
    }
    let mut p = bit.div_ceil(8);
    let used: usize = lis.iter().sum();
    let rest = pdu.len().checked_sub(p + used).ok_or_else(|| Stop("rlc: LIs past end".into()))?;
    lis.push(rest);
    let mut elems = Vec::with_capacity(lis.len());
    for n in lis {
        elems.push(&pdu[p..p + n]);
        p += n;
    }
    Ok((fi, sn, elems))
}

/// RLC UM PDU with 5-bit SN -> the first SDU that both starts and ends in it.
/// Header FI(2) E(1) SN(5), then while E=1 an E(1)+LI(11) per SDU but the last; FI bit 1 set =
/// the first element continues an earlier SDU, bit 0 set = the last one continues in a later PDU.
fn rlc_um5(pdu: &[u8]) -> R<&[u8]> {
    let (fi, _, elems) = rlc_um5_elements(pdu)?;
    let last = elems.len() - 1;
    for (k, elem) in elems.into_iter().enumerate() {
        let starts = k > 0 || fi & 2 == 0;
        let ends = k < last || fi & 1 == 0;
        if starts && ends && !elem.is_empty() {
            return Ok(elem);
        }
    }
    stop("rlc: no complete SDU (segment of a split message)")
}

fn dot2(b: &[u8], p: usize, depth: u8) -> R<&[u8]> {
    if at(b, p)? != 3 {
        return stop("1609.2 version");
    }
    match at(b, p + 1)? {
        0x80 => {
            let mut i = p + 2;
            let l0 = at(b, i)?;
            let ln = if l0 & 0x80 == 0 {
                i += 1;
                l0 as usize
            } else {
                let k = (l0 & 0x7f) as usize;
                if k > 4 {
                    return stop("1609.2 length");
                }
                let mut ln = 0usize;
                for j in 1..=k {
                    ln = (ln << 8) | at(b, i + j)? as usize;
                }
                i += 1 + k;
                ln
            };
            b.get(i..i.checked_add(ln).ok_or_else(|| Stop("1609.2 length".into()))?).ok_or_else(|| Stop("1609.2 length".into()))
        }
        0x81 if depth == 0 => {
            if at(b, p + 2)? != 0 || at(b, p + 3)? & 0x40 == 0 {
                return stop("1609.2 signed data");
            }
            dot2(b, p + 4, 1)
        }
        _ => stop("1609.2 content"),
    }
}

/// (messageId, byte slice of open-type UPER value) of a J2735 MessageFrame.
pub fn message_frame_slice(f: &[u8]) -> R<(u32, &[u8])> {
    let mut b = Bits { d: f, pos: 0, end: 8 * f.len() };
    if b.flag()? {
        return stop("MessageFrame extension");
    }
    let id = b.bits(15)? as u32;
    let ln = b.length()?;
    let start = b.pos;
    if start % 8 != 0 || start + 8 * ln > b.end {
        return stop("open type past end");
    }
    let byte_start = start / 8;
    Ok((id, &f[byte_start..byte_start + ln]))
}

fn decode_message_frame_with_uper(frame: &[u8], year: i32) -> R<Vec<(Message, Vec<u8>)>> {
    let (id, body) = message_frame_slice(frame)?;
    let mut b = Bits { d: body, pos: 0, end: 8 * body.len() };
    let mut out = Vec::new();
    match id {
        19 => spat(&mut b, year, &mut out)?,
        18 => map(&mut b, &mut out)?,
        _ => {}
    }
    Ok(out.into_iter().map(|m| (m, body.to_vec())).collect())
}

/// One complete RLC SDU -> J2735 SPAT/MapData messages paired with their raw J2735 UPER body bytes.
pub fn decode_sdu_with_uper(sdu: &[u8], year: i32) -> R<Vec<(Message, Vec<u8>)>> {
    let frame = unwrap_sdu(sdu)?;
    decode_message_frame_with_uper(frame, year)
}

/// One complete RLC SDU -> J2735 SPAT/MapData messages (empty for other J2735 message types).
pub fn decode_sdu(sdu: &[u8], year: i32) -> R<Vec<Message>> {
    Ok(decode_sdu_with_uper(sdu, year)?.into_iter().map(|(m, _)| m).collect())
}

/// One transport block -> messages (empty for other J2735 messages). `year`: the year moy counts from.
pub fn decode(tb: &[u8], year: i32) -> R<Vec<Message>> {
    let (_, _, sdus) = mac_sdus(tb)?;
    let mut out = Vec::new();
    let mut any_complete = false;
    let mut first_err = None;
    for (_, pdu) in sdus {
        let (fi, _, elems) = match rlc_um5_elements(pdu) {
            Ok(v) => v,
            Err(e) => {
                first_err.get_or_insert(e);
                continue;
            }
        };
        let last = elems.len() - 1;
        for (k, elem) in elems.into_iter().enumerate() {
            let starts = k > 0 || fi & 2 == 0;
            let ends = k < last || fi & 1 == 0;
            if starts && ends && !elem.is_empty() {
                match decode_sdu(elem, year) {
                    Ok(mut ms) => {
                        any_complete = true;
                        out.append(&mut ms);
                    }
                    Err(e) => {
                        first_err.get_or_insert(e);
                    }
                }
            }
        }
    }
    if any_complete {
        Ok(out)
    } else if let Some(e) = first_err {
        Err(e)
    } else {
        stop("rlc: no complete SDU (segment of a split message)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SegRole {
    Start,
    Middle,
    End,
}

type StreamKey = ([u8; 3], [u8; 3], u8);

enum ChainStatus {
    Completed(Vec<u8>),
    Duplicate,
    Incomplete,
}

#[derive(Default)]
struct SegStream {
    last_t_us: i64,
    segs: BTreeMap<(u8, SegRole), (i64, Vec<u8>)>,
    completed: Vec<(u8, i64)>,
}

/// Stateful per-stream RLC UM 5-bit sequence-number reassembler for multi-subframe PDCP SDUs
/// (such as large MapData frames split across consecutive transmissions).
#[derive(Default)]
pub struct RlcReassembler {
    streams: BTreeMap<StreamKey, SegStream>,
    pub reassembled: u64,
}

impl RlcReassembler {
    const SEG_TTL_US: i64 = 2_000_000;
    const CHAIN_GAP_US: i64 = 1_000_000;
    const DUP_TTL_US: i64 = 200_000;
    const MAX_STREAMS: usize = 64;
    const MAX_CHAIN_STEPS: usize = 16;
    const MAX_SDU_BYTES: usize = 8192;

    fn dt(later: i64, earlier: i64) -> i64 {
        later.wrapping_sub(earlier) as u32 as i32 as i64
    }

    fn insert_and_assemble(
        stream: &mut SegStream,
        sn: u8,
        role: SegRole,
        bytes: Vec<u8>,
        t_us: i64,
    ) -> ChainStatus {
        stream.last_t_us = t_us;
        stream
            .segs
            .retain(|_, (st, _)| Self::dt(t_us, *st).abs() <= Self::SEG_TTL_US);
        stream
            .completed
            .retain(|&(_, ct)| Self::dt(t_us, ct).abs() <= Self::DUP_TTL_US);
        stream.segs.insert((sn & 31, role), (t_us, bytes));

        let starts: Vec<u8> = stream
            .segs
            .keys()
            .filter_map(|&(ssn, r)| (r == SegRole::Start).then_some(ssn))
            .collect();
        for start_sn in starts {
            let Some(&(t0, _)) = stream.segs.get(&(start_sn, SegRole::Start)) else {
                continue;
            };
            let mut prev_t = t0;
            let mut keys = Vec::new();
            keys.push((start_sn, SegRole::Start));
            let mut end_found = false;
            for step in 1..=Self::MAX_CHAIN_STEPS {
                let cur_sn = (start_sn + step as u8) & 31;
                if let Some(&(te, _)) = stream.segs.get(&(cur_sn, SegRole::End)) {
                    if Self::dt(te, prev_t).abs() <= Self::CHAIN_GAP_US {
                        keys.push((cur_sn, SegRole::End));
                        end_found = true;
                        break;
                    }
                }
                if let Some(&(tm, _)) = stream.segs.get(&(cur_sn, SegRole::Middle)) {
                    if Self::dt(tm, prev_t).abs() <= Self::CHAIN_GAP_US {
                        keys.push((cur_sn, SegRole::Middle));
                        prev_t = tm;
                        continue;
                    }
                }
                break;
            }
            if !end_found {
                continue;
            }
            let total: usize = keys
                .iter()
                .filter_map(|k| stream.segs.get(k).map(|v| v.1.len()))
                .sum();
            let dup = stream
                .completed
                .iter()
                .any(|&(csn, ct)| csn == start_sn && Self::dt(t0, ct).abs() <= Self::DUP_TTL_US);
            let mut out = Vec::with_capacity(if dup || total > Self::MAX_SDU_BYTES { 0 } else { total });
            for k in &keys {
                if let Some((_, seg)) = stream.segs.remove(k) {
                    if !dup && total <= Self::MAX_SDU_BYTES {
                        out.extend_from_slice(&seg);
                    }
                }
            }
            if dup {
                return ChainStatus::Duplicate;
            }
            if total > Self::MAX_SDU_BYTES {
                return ChainStatus::Incomplete;
            }
            if stream.completed.len() >= 16 {
                stream.completed.remove(0);
            }
            stream.completed.push((start_sn, t0));
            return ChainStatus::Completed(out);
        }
        ChainStatus::Incomplete
    }

    /// Feed a decoded transport block at capture clock `t_us` (microseconds), decoding any complete
    /// SDUs immediately and buffering/reassembling split RLC UM segments per `(src, dst, lcid)`.
    pub fn feed(&mut self, tb: &[u8], t_us: i64, year: i32) -> R<Vec<Message>> {
        Ok(self.feed_with_uper(tb, t_us, year)?.into_iter().map(|(m, _)| m).collect())
    }

    /// Like [`Self::feed`], also returning the verbatim J2735 `SPAT`/`MapData` UPER body bytes
    /// (stripped of the outer US `MessageFrame` wrapper, ready to wrap into ETSI SPATEM/MAPEM).
    pub fn feed_with_uper(&mut self, tb: &[u8], t_us: i64, year: i32) -> R<Vec<(Message, Vec<u8>)>> {
        let (src, dst, sdus) = mac_sdus(tb)?;
        let mut out = Vec::new();
        let mut any_ok = false;
        let mut buffered = false;
        let mut dup_seg = false;
        let mut first_err = None;

        for (lcid, pdu) in sdus {
            let (fi, sn, elems) = match rlc_um5_elements(pdu) {
                Ok(v) => v,
                Err(e) => {
                    first_err.get_or_insert(e);
                    continue;
                }
            };
            let last = elems.len() - 1;
            for (k, elem) in elems.into_iter().enumerate() {
                if elem.is_empty() {
                    continue;
                }
                let starts = k > 0 || fi & 2 == 0;
                let ends = k < last || fi & 1 == 0;
                if starts && ends {
                    match decode_sdu_with_uper(elem, year) {
                        Ok(mut ms) => {
                            any_ok = true;
                            out.append(&mut ms);
                        }
                        Err(e) => {
                            first_err.get_or_insert(e);
                        }
                    }
                } else {
                    let role = match (starts, ends) {
                        (true, false) => SegRole::Start,
                        (false, true) => SegRole::End,
                        _ => SegRole::Middle,
                    };
                    if !self.streams.contains_key(&(src, dst, lcid)) && self.streams.len() >= Self::MAX_STREAMS {
                        if let Some(evict) = self
                            .streams
                            .iter()
                            .max_by_key(|(_, s)| Self::dt(t_us, s.last_t_us))
                            .map(|(&k, _)| k)
                        {
                            self.streams.remove(&evict);
                        }
                    }
                    let stream = self.streams.entry((src, dst, lcid)).or_default();
                    match Self::insert_and_assemble(stream, sn, role, elem.to_vec(), t_us) {
                        ChainStatus::Completed(assembled) => {
                            self.reassembled += 1;
                            match decode_sdu_with_uper(&assembled, year) {
                                Ok(mut ms) => {
                                    any_ok = true;
                                    out.append(&mut ms);
                                }
                                Err(e) => {
                                    first_err.get_or_insert(e);
                                }
                            }
                        }
                        ChainStatus::Duplicate => dup_seg = true,
                        ChainStatus::Incomplete => buffered = true,
                    }
                }
            }
        }
        if any_ok {
            Ok(out)
        } else if let Some(e) = first_err {
            Err(e)
        } else if dup_seg {
            stop("rlc: duplicate segmented SDU")
        } else if buffered {
            stop("rlc: segment buffered")
        } else {
            stop("rlc: no complete SDU (segment of a split message)")
        }
    }
}

// ── UPER reader ──────────────────────────────────────────────────────────────

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    end: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> R<u8> {
        if self.pos >= self.end {
            return stop("uper: ran past the end");
        }
        let v = (at(self.d, self.pos >> 3)? >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        Ok(v)
    }

    fn bits(&mut self, n: u32) -> R<u64> {
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | self.bit()? as u64;
        }
        Ok(v)
    }

    fn flag(&mut self) -> R<bool> {
        Ok(self.bit()? == 1)
    }

    fn opts<const N: usize>(&mut self) -> R<[bool; N]> {
        let mut o = [false; N];
        for v in &mut o {
            *v = self.flag()?;
        }
        Ok(o)
    }

    /// Constrained whole number lo..=hi.
    fn cons(&mut self, lo: i64, hi: i64) -> R<i64> {
        let range = (hi - lo + 1) as u64;
        let n = 64 - (range - 1).leading_zeros();
        Ok(lo + self.bits(n)? as i64)
    }

    fn count(&mut self, lo: i64, hi: i64) -> R<usize> {
        Ok(self.cons(lo, hi)? as usize)
    }

    fn skip(&mut self, nbits: usize) -> R<()> {
        self.pos = self.pos.checked_add(nbits).filter(|&p| p <= self.end).ok_or_else(|| Stop("uper: skip past the end".into()))?;
        Ok(())
    }

    /// Normally small non-negative whole number (extension indices).
    fn small(&mut self) -> R<u64> {
        if self.bit()? == 0 { self.bits(6) } else { stop("large extension index") }
    }

    /// Length determinant (unfragmented).
    fn length(&mut self) -> R<usize> {
        if self.bit()? == 0 {
            Ok(self.bits(7)? as usize)
        } else if self.bit()? == 0 {
            Ok(self.bits(14)? as usize)
        } else {
            stop("fragmented open type")
        }
    }

    fn skip_open(&mut self) -> R<()> {
        let ln = self.length()?;
        self.skip(8 * ln)
    }

    /// Extension additions of a SEQUENCE whose extension bit was set: skip them all.
    fn skip_additions(&mut self) -> R<()> {
        let n = self.small()? as usize + 1;
        let mut present = [false; 64];
        for p in present.iter_mut().take(n) {
            *p = self.flag()?;
        }
        for &p in present.iter().take(n) {
            if p {
                self.skip_open()?;
            }
        }
        Ok(())
    }

    /// Extensible ENUMERATED with n_root root values: the index (extension values come after).
    fn enum_ext(&mut self, n_root: i64) -> R<i64> {
        if self.flag()? { Ok(n_root + self.small()? as i64) } else { self.cons(0, n_root - 1) }
    }

    fn ia5(&mut self, lo: i64, hi: i64) -> R<String> {
        let n = self.count(lo, hi)?;
        let mut s = String::with_capacity(n);
        for _ in 0..n {
            s.push(self.bits(7)? as u8 as char);
        }
        Ok(s)
    }

    fn regional_list(&mut self) -> R<()> {
        let n = self.count(1, 4)?;
        for _ in 0..n {
            self.bits(8)?;
            self.skip_open()?;
        }
        Ok(())
    }

    fn regional(&mut self) -> R<()> {
        self.bits(8)?;
        self.skip_open()
    }

    fn intersection_id(&mut self) -> R<u32> {
        if self.flag()? {
            self.bits(16)?; // road regulator
        }
        Ok(self.bits(16)? as u32)
    }
}

// ── SPAT ─────────────────────────────────────────────────────────────────────

const STATES: &[u8] = b"UDFRPgGyYf"; // MovementPhaseState 0..9

fn spat(b: &mut Bits, year: i32, out: &mut Vec<Message>) -> R<()> {
    let ext = b.flag()?;
    let o = b.opts::<3>()?; // timeStamp, name, regional
    let root_moy = if o[0] { Some(b.cons(0, 527040)?) } else { None };
    if o[1] { b.ia5(1, 63)?; }
    for _ in 0..b.count(1, 32)? {
        intersection_state(b, year, root_moy, out)?;
    }
    if o[2] { b.regional_list()?; }
    if ext { b.skip_additions()?; }
    Ok(())
}

/// Days from 1970-01-01 to `y`-01-01 (proleptic Gregorian).
fn days_to_year(y: i32) -> i64 {
    let y = y as i64 - 1;
    let leaps = |y: i64| y / 4 - y / 100 + y / 400;
    365 * (y - 1969) + leaps(y) - leaps(1969)
}

fn intersection_state(b: &mut Bits, year: i32, root_moy: Option<i64>, out: &mut Vec<Message>) -> R<()> {
    let ext = b.flag()?;
    let o = b.opts::<6>()?; // name, moy, timeStamp, enabledLanes, maneuverAssistList, regional
    if o[0] { b.ia5(1, 63)?; }
    let id = b.intersection_id()?;
    b.bits(7)?; // revision
    b.bits(16)?; // status
    let moy = if o[1] { Some(b.cons(0, 527040)?) } else { None };
    let ms = if o[2] { Some(b.bits(16)? as i64) } else { None };
    if o[3] { let k = b.count(1, 16)?; b.skip(8 * k)?; }
    let mut groups = String::new();
    for _ in 0..b.count(1, 255)? {
        let mext = b.flag()?;
        let mo = b.opts::<3>()?; // movementName, maneuverAssistList, regional
        if mo[0] { b.ia5(1, 63)?; }
        let group = b.bits(8)?;
        let ne = b.count(1, 16)?;
        for e in 0..ne {
            let eext = b.flag()?;
            let eo = b.opts::<3>()?; // timing, speeds, regional
            let state = b.bits(4)? as usize;
            let (mut min, mut max) = (None, None);
            if eo[0] {
                let to = b.opts::<5>()?; // startTime, maxEndTime, likelyTime, confidence, nextTime
                if to[0] { b.bits(16)?; }
                min = Some(b.cons(0, 36001)?);
                if to[1] { max = Some(b.cons(0, 36001)?); }
                if to[2] { b.bits(16)?; }
                if to[3] { b.bits(4)?; }
                if to[4] { b.bits(16)?; }
            }
            if eo[1] { advisory_speeds(b)?; }
            if eo[2] { b.regional_list()?; }
            if eext { b.skip_additions()?; }
            if e == 0 {
                // the drive view uses the current event only, like to_app.py
                if !groups.is_empty() {
                    groups.push('|');
                }
                let st = STATES.get(state).copied().unwrap_or(b'U') as char;
                let num = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
                groups.push_str(&format!("{group}:{st}:{}:{}", num(min), num(max)));
            }
        }
        if mo[1] { maneuver_assist(b)?; }
        if mo[2] { b.regional_list()?; }
        if mext { b.skip_additions()?; }
    }
    if o[4] { maneuver_assist(b)?; }
    if o[5] { b.regional_list()?; }
    if ext { b.skip_additions()?; }
    let (Some(moy), Some(ms)) = (moy.or(root_moy), ms) else { return Ok(()) }; // no time base: can't place the timers
    let t = days_to_year(year) * 86_400_000 + moy * 60_000 + ms;
    out.push(Message::Spat(Spat { t, id, now: ((moy % 60) * 60_000 + ms) / 100, groups }));
    Ok(())
}

fn advisory_speeds(b: &mut Bits) -> R<()> {
    for _ in 0..b.count(1, 16)? {
        let ext = b.flag()?;
        let o = b.opts::<5>()?; // speed, confidence, distance, class, regional
        b.enum_ext(4)?;
        if o[0] { b.cons(0, 500)?; }
        if o[1] { b.bits(3)?; }
        if o[2] { b.cons(0, 10000)?; }
        if o[3] { b.bits(8)?; }
        if o[4] { b.regional_list()?; }
        if ext { b.skip_additions()?; }
    }
    Ok(())
}

fn maneuver_assist(b: &mut Bits) -> R<()> {
    for _ in 0..b.count(1, 16)? {
        let ext = b.flag()?;
        let o = b.opts::<5>()?; // queueLength, availableStorageLength, waitOnStop, pedBicycleDetect, regional
        b.bits(8)?;
        if o[0] { b.cons(0, 10000)?; }
        if o[1] { b.cons(0, 10000)?; }
        if o[2] { b.bit()?; }
        if o[3] { b.bit()?; }
        if o[4] { b.regional_list()?; }
        if ext { b.skip_additions()?; }
    }
    Ok(())
}

// ── MapData ──────────────────────────────────────────────────────────────────

fn map(b: &mut Bits, out: &mut Vec<Message>) -> R<()> {
    let _ext = b.flag()?;
    // timeStamp, layerType, layerID, intersections, roadSegments, dataParameters, restrictionList, regional
    let o = b.opts::<8>()?;
    if o[0] { b.cons(0, 527040)?; }
    b.bits(7)?; // msgIssueRevision
    if o[1] { b.enum_ext(8)?; }
    if o[2] { b.cons(0, 100)?; }
    if o[3] {
        for _ in 0..b.count(1, 32)? {
            out.push(Message::Map(intersection(b)?));
        }
    }
    // shortcut: road segments / data parameters / restriction classes are not read; MAPs that carry
    // them come after the intersections, which are already decoded by then
    Ok(())
}

const XY_BITS: [u32; 6] = [10, 11, 12, 13, 14, 16];

fn intersection(b: &mut Bits) -> R<Intersection> {
    let ext = b.flag()?;
    let o = b.opts::<5>()?; // name, laneWidth, speedLimits, preemptPriorityData, regional
    let name = if o[0] { Some(b.ia5(1, 63)?) } else { None };
    let id = b.intersection_id()?;
    b.bits(7)?; // revision
    let pext = b.flag()?;
    let po = b.opts::<2>()?; // elevation, regional
    let lat0 = b.cons(-900_000_000, 900_000_001)? as f64 / 1e7;
    let lon0 = b.cons(-1_800_000_000, 1_800_000_001)? as f64 / 1e7;
    if po[0] { b.cons(-4096, 61439)?; }
    if po[1] { b.regional_list()?; }
    if pext { b.skip_additions()?; }
    let lane_width_cm = if o[1] { b.cons(0, 32767)? as u32 } else { 366 };
    if o[2] { speed_limits(b)?; }
    let mut lanes = Vec::new();
    let mut computed = Vec::new();
    for _ in 0..b.count(1, 255)? {
        match generic_lane(b, lat0, lon0)? {
            Some((l, None)) => lanes.push(l),
            Some((l, Some(c))) => computed.push((l, c)),
            None => {}
        }
    }
    // computed lanes: the reference lane's nodes shifted (and rotated) as a whole
    for (mut l, c) in computed {
        let Some(r) = lanes.iter().find(|r| r.id == c.reference) else { continue };
        l.points = shifted(&r.points, lat0, lon0, &c);
        lanes.push(l);
    }
    if o[3] {
        for _ in 0..b.count(1, 32)? {
            let zext = b.flag()?;
            b.regional()?;
            if zext { b.skip_additions()?; }
        }
    }
    if o[4] { b.regional_list()?; }
    if ext { b.skip_additions()?; }
    Ok(Intersection { id, name: name.unwrap_or_else(|| id.to_string()), lat: lat0, lon: lon0, lane_width_cm, lanes })
}

fn speed_limits(b: &mut Bits) -> R<()> {
    for _ in 0..b.count(1, 9)? {
        b.enum_ext(13)?;
        b.cons(0, 8191)?;
    }
    Ok(())
}

/// A lane given as another lane's nodes scaled by (sx, sy), moved by (dx, dy) cm and rotated by rot (0.0125 degree units).
struct Computed {
    reference: u32,
    dx_cm: i64,
    dy_cm: i64,
    rot: Option<u32>,
    sx: f64,
    sy: f64,
}

/// `pts` moved as computed-lane `c` says: scaled, rotated about the reference lane's first node, then offset. shortcut:
/// scale before rotation and rotation taken as clockwise (J2735 wording not checked; no received MAP uses them yet).
fn shifted(pts: &[(f64, f64)], lat0: f64, lon0: f64, c: &Computed) -> Vec<(f64, f64)> {
    let k = 111_320.0 * libm::cos(lat0.to_radians());
    let Some(&(la0, lo0)) = pts.first() else { return Vec::new() };
    let (s, co) = c.rot.map(|r| libm::sincos(-(r as f64 * 0.0125).to_radians())).unwrap_or((0.0, 1.0));
    pts.iter().map(|&(la, lo)| {
        let (x, y) = ((lo - lo0) * k * c.sx, (la - la0) * 111_320.0 * c.sy); // metres from the first node
        let (xr, yr) = (x * co - y * s, x * s + y * co);
        let (x, y) = ((lo0 - lon0) * k + xr + c.dx_cm as f64 / 100.0, (la0 - lat0) * 111_320.0 + yr + c.dy_cm as f64 / 100.0);
        (lat0 + y / 111_320.0, lon0 + x / k)
    }).collect()
}

/// One vehicle lane in the app's format, with its computed-lane recipe if its nodes come from another lane; None if
/// it isn't a vehicle lane.
fn generic_lane(b: &mut Bits, lat0: f64, lon0: f64) -> R<Option<(Lane, Option<Computed>)>> {
    let ext = b.flag()?;
    // name, ingressApproach, egressApproach, maneuvers, connectsTo, overlays, regional
    let o = b.opts::<7>()?;
    let lane_id = b.bits(8)? as u32;
    if o[0] { b.ia5(1, 63)?; }
    let ingress_ap = if o[1] { b.bits(4)? as u32 } else { 0 };
    let egress_ap = if o[2] { b.bits(4)? as u32 } else { 0 };
    let a_regional = b.flag()?;
    let dir_use = b.bits(2)?;
    b.bits(10)?; // sharedWith
    let lane_type = if b.flag()? {
        b.small()?;
        b.skip_open()?;
        None
    } else {
        let lt = b.bits(3)?;
        if lt == 0 {
            // vehicle: BIT STRING (SIZE (8, ...))
            if b.flag()? {
                return stop("extended vehicle lane attributes");
            }
            b.bits(8)?;
        } else {
            b.bits(16)?;
        }
        Some(lt)
    };
    if a_regional { b.regional()?; }
    if o[3] { b.bits(12)?; } // maneuvers
    let mut pts = Vec::new();
    let mut xy_nodes = false;
    let mut comp = None;
    if b.flag()? {
        b.small()?;
        b.skip_open()?;
    } else if b.bit()? == 0 {
        xy_nodes = true;
        let (mut x, mut y) = (0i64, 0i64);
        for _ in 0..b.count(2, 63)? {
            let next = b.flag()?;
            let attrs = b.flag()?;
            let kind = b.bits(3)? as usize;
            if kind < 6 {
                let w = XY_BITS[kind];
                let lo = -(1i64 << (w - 1));
                x += lo + b.bits(w)? as i64;
                y += lo + b.bits(w)? as i64;
                pts.push(offset(lat0, lon0, x, y));
            } else if kind == 6 {
                // node-LatLon (Node-LLmD-64b: lon, then lat, 1e-7 degrees): an absolute point. Later XY nodes are
                // offsets from it. UDOT 6301's westbound through lanes use one after their first XY node.
                let lon = (b.bits(32)? as i64 - 1_799_999_999) as f64 / 1e7;
                let lat = (b.bits(31)? as i64 - 900_000_000) as f64 / 1e7;
                x = libm::round((lon - lon0) * 111_320.0 * libm::cos(lat0.to_radians()) * 100.0) as i64;
                y = libm::round((lat - lat0) * 111_320.0 * 100.0) as i64;
                pts.push(offset(lat0, lon0, x, y));
            } else {
                b.regional()?;
            }
            if attrs { node_attributes(b)?; }
            if next { b.skip_additions()?; }
        }
    } else {
        comp = Some(computed_lane(b)?);
    }
    let mut conn = Vec::new();
    let mut groups: Vec<u32> = Vec::new();
    if o[4] {
        for _ in 0..b.count(1, 16)? {
            let co = b.opts::<4>()?; // remoteIntersection, signalGroup, userClass, connectionID
            let man = b.flag()?;
            b.bits(8)?; // connecting lane
            let mv = if man { b.bits(12)? } else { 0 };
            if co[0] { b.intersection_id()?; }
            let group = if co[1] { Some(b.bits(8)? as u32) } else { None };
            if co[2] { b.bits(8)?; }
            if co[3] { b.bits(8)?; }
            if let Some(g) = group {
                let m: String = (0..4).filter(|k| (mv >> (11 - k)) & 1 != 0).map(|k| b"SLRU"[k] as char).collect();
                conn.push((g, m));
                if !groups.contains(&g) {
                    groups.push(g);
                }
            }
        }
    }
    groups.sort_unstable();
    if o[5] { let k = b.count(1, 5)?; b.skip(8 * k)?; } // overlays
    if o[6] { b.regional_list()?; }
    if ext { b.skip_additions()?; }
    if lane_type != Some(0) || !(xy_nodes || comp.is_some()) {
        return Ok(None); // the drive view only draws vehicle lanes
    }
    let approach = if ingress_ap != 0 { Some(ingress_ap) } else if egress_ap != 0 { Some(egress_ap) } else { None };
    Ok(Some((Lane { id: lane_id, ingress: dir_use & 2 != 0, egress: dir_use & 1 != 0, approach, groups, conn, points: pts }, comp)))
}

fn node_attributes(b: &mut Bits) -> R<()> {
    let ext = b.flag()?;
    let o = b.opts::<7>()?; // localNode, disabled, enabled, data, dWidth, dElevation, regional
    if o[0] { for _ in 0..b.count(1, 8)? { b.enum_ext(12)?; } }
    if o[1] { for _ in 0..b.count(1, 8)? { b.enum_ext(38)?; } }
    if o[2] { for _ in 0..b.count(1, 8)? { b.enum_ext(38)?; } }
    if o[3] {
        for _ in 0..b.count(1, 8)? {
            if b.flag()? {
                b.small()?;
                b.skip_open()?;
                continue;
            }
            match b.bits(3)? {
                0 => { b.cons(-150, 150)?; }                // pathEndPointAngle
                1..=3 => { b.bits(8)?; }                     // crown angles
                4 => { b.cons(-180, 180)?; }                // laneAngle
                5 => speed_limits(b)?,
                _ => b.regional_list()?,
            }
        }
    }
    if o[4] { b.bits(10)?; }
    if o[5] { b.bits(10)?; }
    if o[6] { b.regional_list()?; }
    if ext { b.skip_additions()?; }
    Ok(())
}

/// ComputedLane: referenceLaneId, offsetXaxis, offsetYaxis (small -2047..2047 or large -32767..32767 cm), rotateXY.
/// scaleXaxis/scaleYaxis are read and ignored (shortcut: unscaled, upgrade if a MAP uses them).
fn computed_lane(b: &mut Bits) -> R<Computed> {
    let ext = b.flag()?;
    let o = b.opts::<4>()?; // rotateXY, scaleXaxis, scaleYaxis, regional
    let reference = b.bits(8)? as u32;
    let mut off = [0i64; 2];
    for v in off.iter_mut() {
        *v = if b.bit()? == 0 { b.bits(12)? as i64 - 2047 } else { b.bits(16)? as i64 - 32767 };
    }
    let rot = if o[0] { Some(b.cons(0, 28800)? as u32) } else { None };
    // Scale-B12: 12-bit signed, 0 = 1:1, each step 0.05%
    let scale = |v: u64| 1.0 + (v as i64 - 2048) as f64 / 2000.0;
    let sx = if o[1] { scale(b.bits(12)?) } else { 1.0 };
    let sy = if o[2] { scale(b.bits(12)?) } else { 1.0 };
    if ext { b.skip_additions()?; }
    Ok(Computed { reference, dx_cm: off[0], dy_cm: off[1], rot, sx, sy })
}

/// Node offsets are east (x) / north (y) in centimetres from the reference point.
fn offset(lat0: f64, lon0: f64, x_cm: i64, y_cm: i64) -> (f64, f64) {
    let lat = lat0 + (y_cm as f64 / 100.0) / 111_320.0;
    let lon = lon0 + (x_cm as f64 / 100.0) / (111_320.0 * libm::cos(lat0.to_radians()));
    let r = |v: f64| libm::floor(v * 1e7 + 0.5) / 1e7; // Math.round
    (r(lat), r(lon))
}

// ── app JSON ─────────────────────────────────────────────────────────────────

fn json_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

impl Message {
    /// The app's JSON line: `{"spat":{t,id,now,groups}}` or `{"map":{id,name,lat,lon,laneWidthCm,lanes}}`.
    pub fn to_json(&self) -> String {
        let mut s = String::new();
        match self {
            Message::Spat(p) => {
                s.push_str(&format!("{{\"spat\":{{\"t\":{},\"id\":{},\"now\":{},\"groups\":", p.t, p.id, p.now));
                json_str(&p.groups, &mut s);
                s.push_str("}}");
            }
            Message::Map(m) => {
                s.push_str(&format!("{{\"map\":{{\"id\":{},\"name\":", m.id));
                json_str(&m.name, &mut s);
                s.push_str(&format!(",\"lat\":{},\"lon\":{},\"laneWidthCm\":{},\"lanes\":[", m.lat, m.lon, m.lane_width_cm));
                for (i, l) in m.lanes.iter().enumerate() {
                    if i > 0 { s.push(','); }
                    let ap = l.approach.map(|a| a.to_string()).unwrap_or_else(|| "null".into());
                    let groups: Vec<String> = l.groups.iter().map(|g| g.to_string()).collect();
                    s.push_str(&format!("{{\"id\":{},\"ingress\":{},\"egress\":{},\"approach\":{},\"groups\":[{}],\"conn\":[", l.id, l.ingress, l.egress, ap, groups.join(",")));
                    for (j, (g, mv)) in l.conn.iter().enumerate() {
                        if j > 0 { s.push(','); }
                        s.push_str(&format!("[{g},"));
                        json_str(mv, &mut s);
                        s.push(']');
                    }
                    s.push_str("],\"points\":[");
                    for (j, (la, lo)) in l.points.iter().enumerate() {
                        if j > 0 { s.push(','); }
                        s.push_str(&format!("[{la},{lo}]"));
                    }
                    s.push_str("]}");
                }
                s.push_str("]}}");
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_days() {
        assert_eq!(days_to_year(1970), 0);
        assert_eq!(days_to_year(2026), 20454); // 2026-01-01
    }
}

#[cfg(test)]
mod computed_lane_tests {
    use super::*;

    #[test]
    fn shifted_moves_and_rotates_the_reference_lane() {
        let (lat0, lon0): (f64, f64) = (40.62, -111.79);
        let k = 111_320.0 * libm::cos(lat0.to_radians());
        // reference lane: from the reference point 10 m north
        let reference = [(lat0, lon0), (lat0 + 10.0 / 111_320.0, lon0)];
        let east = shifted(&reference, lat0, lon0, &Computed { reference: 1, dx_cm: 366, dy_cm: 0, rot: None, sx: 1.0, sy: 1.0 });
        for (p, q) in east.iter().zip(&reference) {
            assert!(((p.1 - q.1) * k - 3.66).abs() < 1e-6 && (p.0 - q.0).abs() < 1e-12);
        }
        // 90 degrees (7200 x 0.0125) clockwise: north becomes east
        let turned = shifted(&reference, lat0, lon0, &Computed { reference: 1, dx_cm: 0, dy_cm: 0, rot: Some(7200), sx: 1.0, sy: 1.0 });
        assert!(((turned[1].1 - lon0) * k - 10.0).abs() < 1e-6 && ((turned[1].0 - lat0) * 111_320.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod vector_tests {
    use super::*;

    /// Vectors generated with asn1tools + the repo's asn1/DSRC.asn (uper), for paths the UDOT corpus
    /// never exercises. Each is a J2735 value (SPAT/MapData), not a whole transport block.
    #[test]
    fn root_moy_spat_without_intersection_time_base() {
        // SPAT: root timeStamp, intersection with no moy/timeStamp (the SoCal case)
        let b = hex("4077380000c22800000000010050");
        let mut bits = Bits { d: &b, pos: 0, end: 8 * b.len() };
        let mut out = Vec::new();
        spat(&mut bits, 2026, &mut out).unwrap();
        // the intersection has no time base of its own and the root timeStamp is not a MinuteOfTheYear
        // (30520 s), so there is nothing to place the timers against: no message, but no stop either
        assert!(out.is_empty(), "no time base: nothing to place");
    }

    #[test]
    fn computed_lane_scale_is_read() {
        // MapData: vehicle lane 1, then lane 2 computed from it with scaleXaxis 1000, scaleYaxis 2000
        let b = hex("08000001e960026d60058145901dc008000b000000000802000402f40001200000098052da7ffbe8fd00");
        let mut bits = Bits { d: &b, pos: 0, end: 8 * b.len() };
        let mut out = Vec::new();
        map(&mut bits, &mut out).unwrap();
        assert_eq!(out.len(), 1);
        let Message::Map(i) = &out[0] else { panic!() };
        assert_eq!(i.lanes.len(), 2, "both vehicle lanes must survive");
        // lane 2 is lane 1 shifted 366 cm east: its first node is not the reference point
        let (la, lo) = i.lanes[1].points[0];
        assert!((lo - i.lon - 3.66 / (111_320.0 * i.lat.to_radians().cos())).abs() < 1e-9, "lane 2 is offset east");
        assert!((la - i.lat).abs() < 1e-9, "no north offset");
    }

    #[test]
    fn crosswalk_lane_before_vehicle_lanes_does_not_derail() {
        // MapData: crosswalk lane 1, vehicle lane 2, computed lane 3
        let b = hex("08000001e960026d60058145901dc010000a00040000001004000803f400026000000001004000805e800034000001300a5b4fff7d1fa0");
        let mut bits = Bits { d: &b, pos: 0, end: 8 * b.len() };
        let mut out = Vec::new();
        map(&mut bits, &mut out).unwrap();
        assert_eq!(out.len(), 1);
        let Message::Map(i) = &out[0] else { panic!() };
        assert_eq!(i.lanes.len(), 1, "the crosswalk is skipped, the vehicle lane is not");
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}

#[cfg(test)]
mod rlc_reassembly_tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    fn wrap_map_sdu(map_payload: &[u8]) -> Vec<u8> {
        assert!(map_payload.len() < 120);
        let mut frame = alloc::vec![0x00, 0x12, map_payload.len() as u8];
        frame.extend_from_slice(map_payload);
        let mut dot2 = alloc::vec![0x03, 0x80, frame.len() as u8];
        dot2.extend_from_slice(&frame);
        let mut sdu = alloc::vec![0x60, 0x00, 0x00, 0x00, 0x00, 0x01, 0x03, 0x00, 0xe0, 0x00, 0x00, 0x17, dot2.len() as u8];
        sdu.extend_from_slice(&dot2);
        sdu
    }

    fn make_mac_tb(src: [u8; 3], fi: u8, sn: u8, elems: &[&[u8]]) -> Vec<u8> {
        let mut out = alloc::vec![0x30, src[0], src[1], src[2], 0xaa, 0xaa, 0xaa, 0x03];
        let ext = u8::from(elems.len() > 1);
        out.push(((fi & 3) << 6) | (ext << 5) | (sn & 31));
        if elems.len() == 2 {
            let li = elems[0].len();
            assert!(li < 2048);
            out.push((li >> 4) as u8);
            out.push(((li & 0x0f) << 4) as u8);
        } else {
            assert_eq!(elems.len(), 1);
        }
        for e in elems {
            out.extend_from_slice(e);
        }
        out
    }

    #[test]
    fn reassembles_split_sdu_across_sn_wrap_and_dedups_retransmissions() {
        let map_payload = hex("08000001e960026d60058145901dc008000b000000000802000402f40001200000098052da7ffbe8fd00");
        let sdu = wrap_map_sdu(&map_payload);
        let (p0, rest) = sdu.split_at(20);
        let (p1, p2) = rest.split_at(20);
        let tb0 = make_mac_tb([0xeb, 0x53, 0xc3], 0b01, 30, &[p0]);
        let tb1 = make_mac_tb([0xeb, 0x53, 0xc3], 0b11, 31, &[p1]);
        let tb2 = make_mac_tb([0xeb, 0x53, 0xc3], 0b10, 0, &[p2]);

        let mut reasm = RlcReassembler::default();
        // Out-of-order segment delivery: 30, 0, then 31 completes the chain across 31->0 wrap
        assert!(reasm.feed(&tb0, 1_000_000, 2026).is_err());
        assert!(reasm.feed(&tb2, 1_020_000, 2026).is_err());
        let msgs = reasm.feed(&tb1, 1_010_000, 2026).expect("third segment should complete SDU");
        assert_eq!(msgs.len(), 1);
        assert!(matches!(&msgs[0], Message::Map(i) if i.lanes.len() == 2));
        assert_eq!(reasm.reassembled, 1);

        // Retransmissions of the same split segments (even in full 30,31,0 sequence) must not emit again
        assert!(reasm.feed(&tb0, 1_005_000, 2026).is_err());
        assert!(reasm.feed(&tb1, 1_015_000, 2026).is_err());
        assert!(reasm.feed(&tb2, 1_025_000, 2026).is_err());
        assert_eq!(reasm.reassembled, 1);
    }

    #[test]
    fn decodes_multi_sdu_rlc_pdu_via_11bit_length_indicator() {
        let map1 = wrap_map_sdu(&hex("08000001e960026d60058145901dc008000b000000000802000402f40001200000098052da7ffbe8fd00"));
        let map2 = wrap_map_sdu(&hex("08000001e960026d60058145901dc010000a00040000001004000803f400026000000001004000805e800034000001300a5b4fff7d1fa0"));
        let tb = make_mac_tb([0x11, 0x22, 0x33], 0b00, 7, &[&map1, &map2]);

        let direct = decode(&tb, 2026).expect("stateless decode handles multi-SDU");
        assert_eq!(direct.len(), 2);

        let mut reasm = RlcReassembler::default();
        let fed = reasm.feed(&tb, 5_000_000, 2026).expect("reassembler handles multi-SDU");
        assert_eq!(fed.len(), 2);
    }
}
