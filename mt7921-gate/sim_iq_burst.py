#!/usr/bin/env python3
"""Instruction-level NDS32 ELF simulator and end-to-end decoder check for iq_stream.S."""

import csv
from pathlib import Path
import re
import struct
import subprocess
import tempfile
import numpy as np

TOOLCHAIN = Path("/Users/jacob/Projects/v2x/toolchain/nds32le-elf/bin")
BIRRIA_DIR = Path("/Users/jacob/Projects/v2x/mt7921-gate/birriasdr")
DRIVE_COMPACT = Path("/Users/jacob/Projects/v2x/cv2x-rs/target/release/examples/drive_compact")
SWEEP_DIR = Path("/Users/jacob/Projects/v2x/esp32-capture/captures/paired-lna5-sweep-20261210T014923Z.jwztz1o4")

REG_MAP = {f"$r{i}": i for i in range(32)}
REG_MAP.update({"$fp": 28, "$gp": 29, "$lp": 30, "$sp": 31, "$ta": 15})

OP_ADD = 1
OP_ADDI = 2
OP_SUB = 3
OP_MUL = 4
OP_ANDI = 5
OP_OR = 6
OP_ORI = 7
OP_XOR = 8
OP_SLL = 9
OP_SLLI = 10
OP_SRL = 11
OP_SRLI = 12
OP_SRAI = 13
OP_SETHI = 14
OP_MOVI = 15
OP_SLT = 16
OP_SLTI = 17
OP_BCLR = 18
OP_BITCI = 19
OP_ZEH33 = 20
OP_LWI = 21
OP_LW_BI = 22
OP_SWI = 23
OP_SWI_BI = 24
OP_BEQ = 25
OP_BEQZ = 26
OP_BNEZ = 27
OP_J = 28
OP_JAL = 29
OP_JR = 30
OP_JRAL5 = 31
OP_MFSR = 32
OP_DSB = 33
OP_SRA = 34
OP_SLTS = 35
OP_SLTSI = 36
OP_BGEZ = 37
OP_BLTZ = 38
OP_BGTZ = 39
OP_BLEZ = 40
OP_SUBRI = 41
OP_LWI_BI = 42
OP_LMW_BI = 43
OP_SMW_BI = 44


def parse_reg(tok: str) -> int:
    tok = tok.strip().rstrip(",")
    if tok not in REG_MAP:
        raise ValueError(f"Unknown register {tok!r}")
    return REG_MAP[tok]


def parse_imm(tok: str) -> int:
    return int(tok.strip().lstrip("#"), 0)


def parse_mem_off(tok: str) -> tuple[int, int]:
    inner = tok.strip()[1:-1]
    if "+" in inner:
        base, off = inner.split("+", 1)
        return parse_reg(base), parse_imm(off)
    return parse_reg(inner), 0


def parse_disassembly(dis_text: str):
    """Parse objdump -d output into an indexed instruction table and symbol map."""
    insns = {}
    symbols = {}
    addrs = []
    for line in dis_text.splitlines():
        ms = re.match(r"^([0-9a-f]+)\s+<([^>]+)>:$", line.strip())
        if ms:
            symbols[ms.group(2)] = int(ms.group(1), 16)
            continue
        mi = re.match(r"^\s*([0-9a-f]+):\s+((?:[0-9a-f]{2}\s)+)\s*(.+)$", line)
        if not mi:
            continue
        addr = int(mi.group(1), 16)
        nbytes = len(mi.group(2).split())
        asm = mi.group(3).strip()
        parts = re.split(r"[\t\s]+", asm, maxsplit=1)
        opname = parts[0]
        rest = parts[1].strip() if len(parts) > 1 else ""
        # Split on comma outside [...]
        args = [a.strip() for a in re.split(r",(?![^\[]*\])", rest)] if rest else []

        if opname == "add":
            op = (OP_ADD, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "addi":
            op = (OP_ADDI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "add45":
            rt = parse_reg(args[0])
            op = (OP_ADD, rt, rt, parse_reg(args[1]))
        elif opname == "addi45":
            rt = parse_reg(args[0])
            op = (OP_ADDI, rt, rt, parse_imm(args[1]))
        elif opname == "sub":
            op = (OP_SUB, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "mul":
            op = (OP_MUL, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "andi":
            op = (OP_ANDI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]) & 0xFFFFFFFF)
        elif opname == "or":
            op = (OP_OR, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "ori":
            op = (OP_ORI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]) & 0xFFFFFFFF)
        elif opname == "xor":
            op = (OP_XOR, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "sll":
            op = (OP_SLL, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "slli":
            op = (OP_SLLI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "srl":
            op = (OP_SRL, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "srli":
            op = (OP_SRLI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "srai":
            op = (OP_SRAI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "sra":
            op = (OP_SRA, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "sethi":
            op = (OP_SETHI, parse_reg(args[0]), (parse_imm(args[1]) << 12) & 0xFFFFFFFF)
        elif opname == "movi":
            imm = parse_imm(args[1]) & 0xFFFFF
            if imm & 0x80000:
                imm -= 0x100000
            op = (OP_MOVI, parse_reg(args[0]), imm & 0xFFFFFFFF)
        elif opname == "slt":
            op = (OP_SLT, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "slti":
            op = (OP_SLTI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]) & 0xFFFFFFFF)
        elif opname == "slts":
            op = (OP_SLTS, parse_reg(args[0]), parse_reg(args[1]), parse_reg(args[2]))
        elif opname == "sltsi":
            op = (OP_SLTSI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "subri":
            op = (OP_SUBRI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "bclr":
            op = (OP_BCLR, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "bitci":
            op = (OP_BITCI, parse_reg(args[0]), parse_reg(args[1]), parse_imm(args[2]))
        elif opname == "zeh33":
            op = (OP_ZEH33, parse_reg(args[0]), parse_reg(args[1]))
        elif opname == "lwi":
            rt = parse_reg(args[0])
            ra, off = parse_mem_off(args[1])
            op = (OP_LWI, rt, ra, off)
        elif opname == "lwi.bi":
            rt = parse_reg(args[0])
            ra, off = parse_mem_off(args[1])
            assert off == 0
            inc = parse_imm(args[2])
            op = (OP_LWI_BI, rt, ra, inc)
        elif opname == "lw.bi":
            rt = parse_reg(args[0])
            ra, off = parse_mem_off(args[1])
            assert off == 0
            inc = args[2]
            if "<<" in inc:
                rn_tok, sh_tok = inc.split("<<", 1)
                rb = parse_reg(rn_tok)
                sh = parse_imm(sh_tok)
            else:
                rb = parse_reg(inc)
                sh = 0
            op = (OP_LW_BI, rt, ra, rb, sh)
        elif opname == "swi":
            rt = parse_reg(args[0])
            ra, off = parse_mem_off(args[1])
            op = (OP_SWI, rt, ra, off)
        elif opname == "swi.bi":
            rt = parse_reg(args[0])
            ra, off = parse_mem_off(args[1])
            assert off == 0
            inc = parse_imm(args[2])
            op = (OP_SWI_BI, rt, ra, inc)
        elif opname in ("lmw.bi", "lmw.bim", "smw.bi", "smw.bim"):
            rb = parse_reg(args[0])
            ra, off = parse_mem_off(args[1])
            assert off == 0
            re_reg = parse_reg(args[2])
            en4 = parse_imm(args[3].split("!")[0])
            assert en4 == 0, f"Unsupported en4={en4} in {asm}"
            is_load = opname.startswith("lmw")
            upd = opname.endswith("m")
            op = (OP_LMW_BI if is_load else OP_SMW_BI, rb, ra, re_reg, upd)
        elif opname == "beq":
            tgt = int(args[2].split()[0], 16)
            op = (OP_BEQ, parse_reg(args[0]), parse_reg(args[1]), tgt)
        elif opname in ("beqz", "beqz38"):
            tgt = int(args[1].split()[0], 16)
            op = (OP_BEQZ, parse_reg(args[0]), tgt)
        elif opname in ("bnez", "bnez38"):
            tgt = int(args[1].split()[0], 16)
            op = (OP_BNEZ, parse_reg(args[0]), tgt)
        elif opname == "bgez":
            tgt = int(args[1].split()[0], 16)
            op = (OP_BGEZ, parse_reg(args[0]), tgt)
        elif opname == "bltz":
            tgt = int(args[1].split()[0], 16)
            op = (OP_BLTZ, parse_reg(args[0]), tgt)
        elif opname == "bgtz":
            tgt = int(args[1].split()[0], 16)
            op = (OP_BGTZ, parse_reg(args[0]), tgt)
        elif opname == "blez":
            tgt = int(args[1].split()[0], 16)
            op = (OP_BLEZ, parse_reg(args[0]), tgt)
        elif opname == "j":
            tgt = int(args[0].split()[0], 16)
            op = (OP_J, tgt)
        elif opname == "jal":
            tgt = int(args[0].split()[0], 16)
            op = (OP_JAL, tgt)
        elif opname == "jr":
            op = (OP_JR, parse_reg(args[0]))
        elif opname == "jral5":
            op = (OP_JRAL5, parse_reg(args[0]))
        elif opname == "mfsr":
            op = (OP_MFSR, parse_reg(args[0]), args[1])
        elif opname == "dsb":
            op = (OP_DSB,)
        else:
            raise ValueError(f"Unsupported opcode {opname!r} at {addr:#x}: {asm}")

        insns[addr] = (addr + nbytes, op)
        addrs.append(addr)

    base = min(addrs)
    end = max(a + 4 for a in addrs)
    table = [None] * ((end - base) // 2 + 2)
    idx_map = {}
    for a in addrs:
        next_a, op = insns[a]
        idx = (a - base) // 2
        idx_map[a] = idx
        table[idx] = ((next_a - base) // 2, op)

    fast_table = [None] * len(table)
    for i, entry in enumerate(table):
        if entry is None:
            continue
        next_idx, op = entry
        code = op[0]
        if code == OP_BEQ:
            op = (code, op[1], op[2], idx_map[op[3]])
        elif code in (OP_BEQZ, OP_BNEZ, OP_BGEZ, OP_BLTZ, OP_BGTZ, OP_BLEZ):
            op = (code, op[1], idx_map[op[2]])
        elif code in (OP_J, OP_JAL):
            op = (code, idx_map[op[1]])
        fast_table[i] = (next_idx, op)

    return base, fast_table, symbols


def cs16_to_sram_words(iq_i16: np.ndarray, rate: int) -> np.ndarray:
    """Convert interleaved (N, 2) int16 I,Q pairs into raw 32-bit MT7961 SRAM words (Q16|I16)."""
    n = iq_i16.shape[0]
    i_vals = np.clip(iq_i16[:, 0], -8192, 8191).astype(np.int32) & 0x3FFF
    q_vals = np.clip(iq_i16[:, 1], -8192, 8191).astype(np.int32) & 0x3FFF
    words = (i_vals << 16) | q_vals
    if rate == 40_000_000:
        return words.astype(np.uint32)
    if rate == 20_000_000:
        n_pairs = n // 2
        out = np.zeros(n_pairs * 4, dtype=np.uint32)
        out[0::4] = words[0:2 * n_pairs:2]
        out[1::4] = words[1:2 * n_pairs:2]
        return out
    raise ValueError(rate)


class Mt7921Sim:
    def __init__(self, elf_base, fast_table, symbols, sram_stream_words: np.ndarray, dma_pkt_us: float = 250.0):
        self.base = elf_base
        self.table = fast_table
        self.symbols = symbols
        self.sram_stream = sram_stream_words
        self.dma_pkt_us = dma_pkt_us

        self.ram_base = 0x02038000
        self.ram = bytearray(0xC000)
        self.ram_w = memoryview(self.ram).cast("I")

        self.sram = bytearray(256 * 1024)
        self.sram_w = memoryview(self.sram).cast("I")

        self.icap_ctrl = 0x4F1
        self.icap_pos_units = 0
        self.stream_cursor = 0
        self.last_sync_ns = 0

        self.dma_ctrl = 0
        self.dma_err = 0
        self.dma_ring_base = 0
        self.dma_ring_cnt = 4
        self.dma_cpu_idx = 0
        self.dma_done_idx = 0
        self.dma_finish_ns = 0

        self.now_ns = 0
        self.usb_frames = bytearray()
        self.regs = [0] * 32
        self.regs[29] = 0x02003000
        self.regs[31] = 0x0203F000

        self.park_idx = (symbols["park"] - elf_base) // 2
        self.rom_phy = 0x00837142

    def _sync_sram(self):
        if self.icap_ctrl != 0x24F3:
            self.last_sync_ns = self.now_ns
            return
        dt_ns = self.now_ns - self.last_sync_ns
        if dt_ns < 25:
            return
        new_words = dt_ns // 25
        self.last_sync_ns += new_words * 25
        avail = len(self.sram_stream) - self.stream_cursor
        if new_words > avail:
            new_words = max(0, avail)
        if new_words <= 0:
            return
        src = self.sram_stream[self.stream_cursor:self.stream_cursor + new_words]
        self.stream_cursor += new_words
        p = self.icap_pos_units
        dst_u32 = np.frombuffer(self.sram, dtype=np.uint32)
        if len(src) >= 65536:
            p = (p + len(src) - 65536) & 0xFFFF
            src = src[-65536:]
        n1 = min(len(src), 65536 - p)
        dst_u32[p:p + n1] = src[:n1]
        if n1 < len(src):
            n2 = len(src) - n1
            dst_u32[0:n2] = src[n1:n1 + n2]
        self.icap_pos_units = (p + len(src)) & 0xFFFF

    def _process_dma(self):
        while self.dma_done_idx != self.dma_cpu_idx:
            if self.now_ns < self.dma_finish_ns:
                break
            idx = self.dma_done_idx
            desc_off = (self.dma_ring_base - self.ram_base) // 4 + idx * 4
            seg1_addr = self.ram_w[desc_off]
            len_word = self.ram_w[desc_off + 1]
            seg2_addr = self.ram_w[desc_off + 2]
            seg1_len = (len_word >> 16) & 0x3FFF
            seg2_len = len_word & 0x3FFF
            frame = self._read_bytes(seg1_addr, seg1_len) + self._read_bytes(seg2_addr, seg2_len)
            self.usb_frames.extend(frame)
            self.dma_done_idx = (idx + 1) % self.dma_ring_cnt
            pkt_us = self.dma_pkt_us if seg2_len >= 1024 else 20.0
            self.dma_finish_ns = self.now_ns + int(pkt_us * 1000)

    def _read_bytes(self, addr: int, n: int) -> bytes:
        if 0x02038000 <= addr and addr + n <= 0x02044000:
            off = addr - self.ram_base
            return bytes(self.ram[off:off + n])
        if 0xE0200000 <= addr and addr + n <= 0xE0240000:
            self._sync_sram()
            off = addr - 0xE0200000
            return bytes(self.sram[off:off + n])
        raise ValueError(f"DMA read out of bounds: {addr:#x} len={n}")

    def read_w(self, addr: int) -> int:
        if 0x02038000 <= addr < 0x02044000:
            return self.ram_w[(addr - self.ram_base) >> 2]
        if 0xE0200000 <= addr < 0xE0240000:
            return self.sram_w[(addr - 0xE0200000) >> 2]
        if addr == 0x89020068:
            return (self.now_ns // 1000) & 0xFFFFFFFF
        if addr == 0x80021090:
            return self.icap_ctrl
        if addr == 0x800210B4:
            self._sync_sram()
            self.now_ns += 2500
            return self.icap_pos_units
        if addr == 0x54000110:
            return self.dma_err
        if addr == 0x54000208:
            return self.dma_ctrl
        if addr == 0x5400030C:
            self._process_dma()
            if self.dma_done_idx != self.dma_cpu_idx:
                self.now_ns += 1000
            return self.dma_done_idx
        raise ValueError(f"MMIO read {addr:#x}")

    def write_w(self, addr: int, val: int):
        val &= 0xFFFFFFFF
        if 0x02038000 <= addr < 0x02044000:
            self.ram_w[(addr - self.ram_base) >> 2] = val
            return
        if addr == 0x80021090:
            self._sync_sram()
            if val == 0x4F1 and self.icap_ctrl != 0x4F1:
                self.icap_pos_units = 0
            if val == 0x24F3:
                self.stream_cursor = (self.stream_cursor + 3) & ~3
                self.last_sync_ns = self.now_ns
            self.icap_ctrl = val
            return
        if addr == 0x54000204:
            return
        if addr == 0x54000208:
            self.dma_ctrl = val
            return
        if addr == 0x5400020C:
            if val & 1:
                self.dma_cpu_idx = 0
                self.dma_done_idx = 0
            return
        if addr == 0x54000300:
            self.dma_ring_base = val
            return
        if addr == 0x54000304:
            self.dma_ring_cnt = val
            return
        if addr == 0x54000308:
            self.dma_cpu_idx = val
            desc_off = (self.dma_ring_base - self.ram_base) // 4 + ((val - 1) % self.dma_ring_cnt) * 4
            seg2_len = self.ram_w[desc_off + 1] & 0x3FFF
            pkt_us = self.dma_pkt_us if seg2_len >= 1024 else 20.0
            self.dma_finish_ns = self.now_ns + int(pkt_us * 1000)
            return
        raise ValueError(f"MMIO write {addr:#x} = {val:#x}")

    def mbox_write(self, byte_off: int, val: int):
        self.write_w(0x02038360 + byte_off, val)

    def mbox_read(self, byte_off: int) -> int:
        return self.read_w(0x02038360 + byte_off)

    def run(self, stop_at_stream_end: bool = True, max_steps: int = 120_000_000):
        idx = 0
        table = self.table
        regs = self.regs
        park_idx = self.park_idx
        stop_sent = False

        for step in range(max_steps):
            if idx == park_idx:
                self._sync_sram()
                self._process_dma()
                break
            next_idx, op = table[idx]
            self.now_ns += 8
            code = op[0]

            if code == OP_ADD:
                regs[op[1]] = (regs[op[2]] + regs[op[3]]) & 0xFFFFFFFF
            elif code == OP_ADDI:
                regs[op[1]] = (regs[op[2]] + op[3]) & 0xFFFFFFFF
            elif code == OP_SUB:
                regs[op[1]] = (regs[op[2]] - regs[op[3]]) & 0xFFFFFFFF
            elif code == OP_MUL:
                a = regs[op[2]]
                b = regs[op[3]]
                if a & 0x80000000: a -= 0x100000000
                if b & 0x80000000: b -= 0x100000000
                regs[op[1]] = (a * b) & 0xFFFFFFFF
            elif code == OP_ANDI:
                regs[op[1]] = regs[op[2]] & op[3]
            elif code == OP_OR:
                regs[op[1]] = regs[op[2]] | regs[op[3]]
            elif code == OP_ORI:
                regs[op[1]] = regs[op[2]] | op[3]
            elif code == OP_XOR:
                regs[op[1]] = regs[op[2]] ^ regs[op[3]]
            elif code == OP_SLL:
                regs[op[1]] = (regs[op[2]] << (regs[op[3]] & 31)) & 0xFFFFFFFF
            elif code == OP_SLLI:
                regs[op[1]] = (regs[op[2]] << op[3]) & 0xFFFFFFFF
            elif code == OP_SRL:
                regs[op[1]] = (regs[op[2]] & 0xFFFFFFFF) >> (regs[op[3]] & 31)
            elif code == OP_SRLI:
                regs[op[1]] = (regs[op[2]] & 0xFFFFFFFF) >> op[3]
            elif code == OP_SRAI:
                a = regs[op[2]]
                if a & 0x80000000:
                    a -= 0x100000000
                regs[op[1]] = (a >> op[3]) & 0xFFFFFFFF
            elif code == OP_SRA:
                a = regs[op[2]]
                if a & 0x80000000:
                    a -= 0x100000000
                regs[op[1]] = (a >> (regs[op[3]] & 31)) & 0xFFFFFFFF
            elif code == OP_SETHI:
                regs[op[1]] = op[2]
            elif code == OP_MOVI:
                regs[op[1]] = op[2]
            elif code == OP_SLT:
                regs[op[1]] = 1 if (regs[op[2]] & 0xFFFFFFFF) < (regs[op[3]] & 0xFFFFFFFF) else 0
            elif code == OP_SLTI:
                regs[op[1]] = 1 if (regs[op[2]] & 0xFFFFFFFF) < op[3] else 0
            elif code == OP_SLTS:
                a = regs[op[2]]
                b = regs[op[3]]
                if a & 0x80000000: a -= 0x100000000
                if b & 0x80000000: b -= 0x100000000
                regs[op[1]] = 1 if a < b else 0
            elif code == OP_SLTSI:
                a = regs[op[2]]
                if a & 0x80000000: a -= 0x100000000
                regs[op[1]] = 1 if a < op[3] else 0
            elif code == OP_SUBRI:
                regs[op[1]] = (op[3] - regs[op[2]]) & 0xFFFFFFFF
            elif code == OP_BCLR:
                regs[op[1]] = regs[op[2]] & ~(1 << op[3]) & 0xFFFFFFFF
            elif code == OP_BITCI:
                regs[op[1]] = regs[op[2]] & ~op[3] & 0xFFFFFFFF
            elif code == OP_ZEH33:
                regs[op[1]] = regs[op[2]] & 0xFFFF
            elif code == OP_LWI:
                regs[op[1]] = self.read_w((regs[op[2]] + op[3]) & 0xFFFFFFFF)
            elif code == OP_LWI_BI:
                base_a = regs[op[2]]
                regs[op[1]] = self.read_w(base_a)
                regs[op[2]] = (base_a + op[3]) & 0xFFFFFFFF
            elif code == OP_LW_BI:
                base_a = regs[op[2]]
                regs[op[1]] = self.read_w(base_a)
                regs[op[2]] = (base_a + (regs[op[3]] << op[4])) & 0xFFFFFFFF
            elif code == OP_SWI:
                self.write_w((regs[op[2]] + op[3]) & 0xFFFFFFFF, regs[op[1]])
            elif code == OP_SWI_BI:
                base_a = regs[op[2]]
                self.write_w(base_a, regs[op[1]])
                regs[op[2]] = (base_a + op[3]) & 0xFFFFFFFF
            elif code == OP_LMW_BI:
                base_a = regs[op[2]]
                for r in range(op[1], op[3] + 1):
                    regs[r] = self.read_w(base_a)
                    base_a = (base_a + 4) & 0xFFFFFFFF
                if op[4]:
                    regs[op[2]] = base_a
            elif code == OP_SMW_BI:
                base_a = regs[op[2]]
                for r in range(op[1], op[3] + 1):
                    self.write_w(base_a, regs[r])
                    base_a = (base_a + 4) & 0xFFFFFFFF
                if op[4]:
                    regs[op[2]] = base_a
            elif code == OP_BEQ:
                if regs[op[1]] == regs[op[2]]:
                    idx = op[3]
                    continue
            elif code == OP_BEQZ:
                if regs[op[1]] == 0:
                    idx = op[2]
                    continue
            elif code == OP_BNEZ:
                if regs[op[1]] != 0:
                    idx = op[2]
                    continue
            elif code == OP_BGEZ:
                a = regs[op[1]]
                if a & 0x80000000: a -= 0x100000000
                if a >= 0:
                    idx = op[2]
                    continue
            elif code == OP_BLTZ:
                a = regs[op[1]]
                if a & 0x80000000: a -= 0x100000000
                if a < 0:
                    idx = op[2]
                    continue
            elif code == OP_BGTZ:
                a = regs[op[1]]
                if a & 0x80000000: a -= 0x100000000
                if a > 0:
                    idx = op[2]
                    continue
            elif code == OP_BLEZ:
                a = regs[op[1]]
                if a & 0x80000000: a -= 0x100000000
                if a <= 0:
                    idx = op[2]
                    continue
            elif code == OP_J:
                idx = op[1]
                continue
            elif code == OP_JAL:
                regs[30] = self.base + next_idx * 2
                idx = op[1]
                continue
            elif code == OP_JR:
                tgt = regs[op[1]]
                idx = (tgt - self.base) // 2
                continue
            elif code == OP_JRAL5:
                tgt = regs[op[1]]
                if tgt == self.rom_phy:
                    regs[0] = 0
                else:
                    regs[30] = self.base + next_idx * 2
                    idx = (tgt - self.base) // 2
                    continue
            elif code == OP_MFSR:
                regs[op[1]] = 0
            elif code == OP_DSB:
                pass

            if stop_at_stream_end and not stop_sent and self.stream_cursor >= len(self.sram_stream):
                stop_sent = True
                self.mbox_write(36, 1)

            if step < 1000 and self.mbox_read(0) == 0x41495242 and self.mbox_read(28) == 1 and self.mbox_read(60) == 0:
                self.mbox_write(60, 1)

            idx = next_idx
        else:
            raise RuntimeError(f"Exceeded {max_steps} instructions at idx={idx}")


def parse_usb_frames(raw: bytes, nonce: int):
    pos = 0
    seq = 0
    bursts = []
    heartbeats = []
    cp_telemetry = []
    pending_burst = None
    while pos < len(raw):
        rxd0 = struct.unpack_from("<I", raw, pos)[0]
        assert (rxd0 >> 27) == 7, f"bad rxd0={rxd0:#x} at {pos}"
        size = rxd0 & 0xFFFF
        frame_len = size + 4
        assert pos + frame_len <= len(raw)
        fr = raw[pos:pos + frame_len]
        pos += frame_len
        assert fr[28] == 0xED
        assert struct.unpack_from("<I", fr, 36)[0] == seq, f"seq mismatch {struct.unpack_from('<I', fr, 36)[0]} vs {seq}"
        assert struct.unpack_from("<I", fr, 40)[0] == nonce
        ext = fr[32]
        if frame_len == 48 and ext == 0xF8:
            hb = struct.unpack_from("<5I", fr, 4)
            heartbeats.append(hb)
        elif frame_len == 48 and ext == 0xF9:
            cp_rej, last_cp_us, max_cp_us, rsv0, rsv1 = struct.unpack_from("<5I", fr, 4)
            assert rsv0 == 0 and rsv1 == 0
            cp_telemetry.append((cp_rej, last_cp_us, max_cp_us))
        elif frame_len == 48 and ext == 0xF7:
            bsent, trig_us, trig_w, trig_f, fp = struct.unpack_from("<5I", fr, 4)
            flags = fp >> 16
            pkts = fp & 0xFFFF
            pending_burst = {
                "bursts_sent": bsent, "trig_us": trig_us, "trig_w": trig_w,
                "trig_f": trig_f, "flags": flags, "packets": pkts, "payloads": [],
                "cp_score_q8": (flags >> 8) & 0xFF, "cs8_shift": (flags >> 2) & 0xF,
            }
            bursts.append(pending_burst)
        elif frame_len == 8240 and ext == 0xF5:
            assert struct.unpack_from("<I", fr, 44)[0] == 0
            seq += 1
            if pending_burst is not None:
                pending_burst["payloads"].append(fr[48:])
                if len(pending_burst["payloads"]) == pending_burst["packets"]:
                    pending_burst = None
        else:
            raise AssertionError(f"unexpected frame len={frame_len} ext={ext:#x}")
    return bursts, heartbeats, cp_telemetry, seq


def decode_sram_words_to_i16(raw_payload: bytes, packed: bool) -> np.ndarray:
    u32 = np.frombuffer(raw_payload, dtype="<u4")
    if packed:
        u32 = np.column_stack((u32[0::4], u32[1::4])).ravel()
    q = (u32 & 0x3FFF).astype(np.int32)
    i = ((u32 >> 16) & 0x3FFF).astype(np.int32)
    q = np.where(q >= 8192, q - 16384, q).astype("<i2")
    i = np.where(i >= 8192, i - 16384, i).astype("<i2")
    return np.column_stack((i, q)).ravel()


def decode_cs8_words_to_i16(raw_payload: bytes, cs8_shift: int) -> np.ndarray:
    assert 0 <= cs8_shift <= 6
    s8 = np.frombuffer(raw_payload, dtype=np.int8).reshape(-1, 2)
    q = s8[:, 0].astype(np.int32) << cs8_shift
    i = s8[:, 1].astype(np.int32) << cs8_shift
    return np.column_stack((i, q)).astype("<i2").ravel()


def run_drive_compact_replay(bursts, out_cs16: Path, rate: int, pad_samples: int, mode_packed_flags: bool):
    """Write burst payloads into drive_compact .cs16 + .windows.csv and replay with Phase 2 decoder."""
    win_csv = Path(str(out_cs16) + ".windows.csv")
    full_windows = 0
    with open(out_cs16, "wb") as fcs, open(win_csv, "w", newline="") as fcsv:
        w = csv.writer(fcsv)
        w.writerow(["sample", "cp_peak", "cp_contrast"])
        cursor = 0
        for b in bursts:
            if len(b["payloads"]) != b["packets"]:
                continue
            if b["flags"] & 2:
                cs8_shift = (b["flags"] >> 2) & 0xF
                chunks = [decode_cs8_words_to_i16(p, cs8_shift) for p in b["payloads"]]
            else:
                packed = (b["flags"] & 1) == 0 and mode_packed_flags
                chunks = [decode_sram_words_to_i16(p, packed=packed) for p in b["payloads"]]
            iq = np.concatenate(chunks)
            nsamp = len(iq) // 2
            assert nsamp <= pad_samples
            out_arr = np.zeros(pad_samples * 2, dtype="<i2")
            out_arr[:len(iq)] = iq
            fcs.write(out_arr.tobytes())
            ratio = (b["trig_w"] / max(1, b["trig_f"])) if b["trig_f"] else 0.0
            w.writerow([cursor, f"{ratio:.4f}", f"{ratio - 1.0:.4f}"])
            cursor += pad_samples
            full_windows += 1
    assert full_windows > 0
    res = subprocess.run([str(DRIVE_COMPACT), "replay", str(out_cs16), str(rate), "4"],
                         capture_output=True, text=True, check=True)
    return res.stdout, res.stderr


def main():
    with tempfile.TemporaryDirectory(prefix="sim-nds32-") as tmp:
        t = Path(tmp)
        (t / "layout.ld").write_text("ENTRY(_start)\nSECTIONS { .text 0x00915000 : { *(.text.entry) *(.text*) } }\n")
        subprocess.run([str(TOOLCHAIN / "nds32le-elf-as"), "-EL", "-march=v3", "-mreduced-regs",
                        "-mno-all-relax", "-o", str(t / "iq.o"), str(BIRRIA_DIR / "firmware/iq_stream.S")], check=True)
        subprocess.run([str(TOOLCHAIN / "nds32le-elf-ld"), "--no-relax", "-T", str(t / "layout.ld"),
                        "-o", str(t / "iq.elf"), str(t / "iq.o")], check=True)
        subprocess.run([str(TOOLCHAIN / "nds32le-elf-objcopy"), "-O", "binary", "-j", ".text",
                        str(t / "iq.elf"), str(t / "iq.bin")], check=True)
        code_len = len((t / "iq.bin").read_bytes())
        assert code_len <= 4080, f"code too large: {code_len}"
        dis = subprocess.check_output([str(TOOLCHAIN / "nds32le-elf-objdump"), "-d", str(t / "iq.elf")], text=True)
        elf_base, table, syms = parse_disassembly(dis)
        print(f"Compiled iq.elf: {code_len} instruction bytes, {len(syms)} symbols")

        mm = np.memmap(SWEEP_DIR / "03-lna5-d2.cs16", dtype="<i2", mode="r").reshape(-1, 2)
        real_slice = np.array(mm[115_000_000:145_000_000])
        rng = np.random.default_rng(42)
        quiet = np.clip(np.round(rng.normal(0.0, 32.5, size=(24_000_000, 2))), -8192, 8191).astype(np.int16)
        combined_40 = np.vstack([quiet, real_slice])  # 1.35s @ 40 MS/s

        # Test 1: Mode 0 Legacy Continuous (4 packets finite)
        sram0 = cs16_to_sram_words(real_slice[:32768], 40_000_000)
        sim0 = Mt7921Sim(elf_base, table, syms, sram0, dma_pkt_us=51.0)
        nonce0 = 0xCAFEBABE
        sim0.mbox_write(4, nonce0)
        sim0.mbox_write(32, 4)
        sim0.mbox_write(112, 0)
        sim0.run(stop_at_stream_end=False)
        assert sim0.mbox_read(28) == 2
        assert sim0.mbox_read(40) == 4 and sim0.mbox_read(44) == 4
        b0, hb0, cp0, seq0 = parse_usb_frames(bytes(sim0.usb_frames), nonce0)
        assert seq0 == 4 and not b0 and not hb0 and not cp0
        dec0 = decode_sram_words_to_i16(sim0.usb_frames[48:8240], packed=False).reshape(-1, 2)
        assert np.array_equal(dec0, real_slice[:2048])
        print("PASS Test 1 (Mode 0 legacy continuous): 4 finite packets bit-exact, state=2")

        # Test 2: Mode 1 Gated 40 MS/s on 1.35s real signal + quiet prefix (firmware defaults: thresh_q4=20, post_chunks=22)
        sram1 = cs16_to_sram_words(combined_40, 40_000_000)
        sim1 = Mt7921Sim(elf_base, table, syms, sram1, dma_pkt_us=250.0)
        nonce1 = 0x13572468
        sim1.mbox_write(4, nonce1)
        sim1.mbox_write(112, 1)
        sim1.mbox_write(116, 0)
        sim1.mbox_write(120, 0)
        sim1.mbox_write(124, 30)
        sim1.mbox_write(132, 0)
        sim1.mbox_write(160, 1024)
        sim1.run(stop_at_stream_end=True)
        assert sim1.mbox_read(28) == 3, f"expected state=3 got {sim1.mbox_read(28)}"
        assert sim1.mbox_read(40) == sim1.mbox_read(44)
        b1, hb1, cp1, seq1 = parse_usb_frames(bytes(sim1.usb_frames), nonce1)
        full_b1 = [b for b in b1 if len(b["payloads"]) == 30]
        assert len(hb1) >= 1 and not cp1, "expected 500ms heartbeat during quiet prefix"
        assert len(full_b1) >= 2, f"expected >=2 bursts, got {len(full_b1)}"
        out1_csv, out1_log = run_drive_compact_replay(full_b1, t / "sim1.cs16", 40_000_000, 64_000, mode_packed_flags=False)
        spat1 = sum(1 for ln in out1_csv.splitlines() if "SPAT:6436" in ln)
        assert spat1 >= 1, f"expected decoded SPAT:6436 in Mode 1:\n{out1_csv}\n{out1_log}"
        print(f"PASS Test 2 (Mode 1 40 MS/s): state=3 bursts={len(full_b1)} hb={len(hb1)} "
              f"max_scan_us={sim1.mbox_read(148)} last_drain_us={sim1.mbox_read(152)} "
              f"overruns={sim1.mbox_read(156)} SPAT:6436={spat1} "
              f"usb_rate={len(sim1.usb_frames)/1.35/1e6:.2f} MB/s")

        # Test 2b: Mode 1 Gated 40 MS/s + Stage 2 CP (cp_thresh_q8=32) on real signal + 40M Wi-Fi rejection
        sim1cp = Mt7921Sim(elf_base, table, syms, sram1, dma_pkt_us=250.0)
        nonce1cp = 0x13579BDF
        sim1cp.mbox_write(4, nonce1cp)
        sim1cp.mbox_write(112, 1)
        sim1cp.mbox_write(116, 20)
        sim1cp.mbox_write(120, 0)
        sim1cp.mbox_write(124, 30)
        sim1cp.mbox_write(128, 0)
        sim1cp.mbox_write(132, 0)
        sim1cp.mbox_write(160, 1024)
        sim1cp.mbox_write(164, 32)
        sim1cp.run(stop_at_stream_end=True)
        assert sim1cp.mbox_read(28) == 3, f"expected state=3 got {sim1cp.mbox_read(28)}"
        assert sim1cp.mbox_read(40) == sim1cp.mbox_read(44)
        b1cp, hb1cp, cp1cp, _ = parse_usb_frames(bytes(sim1cp.usb_frames), nonce1cp)
        full_b1cp = [b for b in b1cp if (b["flags"] & 3) == 0 and b["packets"] == 30 and len(b["payloads"]) == 30]
        assert len(hb1cp) >= 1 and len(cp1cp) == len(hb1cp)
        assert len(full_b1cp) >= 2, f"expected >=2 Mode 1+CP bursts, got {len(full_b1cp)}"
        assert all(b["cp_score_q8"] >= 32 for b in full_b1cp)
        out1cp_csv, out1cp_log = run_drive_compact_replay(full_b1cp, t / "sim1cp.cs16", 40_000_000, 64_000, mode_packed_flags=False)
        spat1cp = sum(1 for ln in out1cp_csv.splitlines() if "SPAT:6436" in ln)
        assert spat1cp >= 1, f"expected decoded SPAT:6436 in Mode 1+CP:\n{out1cp_csv}\n{out1cp_log}"
        print(f"PASS Test 2b (Mode 1 40 MS/s + CP=32): state=3 bursts={len(full_b1cp)} "
              f"cp_rej={sim1cp.mbox_read(168)} last_cp_us={sim1cp.mbox_read(172)} max_cp_us={sim1cp.mbox_read(176)} "
              f"scores={[b['cp_score_q8'] for b in full_b1cp[:5]]} SPAT:6436={spat1cp} "
              f"usb_rate={len(sim1cp.usb_frames)/1.35/1e6:.2f} MB/s")

        # Test 3: Mode 2 Gated 20 MS/s Compacted (hardware-packed SRAM w/ zero words -> dense 8 KiB DMA)
        f_40 = combined_40.astype(np.float32)
        filt = 0.25 * f_40[:-2] + 0.5 * f_40[1:-1] + 0.25 * f_40[2:]
        sig_20 = np.clip(np.round(filt[::2]), -8192, 8191).astype(np.int16)
        sram2 = cs16_to_sram_words(sig_20, 20_000_000)
        sim2 = Mt7921Sim(elf_base, table, syms, sram2, dma_pkt_us=250.0)
        nonce2 = 0x24681357
        sim2.mbox_write(4, nonce2)
        sim2.mbox_write(112, 2)
        sim2.mbox_write(116, 20)
        sim2.mbox_write(120, 0)
        sim2.mbox_write(124, 30)
        sim2.mbox_write(128, 1)
        sim2.mbox_write(132, 0)
        sim2.mbox_write(160, 1024)
        sim2.run(stop_at_stream_end=True)
        assert sim2.mbox_read(28) == 3, f"expected state=3 got {sim2.mbox_read(28)}"
        assert sim2.mbox_read(40) == sim2.mbox_read(44)
        b2, hb2, cp2, seq2 = parse_usb_frames(bytes(sim2.usb_frames), nonce2)
        full_b2 = [b for b in b2 if b["flags"] == 1 and b["packets"] == 15 and len(b["payloads"]) == 15]
        assert len(hb2) >= 1 and not cp2
        assert len(full_b2) >= 2, f"expected >=2 Mode 2 bursts, got {len(full_b2)}"
        out2_csv, out2_log = run_drive_compact_replay(full_b2, t / "sim2.cs16", 20_000_000, 32_000, mode_packed_flags=False)
        spat2 = sum(1 for ln in out2_csv.splitlines() if "SPAT:6436" in ln)
        assert spat2 >= 1, f"expected decoded SPAT:6436 in Mode 2:\n{out2_csv}\n{out2_log}"
        print(f"PASS Test 3 (Mode 2 20 MS/s compacted): state=3 bursts={len(full_b2)} hb={len(hb2)} "
              f"max_scan_us={sim2.mbox_read(148)} last_drain_us={sim2.mbox_read(152)} "
              f"overruns={sim2.mbox_read(156)} SPAT:6436={spat2} "
              f"usb_rate={len(sim2.usb_frames)/1.35/1e6:.2f} MB/s")

        # Test 4: Mode 3 20 MS/s cs8 + Stage 2 CP (cp_thresh_q8=32) on real 03-lna5-d2.cs16
        sim4 = Mt7921Sim(elf_base, table, syms, sram2, dma_pkt_us=250.0)
        nonce4 = 0x369CF147
        sim4.mbox_write(4, nonce4)
        sim4.mbox_write(112, 3)
        sim4.mbox_write(116, 20)
        sim4.mbox_write(120, 0)
        sim4.mbox_write(124, 28)
        sim4.mbox_write(128, 1)
        sim4.mbox_write(132, 0)
        sim4.mbox_write(160, 1024)
        sim4.mbox_write(164, 32)
        sim4.run(stop_at_stream_end=True)
        assert sim4.mbox_read(28) == 3, f"expected state=3 got {sim4.mbox_read(28)}"
        assert sim4.mbox_read(40) == sim4.mbox_read(44)
        b4, hb4, cp4, seq4 = parse_usb_frames(bytes(sim4.usb_frames), nonce4)
        full_b4 = [b for b in b4 if (b["flags"] & 3) == 2 and b["packets"] == 7 and len(b["payloads"]) == 7]
        assert len(hb4) >= 1 and len(cp4) == len(hb4)
        assert len(full_b4) >= 2, f"expected >=2 Mode 3 bursts, got {len(full_b4)}"
        assert all(b["cp_score_q8"] >= 32 and b["cs8_shift"] <= 6 for b in full_b4)
        bytes_per_burst = 48 + full_b4[0]["packets"] * 8240
        assert bytes_per_burst <= 58 * 1024, f"Mode 3 burst too large: {bytes_per_burst}"
        out4_csv, out4_log = run_drive_compact_replay(full_b4, t / "sim4.cs16", 20_000_000, 32_000, mode_packed_flags=False)
        spat4 = sum(1 for ln in out4_csv.splitlines() if "SPAT:6436" in ln)
        assert spat4 >= 1, f"expected decoded SPAT:6436 in Mode 3:\n{out4_csv}\n{out4_log}"
        print(f"PASS Test 4 (Mode 3 20 MS/s cs8 + CP=32): state=3 bursts={len(full_b4)} "
              f"cp_rej={sim4.mbox_read(168)} last_cp_us={sim4.mbox_read(172)} max_cp_us={sim4.mbox_read(176)} "
              f"bytes/burst={bytes_per_burst} shifts={[b['cs8_shift'] for b in full_b4[:5]]} "
              f"scores={[b['cp_score_q8'] for b in full_b4[:5]]} SPAT:6436={spat4} "
              f"usb_rate={len(sim4.usb_frames)/1.35/1e6:.2f} MB/s")

        # Test 4b: Mode 3 40 MS/s cs8 (energy only, 30 chunks -> 15 packets = 123.6 KB, 61440 samples)
        sim4b = Mt7921Sim(elf_base, table, syms, sram1, dma_pkt_us=250.0)
        nonce4b = 0x48151623
        sim4b.mbox_write(4, nonce4b)
        sim4b.mbox_write(112, 3)
        sim4b.mbox_write(116, 20)
        sim4b.mbox_write(120, 0)
        sim4b.mbox_write(124, 0)     # default 30 chunks for 40M dense cs8 -> 15 packets
        sim4b.mbox_write(128, 0)     # rate_packed = 0 (40 MS/s dense)
        sim4b.mbox_write(132, 0)
        sim4b.mbox_write(160, 1024)
        sim4b.mbox_write(164, 0)
        sim4b.run(stop_at_stream_end=True)
        assert sim4b.mbox_read(28) == 3, f"expected state=3 got {sim4b.mbox_read(28)}"
        assert sim4b.mbox_read(40) == sim4b.mbox_read(44)
        b4b, hb4b, cp4b, _ = parse_usb_frames(bytes(sim4b.usb_frames), nonce4b)
        full_b4b = [b for b in b4b if (b["flags"] & 3) == 2 and b["packets"] == 15 and len(b["payloads"]) == 15]
        assert len(hb4b) >= 1 and not cp4b
        assert len(full_b4b) >= 2, f"expected >=2 Mode 3 40M bursts, got {len(full_b4b)}"
        assert all(b["cs8_shift"] <= 6 for b in full_b4b)
        bytes_per_burst_40 = 48 + full_b4b[0]["packets"] * 8240
        assert bytes_per_burst_40 <= 124 * 1024, f"Mode 3 40M burst too large: {bytes_per_burst_40}"
        out4b_csv, out4b_log = run_drive_compact_replay(full_b4b, t / "sim4b.cs16", 40_000_000, 64_000, mode_packed_flags=False)
        spat4b = sum(1 for ln in out4b_csv.splitlines() if "SPAT:6436" in ln)
        assert spat4b >= 1, f"expected decoded SPAT:6436 in Mode 3 40M:\n{out4b_csv}\n{out4b_log}"
        print(f"PASS Test 4b (Mode 3 40 MS/s cs8): state=3 bursts={len(full_b4b)} "
              f"last_drain_us={sim4b.mbox_read(152)} bytes/burst={bytes_per_burst_40} "
              f"shifts={[b['cs8_shift'] for b in full_b4b[:5]]} SPAT:6436={spat4b} "
              f"usb_rate={len(sim4b.usb_frames)/1.35/1e6:.2f} MB/s")

        # Test 5: Stage 2 CP rejection on synthetic 20 MHz 802.11a/n Wi-Fi OFDM bursts at 20 MS/s (CP=40)
        wifi_rng = np.random.default_rng(12345)
        n_wifi_total = 24_000_000  # 1.2s @ 20 MS/s
        wifi_iq = np.round(wifi_rng.normal(0.0, 22.0, size=(n_wifi_total, 2)))
        # Insert 8 Wi-Fi 20 MHz OFDM bursts (802.11a/n: 64-FFT + 16-CP = 80 samples/sym = 4.0 us/sym)
        # Each burst ~2.4 ms = 600 symbols = 48,000 samples (e.g. 6 Mbps 1500B PPDU), spaced every 110 ms
        for idx_w in range(8):
            start_s = 2_000_000 + idx_w * 2_200_000
            sym_list = []
            for _ in range(600):
                fd = np.zeros(64, dtype=np.complex64)
                active = list(range(1, 27)) + list(range(38, 64))
                qpsk = (wifi_rng.choice([-1.0, 1.0], len(active)) + 1j * wifi_rng.choice([-1.0, 1.0], len(active))) / np.sqrt(2.0)
                fd[active] = qpsk
                td = np.fft.ifft(fd) * np.sqrt(64.0)
                sym = np.concatenate([td[-16:], td])
                sym_list.append(sym)
            pkt = np.concatenate(sym_list) * 900.0
            wifi_iq[start_s:start_s + len(pkt), 0] += np.real(pkt)
            wifi_iq[start_s:start_s + len(pkt), 1] += np.imag(pkt)
        wifi_i16 = np.clip(np.round(wifi_iq), -8192, 8191).astype(np.int16)
        sram5 = cs16_to_sram_words(wifi_i16, 20_000_000)
        sim5 = Mt7921Sim(elf_base, table, syms, sram5, dma_pkt_us=250.0)
        nonce5 = 0x55AA33CC
        sim5.mbox_write(4, nonce5)
        sim5.mbox_write(112, 3)
        sim5.mbox_write(116, 20)
        sim5.mbox_write(120, 0)
        sim5.mbox_write(124, 28)
        sim5.mbox_write(128, 1)
        sim5.mbox_write(132, 0)
        sim5.mbox_write(160, 1024)
        sim5.mbox_write(164, 40)
        sim5.run(stop_at_stream_end=True)
        assert sim5.mbox_read(28) == 3, f"expected state=3 got {sim5.mbox_read(28)}"
        b5, hb5, cp5, seq5 = parse_usb_frames(bytes(sim5.usb_frames), nonce5)
        cp_rej5 = sim5.mbox_read(168)
        bsent5 = sim5.mbox_read(136)
        assert cp_rej5 >= 3, f"expected >=3 Wi-Fi rejections, got cp_rej={cp_rej5}, bursts={bsent5}"
        rej_ratio5 = cp_rej5 / (cp_rej5 + bsent5)
        assert rej_ratio5 >= 0.90, f"expected >=90% rejection of Wi-Fi triggers, got {rej_ratio5:.2%}"
        assert len(hb5) >= 1 and len(cp5) == len(hb5)
        assert cp5[-1][0] == cp_rej5
        print(f"PASS Test 5 (Wi-Fi 20MHz CP=40 rejection @ 20M): state=3 cp_rej={cp_rej5} bursts_sent={bsent5} "
              f"rej_rate={rej_ratio5:.1%} hb={len(hb5)} last_cp_us={sim5.mbox_read(172)} max_cp_us={sim5.mbox_read(176)}")

        # Test 6: Stage 2 CP rejection on synthetic 20 MHz Wi-Fi OFDM bursts at 40 MS/s (Mode 1 + CP=40)
        wifi40_i16 = np.repeat(wifi_i16, 2, axis=0)
        sram6 = cs16_to_sram_words(wifi40_i16, 40_000_000)
        sim6 = Mt7921Sim(elf_base, table, syms, sram6, dma_pkt_us=250.0)
        nonce6 = 0x66BB44DD
        sim6.mbox_write(4, nonce6)
        sim6.mbox_write(112, 1)
        sim6.mbox_write(116, 20)
        sim6.mbox_write(120, 0)
        sim6.mbox_write(124, 30)
        sim6.mbox_write(128, 0)
        sim6.mbox_write(132, 0)
        sim6.mbox_write(160, 1024)
        sim6.mbox_write(164, 40)
        sim6.run(stop_at_stream_end=True)
        assert sim6.mbox_read(28) == 3, f"expected state=3 got {sim6.mbox_read(28)}"
        b6, hb6, cp6, _ = parse_usb_frames(bytes(sim6.usb_frames), nonce6)
        cp_rej6 = sim6.mbox_read(168)
        bsent6 = sim6.mbox_read(136)
        assert cp_rej6 >= 3, f"expected >=3 40M Wi-Fi rejections, got cp_rej={cp_rej6}, bursts={bsent6}"
        rej_ratio6 = cp_rej6 / (cp_rej6 + bsent6)
        assert rej_ratio6 >= 0.90, f"expected >=90% rejection of 40M Wi-Fi triggers, got {rej_ratio6:.2%}"
        assert len(hb6) >= 1 and len(cp6) == len(hb6)
        assert cp6[-1][0] == cp_rej6
        print(f"PASS Test 6 (Wi-Fi 20MHz CP=40 rejection @ 40M Mode 1): state=3 cp_rej={cp_rej6} bursts_sent={bsent6} "
              f"rej_rate={rej_ratio6:.1%} hb={len(hb6)} last_cp_us={sim6.mbox_read(172)} max_cp_us={sim6.mbox_read(176)}")


if __name__ == "__main__":
    main()
