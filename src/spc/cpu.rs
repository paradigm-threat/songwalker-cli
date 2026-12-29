//! SPC700 interpreter used to replay a snapshot and log DSP writes.

use super::dump::{IPL_ROM, SpcDump};

pub struct SpcCpu {
    pub ram: [u8; 0x10000],
    pub dsp: [u8; 128],
    ipl: [u8; 64],
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub sp: u8,
    pub pc: u16,
    pub psw: u8,
    dsp_addr: u8,
    control: u8,
    timers: [Timer; 3],
    pub cycles: u64,
    pub halted: bool,
    pub halt_pc: u16,
    pub halt_opcode: u8,
    pub kon_writes: u8,
}

struct Timer {
    enabled: bool,
    divider: u8,
    stage: u16,
    phase: u16,
    counter: u8,
    period: u16,
}

impl SpcCpu {
    pub fn from_dump(dump: &SpcDump) -> Self {
        let mut cpu = Self {
            ram: dump.ram,
            dsp: dump.dsp,
            ipl: if dump.ipl.iter().any(|byte| *byte != 0) {
                dump.ipl
            } else {
                IPL_ROM
            },
            a: dump.a,
            x: dump.x,
            y: dump.y,
            sp: dump.sp,
            pc: dump.pc,
            psw: dump.psw,
            dsp_addr: dump.ram[0xf2],
            control: dump.ram[0xf1],
            timers: [Timer::new(128), Timer::new(128), Timer::new(16)],
            cycles: 0,
            halted: false,
            halt_pc: dump.pc,
            halt_opcode: 0,
            kon_writes: dump.dsp[0x4c],
        };
        cpu.timers[0].divider = dump.ram[0xfa];
        cpu.timers[1].divider = dump.ram[0xfb];
        cpu.timers[2].divider = dump.ram[0xfc];
        cpu.apply_control(cpu.control);
        cpu
    }

    pub fn step(&mut self) {
        if self.halted {
            return;
        }
        let pc = self.pc;
        let before = self.cycles;
        let opcode = self.fetch();
        self.exec(opcode);
        if self.cycles == before && !self.halted {
            self.halt(pc, opcode);
        }
    }

    fn halt(&mut self, pc: u16, opcode: u8) {
        self.halted = true;
        self.halt_pc = pc;
        self.halt_opcode = opcode;
    }

    fn apply_control(&mut self, value: u8) {
        self.control = value;
        for (index, timer) in self.timers.iter_mut().enumerate() {
            let enabled = value & (1 << index) != 0;
            if enabled && !timer.enabled {
                timer.stage = 0;
                timer.phase = 0;
                timer.counter = 0;
            }
            timer.enabled = enabled;
        }
        if value & 0x10 != 0 {
            self.ram[0xf4] = 0;
            self.ram[0xf5] = 0;
        }
        if value & 0x20 != 0 {
            self.ram[0xf6] = 0;
            self.ram[0xf7] = 0;
        }
    }

    fn read(&mut self, addr: u16) -> u8 {
        match addr {
            0x00f2 => self.dsp_addr,
            0x00f3 => self.dsp[(self.dsp_addr & 0x7f) as usize],
            0x00f4..=0x00f7 => self.ram[addr as usize],
            0x00fd..=0x00ff => {
                let index = (addr - 0x00fd) as usize;
                let value = self.timers[index].counter & 0x0f;
                self.timers[index].counter = 0;
                value
            }
            0xffc0..=0xffff if self.control & 0x80 != 0 => self.ipl[(addr - 0xffc0) as usize],
            _ => self.ram[addr as usize],
        }
    }

    fn write(&mut self, addr: u16, value: u8) {
        match addr {
            0x00f1 => self.apply_control(value),
            0x00f2 => self.dsp_addr = value,
            0x00f3 => {
                if self.dsp_addr & 0x80 == 0 {
                    let register = (self.dsp_addr & 0x7f) as usize;
                    self.dsp[register] = value;
                    if register == 0x4c {
                        self.kon_writes |= value;
                    }
                }
            }
            0x00fa..=0x00fc => {
                let index = (addr - 0x00fa) as usize;
                self.timers[index].divider = value;
                self.ram[addr as usize] = value;
            }
            0x00fd..=0x00ff => {}
            _ => self.ram[addr as usize] = value,
        }
    }

    fn fetch(&mut self) -> u8 {
        let value = self.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn fetch16(&mut self) -> u16 {
        let low = self.fetch() as u16;
        let high = self.fetch() as u16;
        low | (high << 8)
    }

    fn dp(&self, offset: u8) -> u16 {
        let page = if self.psw & 0x20 != 0 { 0x100 } else { 0 };
        page + offset as u16
    }

    fn push(&mut self, value: u8) {
        self.write(0x0100 | self.sp as u16, value);
        self.sp = self.sp.wrapping_sub(1);
    }

    fn pop(&mut self) -> u8 {
        self.sp = self.sp.wrapping_add(1);
        self.read(0x0100 | self.sp as u16)
    }

    fn set_nz(&mut self, value: u8) {
        self.psw = (self.psw & !0x82) | if value & 0x80 != 0 { 0x80 } else { 0 } | if value == 0 { 0x02 } else { 0 };
    }

    fn set_nz16(&mut self, value: u16) {
        self.psw = (self.psw & !0x82) | if value & 0x8000 != 0 { 0x80 } else { 0 } | if value == 0 { 0x02 } else { 0 };
    }

    fn tick(&mut self, cycles: u32) {
        self.cycles += cycles as u64;
        for _ in 0..cycles {
            for timer in &mut self.timers {
                if !timer.enabled {
                    continue;
                }
                timer.stage += 1;
                if timer.stage < timer.period {
                    continue;
                }
                timer.stage = 0;
                timer.phase += 1;
                let target = if timer.divider == 0 { 256 } else { timer.divider as u16 };
                if timer.phase >= target {
                    timer.phase = 0;
                    timer.counter = timer.counter.wrapping_add(1) & 0x0f;
                }
            }
        }
    }

    fn branch(&mut self, take: bool) {
        let rel = self.fetch() as i8;
        if take {
            self.pc = self.pc.wrapping_add(rel as u16);
            self.tick(4);
        } else {
            self.tick(2);
        }
    }

    fn adc_raw(&mut self, left: u8, right: u8) -> u8 {
        let carry = u16::from(self.psw & 1);
        let sum = left as u16 + right as u16 + carry;
        let result = sum as u8;
        let overflow = (!(left ^ right) & (left ^ result) & 0x80) != 0;
        self.psw = (self.psw & !0x49)
            | if sum > 0xff { 1 } else { 0 }
            | if overflow { 0x40 } else { 0 }
            | if (left & 0x0f) + (right & 0x0f) + carry as u8 > 0x0f {
                0x08
            } else {
                0
            };
        self.set_nz(result);
        result
    }

    fn adc(&mut self, value: u8) {
        self.a = self.adc_raw(self.a, value);
    }

    fn sbc(&mut self, value: u8) {
        self.adc(!value);
    }

    fn cmp(&mut self, left: u8, right: u8) {
        let result = left.wrapping_sub(right);
        self.psw = (self.psw & !1) | if left >= right { 1 } else { 0 };
        self.set_nz(result);
    }

    fn ya(&self) -> u16 {
        (u16::from(self.y) << 8) | u16::from(self.a)
    }

    fn set_ya(&mut self, value: u16) {
        self.a = value as u8;
        self.y = (value >> 8) as u8;
    }

    fn read16(&mut self, addr: u16) -> u16 {
        u16::from_le_bytes([self.read(addr), self.read(addr.wrapping_add(1))])
    }

    fn write16(&mut self, addr: u16, value: u16) {
        self.write(addr, value as u8);
        self.write(addr.wrapping_add(1), (value >> 8) as u8);
    }

    fn membit(&mut self) -> (u16, u8) {
        let word = self.fetch16();
        (word & 0x1fff, (word >> 13) as u8)
    }

    fn load_a(&mut self, addr: u16) {
        self.a = self.read(addr);
        self.set_nz(self.a);
    }

    fn alu_addr(&mut self, addr: u16, op: u8) {
        let value = self.read(addr);
        match op {
            0 => {
                self.a |= value;
                self.set_nz(self.a);
            }
            1 => {
                self.a &= value;
                self.set_nz(self.a);
            }
            2 => {
                self.a ^= value;
                self.set_nz(self.a);
            }
            3 => self.cmp(self.a, value),
            4 => self.adc(value),
            _ => self.sbc(value),
        }
    }

    fn alu_pair(&mut self, op: u8) {
        let src_off = self.fetch();
        let dst_off = self.fetch();
        let src = self.dp(src_off);
        let dst = self.dp(dst_off);
        let right = self.read(src);
        let left = self.read(dst);
        let result = match op {
            0 => left | right,
            1 => left & right,
            2 => left ^ right,
            3 => {
                self.cmp(left, right);
                return;
            }
            4 => self.adc_raw(left, right),
            _ => self.adc_raw(left, !right),
        };
        if op < 3 {
            self.set_nz(result);
        }
        self.write(dst, result);
    }

    fn alu_imm_dp(&mut self, op: u8) {
        let imm = self.fetch();
        let offset = self.fetch();
        let addr = self.dp(offset);
        let left = self.read(addr);
        let result = match op {
            0 => left | imm,
            1 => left & imm,
            2 => left ^ imm,
            3 => {
                self.cmp(left, imm);
                return;
            }
            4 => self.adc_raw(left, imm),
            _ => self.adc_raw(left, !imm),
        };
        if op < 3 {
            self.set_nz(result);
        }
        self.write(addr, result);
    }

    fn alu_xy(&mut self, op: u8) {
        let left_addr = self.dp(self.x);
        let right_addr = self.dp(self.y);
        let left = self.read(left_addr);
        let right = self.read(right_addr);
        let result = match op {
            0 => left | right,
            1 => left & right,
            2 => left ^ right,
            3 => {
                self.cmp(left, right);
                return;
            }
            4 => self.adc_raw(left, right),
            _ => self.adc_raw(left, !right),
        };
        if op < 3 {
            self.set_nz(result);
        }
        self.write(left_addr, result);
    }

    fn shift_addr(&mut self, addr: u16, kind: u8) {
        let value = self.read(addr);
        let result = self.shift(value, kind);
        self.write(addr, result);
    }

    fn shift(&mut self, value: u8, kind: u8) -> u8 {
        let result = match kind {
            0 => {
                self.psw = (self.psw & !1) | (value >> 7);
                value << 1
            }
            1 => {
                let carry = self.psw & 1;
                self.psw = (self.psw & !1) | (value >> 7);
                (value << 1) | carry
            }
            2 => {
                self.psw = (self.psw & !1) | (value & 1);
                value >> 1
            }
            _ => {
                let carry = self.psw & 1;
                self.psw = (self.psw & !1) | (value & 1);
                (value >> 1) | (carry << 7)
            }
        };
        self.set_nz(result);
        result
    }

    fn tcall(&mut self, index: u8) {
        let table = 0xffde_u16.wrapping_sub(u16::from(index) * 2);
        let dest = self.read16(table);
        let ret = self.pc;
        self.push((ret >> 8) as u8);
        self.push(ret as u8);
        self.pc = dest;
        self.tick(8);
    }

    fn daa(&mut self) {
        if self.psw & 0x08 != 0 || (self.a & 0x0f) > 9 {
            self.a = self.a.wrapping_add(0x06);
        }
        if self.psw & 0x01 != 0 || self.a > 0x9f {
            self.a = self.a.wrapping_add(0x60);
            self.psw |= 1;
        }
        self.set_nz(self.a);
    }

    fn das(&mut self) {
        if self.psw & 0x08 == 0 || (self.a & 0x0f) > 9 {
            self.a = self.a.wrapping_sub(0x06);
        }
        if self.psw & 0x01 == 0 || self.a > 0x9f {
            self.a = self.a.wrapping_sub(0x60);
            self.psw &= !1;
        }
        self.set_nz(self.a);
    }

    fn exec(&mut self, opcode: u8) {
        #[allow(unreachable_patterns)]
        match opcode {
            0x00 => self.tick(2),
            0xef | 0xff => {
                self.halt(self.pc.wrapping_sub(1), opcode);
                self.tick(3);
            }
            0x01 | 0x11 | 0x21 | 0x31 | 0x41 | 0x51 | 0x61 | 0x71 | 0x81 | 0x91 | 0xa1 | 0xb1
            | 0xc1 | 0xd1 | 0xe1 | 0xf1 => self.tcall(opcode >> 4),
            0x0f => {
                let ret = self.pc;
                self.push((ret >> 8) as u8);
                self.push(ret as u8);
                self.push(self.psw);
                self.psw = (self.psw | 0x10) & !0x04;
                self.pc = self.read16(0xffde);
                self.tick(8);
            }
            0x02 | 0x22 | 0x42 | 0x62 | 0x82 | 0xa2 | 0xc2 | 0xe2 => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let value = self.read(addr) | (1 << (opcode >> 5));
                self.write(addr, value);
                self.tick(4);
            }
            0x12 | 0x32 | 0x52 | 0x72 | 0x92 | 0xb2 | 0xd2 | 0xf2 => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let value = self.read(addr) & !(1 << (opcode >> 5));
                self.write(addr, value);
                self.tick(4);
            }
            0x03 | 0x23 | 0x43 | 0x63 | 0x83 | 0xa3 | 0xc3 | 0xe3 => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let take = self.read(addr) & (1 << (opcode >> 5)) != 0;
                self.branch(take);
                self.tick(1);
            }
            0x13 | 0x33 | 0x53 | 0x73 | 0x93 | 0xb3 | 0xd3 | 0xf3 => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let take = self.read(addr) & (1 << (opcode >> 5)) == 0;
                self.branch(take);
                self.tick(1);
            }
            0xe8 => {
                self.a = self.fetch();
                self.set_nz(self.a);
                self.tick(2);
            }
            0xcd => {
                self.x = self.fetch();
                self.set_nz(self.x);
                self.tick(2);
            }
            0x8d => {
                self.y = self.fetch();
                self.set_nz(self.y);
                self.tick(2);
            }
            0x7d => {
                self.a = self.x;
                self.set_nz(self.a);
                self.tick(2);
            }
            0xdd => {
                self.a = self.y;
                self.set_nz(self.a);
                self.tick(2);
            }
            0x5d => {
                self.x = self.a;
                self.set_nz(self.x);
                self.tick(2);
            }
            0x9d => {
                self.x = self.sp;
                self.set_nz(self.x);
                self.tick(2);
            }
            0xbd => {
                self.sp = self.x;
                self.tick(2);
            }
            0xfd => {
                self.y = self.a;
                self.set_nz(self.y);
                self.tick(2);
            }
            0xe6 => {
                let addr = self.dp(self.x);
                self.load_a(addr);
                self.tick(3);
            }
            0xe4 => {
                let offset = self.fetch();
                self.load_a(self.dp(offset));
                self.tick(3);
            }
            0xf4 => {
                let offset = self.fetch().wrapping_add(self.x);
                self.load_a(self.dp(offset));
                self.tick(4);
            }
            0xe5 => {
                let addr = self.fetch16();
                self.load_a(addr);
                self.tick(4);
            }
            0xf5 => {
                let addr = self.fetch16().wrapping_add(self.x as u16);
                self.load_a(addr);
                self.tick(5);
            }
            0xf6 => {
                let addr = self.fetch16().wrapping_add(self.y as u16);
                self.load_a(addr);
                self.tick(5);
            }
            0xe7 => {
                let offset = self.fetch().wrapping_add(self.x);
                let base = self.dp(offset);
                let addr = self.read16(base);
                self.load_a(addr);
                self.tick(6);
            }
            0xf7 => {
                let offset = self.fetch();
                let base = self.dp(offset);
                let addr = self.read16(base).wrapping_add(self.y as u16);
                self.load_a(addr);
                self.tick(6);
            }
            0xbf => {
                let addr = self.dp(self.x);
                self.load_a(addr);
                self.x = self.x.wrapping_add(1);
                self.tick(4);
            }
            0xc4 => {
                let offset = self.fetch();
                self.write(self.dp(offset), self.a);
                self.tick(4);
            }
            0xd4 => {
                let offset = self.fetch().wrapping_add(self.x);
                self.write(self.dp(offset), self.a);
                self.tick(5);
            }
            0xc5 => {
                let addr = self.fetch16();
                self.write(addr, self.a);
                self.tick(5);
            }
            0xd5 => {
                let addr = self.fetch16().wrapping_add(self.x as u16);
                self.write(addr, self.a);
                self.tick(6);
            }
            0xd6 => {
                let addr = self.fetch16().wrapping_add(self.y as u16);
                self.write(addr, self.a);
                self.tick(6);
            }
            0xc6 => {
                let addr = self.dp(self.x);
                self.write(addr, self.a);
                self.tick(4);
            }
            0xaf => {
                let addr = self.dp(self.x);
                self.write(addr, self.a);
                self.x = self.x.wrapping_add(1);
                self.tick(4);
            }
            0xc7 => {
                let offset = self.fetch().wrapping_add(self.x);
                let addr = self.read16(self.dp(offset));
                self.write(addr, self.a);
                self.tick(7);
            }
            0xd7 => {
                let offset = self.fetch();
                let addr = self.read16(self.dp(offset)).wrapping_add(self.y as u16);
                self.write(addr, self.a);
                self.tick(7);
            }
            0xf8 => {
                let offset = self.fetch();
                self.x = self.read(self.dp(offset));
                self.set_nz(self.x);
                self.tick(3);
            }
            0xf9 => {
                let offset = self.fetch().wrapping_add(self.y);
                self.x = self.read(self.dp(offset));
                self.set_nz(self.x);
                self.tick(4);
            }
            0xe9 => {
                let addr = self.fetch16();
                self.x = self.read(addr);
                self.set_nz(self.x);
                self.tick(4);
            }
            0xd8 => {
                let offset = self.fetch();
                self.write(self.dp(offset), self.x);
                self.tick(4);
            }
            0xd9 => {
                let offset = self.fetch().wrapping_add(self.y);
                self.write(self.dp(offset), self.x);
                self.tick(5);
            }
            0xc9 => {
                let addr = self.fetch16();
                self.write(addr, self.x);
                self.tick(5);
            }
            0xeb => {
                let offset = self.fetch();
                self.y = self.read(self.dp(offset));
                self.set_nz(self.y);
                self.tick(3);
            }
            0xfb => {
                let offset = self.fetch().wrapping_add(self.x);
                self.y = self.read(self.dp(offset));
                self.set_nz(self.y);
                self.tick(4);
            }
            0xec => {
                let addr = self.fetch16();
                self.y = self.read(addr);
                self.set_nz(self.y);
                self.tick(4);
            }
            0xcb => {
                let offset = self.fetch();
                self.write(self.dp(offset), self.y);
                self.tick(4);
            }
            0xdb => {
                let offset = self.fetch().wrapping_add(self.x);
                self.write(self.dp(offset), self.y);
                self.tick(5);
            }
            0xcc => {
                let addr = self.fetch16();
                self.write(addr, self.y);
                self.tick(5);
            }
            0x8f => {
                let value = self.fetch();
                let offset = self.fetch();
                self.write(self.dp(offset), value);
                self.tick(5);
            }
            0xfa => {
                let src_off = self.fetch();
                let dst_off = self.fetch();
                let src = self.dp(src_off);
                let dst = self.dp(dst_off);
                let value = self.read(src);
                self.write(dst, value);
                self.tick(5);
            }
            0x2d => {
                self.push(self.a);
                self.tick(4);
            }
            0x4d => {
                self.push(self.x);
                self.tick(4);
            }
            0x6d => {
                self.push(self.y);
                self.tick(4);
            }
            0x0d => {
                self.push(self.psw);
                self.tick(4);
            }
            0xae => {
                self.a = self.pop();
                self.tick(4);
            }
            0xce => {
                self.x = self.pop();
                self.tick(4);
            }
            0xee => {
                self.y = self.pop();
                self.tick(4);
            }
            0x8e => {
                self.psw = self.pop();
                self.tick(4);
            }
            0xbc => {
                self.a = self.a.wrapping_add(1);
                self.set_nz(self.a);
                self.tick(2);
            }
            0x3d => {
                self.x = self.x.wrapping_add(1);
                self.set_nz(self.x);
                self.tick(2);
            }
            0xfc => {
                self.y = self.y.wrapping_add(1);
                self.set_nz(self.y);
                self.tick(2);
            }
            0x9c => {
                self.a = self.a.wrapping_sub(1);
                self.set_nz(self.a);
                self.tick(2);
            }
            0x1d => {
                self.x = self.x.wrapping_sub(1);
                self.set_nz(self.x);
                self.tick(2);
            }
            0xdc => {
                self.y = self.y.wrapping_sub(1);
                self.set_nz(self.y);
                self.tick(2);
            }
            0xab => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let value = self.read(addr).wrapping_add(1);
                self.write(addr, value);
                self.set_nz(value);
                self.tick(4);
            }
            0xbb => {
                let offset = self.fetch().wrapping_add(self.x);
                let addr = self.dp(offset);
                let value = self.read(addr).wrapping_add(1);
                self.write(addr, value);
                self.set_nz(value);
                self.tick(5);
            }
            0x8b => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let value = self.read(addr).wrapping_sub(1);
                self.write(addr, value);
                self.set_nz(value);
                self.tick(4);
            }
            0x9b => {
                let offset = self.fetch().wrapping_add(self.x);
                let addr = self.dp(offset);
                let value = self.read(addr).wrapping_sub(1);
                self.write(addr, value);
                self.set_nz(value);
                self.tick(5);
            }
            0xac => {
                let addr = self.fetch16();
                let value = self.read(addr).wrapping_add(1);
                self.write(addr, value);
                self.set_nz(value);
                self.tick(5);
            }
            0x8c => {
                let addr = self.fetch16();
                let value = self.read(addr).wrapping_sub(1);
                self.write(addr, value);
                self.set_nz(value);
                self.tick(5);
            }
            0x60 => {
                self.psw &= !1;
                self.tick(2);
            }
            0x80 => {
                self.psw |= 1;
                self.tick(2);
            }
            0xed => {
                self.psw ^= 1;
                self.tick(3);
            }
            0x20 => {
                self.psw &= !0x20;
                self.tick(2);
            }
            0x40 => {
                self.psw |= 0x20;
                self.tick(2);
            }
            0xe0 => {
                self.psw &= !0x48;
                self.tick(2);
            }
            0xa0 => {
                self.psw |= 0x04;
                self.tick(3);
            }
            0xc0 => {
                self.psw &= !0x04;
                self.tick(3);
            }
            0x10 => self.branch(self.psw & 0x80 == 0),
            0x30 => self.branch(self.psw & 0x80 != 0),
            0x50 => self.branch(self.psw & 0x40 == 0),
            0x70 => self.branch(self.psw & 0x40 != 0),
            0x90 => self.branch(self.psw & 1 == 0),
            0xb0 => self.branch(self.psw & 1 != 0),
            0xd0 => self.branch(self.psw & 0x02 == 0),
            0xf0 => self.branch(self.psw & 0x02 != 0),
            0x2f => self.branch(true),
            0x5f => {
                self.pc = self.fetch16();
                self.tick(3);
            }
            0x1f => {
                let addr = self.fetch16().wrapping_add(self.x as u16);
                self.pc = self.read16(addr);
                self.tick(6);
            }
            0x3f => {
                let dest = self.fetch16();
                let ret = self.pc;
                self.push((ret >> 8) as u8);
                self.push(ret as u8);
                self.pc = dest;
                self.tick(8);
            }
            0x4f => {
                let dest = 0xff00 | self.fetch() as u16;
                let ret = self.pc;
                self.push((ret >> 8) as u8);
                self.push(ret as u8);
                self.pc = dest;
                self.tick(6);
            }
            0x6f => {
                let low = self.pop() as u16;
                let high = self.pop() as u16;
                self.pc = low | (high << 8);
                self.tick(5);
            }
            0x7f => {
                self.psw = self.pop();
                let low = self.pop() as u16;
                let high = self.pop() as u16;
                self.pc = low | (high << 8);
                self.tick(6);
            }
            0x08 | 0x28 | 0x48 | 0x68 | 0x88 | 0xa8 => {
                let value = self.fetch();
                match opcode {
                    0x08 => {
                        self.a |= value;
                        self.set_nz(self.a);
                    }
                    0x28 => {
                        self.a &= value;
                        self.set_nz(self.a);
                    }
                    0x48 => {
                        self.a ^= value;
                        self.set_nz(self.a);
                    }
                    0x68 => self.cmp(self.a, value),
                    0x88 => self.adc(value),
                    _ => self.sbc(value),
                }
                self.tick(2);
            }
            0x04 | 0x24 | 0x44 | 0x64 | 0x84 | 0xa4 => {
                let offset = self.fetch();
                self.alu_addr(self.dp(offset), opcode >> 5);
                self.tick(3);
            }
            0x14 | 0x34 | 0x54 | 0x74 | 0x94 | 0xb4 => {
                let offset = self.fetch().wrapping_add(self.x);
                self.alu_addr(self.dp(offset), opcode >> 5);
                self.tick(4);
            }
            0x05 | 0x25 | 0x45 | 0x65 | 0x85 | 0xa5 => {
                let addr = self.fetch16();
                self.alu_addr(addr, opcode >> 5);
                self.tick(4);
            }
            0x15 | 0x35 | 0x55 | 0x75 | 0x95 | 0xb5 => {
                let addr = self.fetch16().wrapping_add(self.x as u16);
                self.alu_addr(addr, opcode >> 5);
                self.tick(5);
            }
            0x16 | 0x36 | 0x56 | 0x76 | 0x96 | 0xb6 => {
                let addr = self.fetch16().wrapping_add(self.y as u16);
                self.alu_addr(addr, opcode >> 5);
                self.tick(5);
            }
            0x06 | 0x26 | 0x46 | 0x66 | 0x86 | 0xa6 => {
                self.alu_addr(self.dp(self.x), opcode >> 5);
                self.tick(3);
            }
            0x07 | 0x27 | 0x47 | 0x67 | 0x87 | 0xa7 => {
                let offset = self.fetch().wrapping_add(self.x);
                let addr = self.read16(self.dp(offset));
                self.alu_addr(addr, opcode >> 5);
                self.tick(6);
            }
            0x17 | 0x37 | 0x57 | 0x77 | 0x97 | 0xb7 => {
                let offset = self.fetch();
                let addr = self.read16(self.dp(offset)).wrapping_add(self.y as u16);
                self.alu_addr(addr, opcode >> 5);
                self.tick(6);
            }
            0x18 | 0x38 | 0x58 | 0x78 | 0x98 | 0xb8 => {
                self.alu_imm_dp(opcode >> 5);
                self.tick(5);
            }
            0x09 | 0x29 | 0x49 | 0x69 | 0x89 | 0xa9 => {
                self.alu_pair(opcode >> 5);
                self.tick(6);
            }
            0x19 | 0x39 | 0x59 | 0x79 | 0x99 | 0xb9 => {
                self.alu_xy(opcode >> 5);
                self.tick(5);
            }
            0xc8 => {
                let value = self.fetch();
                self.cmp(self.x, value);
                self.tick(2);
            }
            0x3e => {
                let offset = self.fetch();
                let value = self.read(self.dp(offset));
                self.cmp(self.x, value);
                self.tick(3);
            }
            0x1e => {
                let addr = self.fetch16();
                let value = self.read(addr);
                self.cmp(self.x, value);
                self.tick(4);
            }
            0xad => {
                let value = self.fetch();
                self.cmp(self.y, value);
                self.tick(2);
            }
            0x7e => {
                let offset = self.fetch();
                let value = self.read(self.dp(offset));
                self.cmp(self.y, value);
                self.tick(3);
            }
            0x5e => {
                let addr = self.fetch16();
                let value = self.read(addr);
                self.cmp(self.y, value);
                self.tick(4);
            }
            0x0b | 0x2b | 0x4b | 0x6b => {
                let offset = self.fetch();
                self.shift_addr(self.dp(offset), opcode >> 5);
                self.tick(4);
            }
            0x1b | 0x3b | 0x5b | 0x7b => {
                let offset = self.fetch().wrapping_add(self.x);
                self.shift_addr(self.dp(offset), (opcode >> 5) & 3);
                self.tick(5);
            }
            0x0c | 0x2c | 0x4c | 0x6c => {
                let addr = self.fetch16();
                self.shift_addr(addr, opcode >> 5);
                self.tick(5);
            }
            0x1c => {
                self.a = self.shift(self.a, 0);
                self.tick(2);
            }
            0x3c => {
                self.a = self.shift(self.a, 1);
                self.tick(2);
            }
            0x5c => {
                self.a = self.shift(self.a, 2);
                self.tick(2);
            }
            0x7c => {
                self.a = self.shift(self.a, 3);
                self.tick(2);
            }
            0x9f => {
                self.a = self.a.rotate_left(4);
                self.set_nz(self.a);
                self.tick(5);
            }
            0xcf => {
                let product = (self.y as u16) * (self.a as u16);
                self.set_ya(product);
                self.set_nz(self.y);
                self.tick(9);
            }
            0x9e => {
                let ya = self.ya();
                if self.x == 0 {
                    self.psw |= 0x40;
                    self.a = 0xff;
                    self.y = 0xff;
                } else {
                    let quotient = ya / u16::from(self.x);
                    self.a = quotient as u8;
                    self.y = (ya % u16::from(self.x)) as u8;
                    self.psw = (self.psw & !0x40) | if quotient > 0xff { 0x40 } else { 0 };
                }
                self.set_nz(self.a);
                self.tick(12);
            }
            0xdf => {
                self.daa();
                self.tick(3);
            }
            0xbe => {
                self.das();
                self.tick(3);
            }
            0xfe => {
                let rel = self.fetch() as i8;
                self.y = self.y.wrapping_sub(1);
                if self.y != 0 {
                    self.pc = self.pc.wrapping_add(rel as u16);
                    self.tick(6);
                } else {
                    self.tick(4);
                }
            }
            0x6e => {
                let offset = self.fetch();
                let rel = self.fetch() as i8;
                let addr = self.dp(offset);
                let value = self.read(addr).wrapping_sub(1);
                self.write(addr, value);
                if value != 0 {
                    self.pc = self.pc.wrapping_add(rel as u16);
                    self.tick(7);
                } else {
                    self.tick(5);
                }
            }
            0x2e => {
                let offset = self.fetch();
                let rel = self.fetch() as i8;
                if self.a != self.read(self.dp(offset)) {
                    self.pc = self.pc.wrapping_add(rel as u16);
                    self.tick(7);
                } else {
                    self.tick(5);
                }
            }
            0xde => {
                let offset = self.fetch().wrapping_add(self.x);
                let rel = self.fetch() as i8;
                if self.a != self.read(self.dp(offset)) {
                    self.pc = self.pc.wrapping_add(rel as u16);
                    self.tick(8);
                } else {
                    self.tick(6);
                }
            }
            0xba => {
                let offset = self.fetch();
                let value = self.read16(self.dp(offset));
                self.set_ya(value);
                self.set_nz16(value);
                self.tick(5);
            }
            0xda => {
                let offset = self.fetch();
                self.write16(self.dp(offset), self.ya());
                self.tick(5);
            }
            0x3a => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let value = self.read16(addr).wrapping_add(1);
                self.write16(addr, value);
                self.set_nz16(value);
                self.tick(6);
            }
            0x1a => {
                let offset = self.fetch();
                let addr = self.dp(offset);
                let value = self.read16(addr).wrapping_sub(1);
                self.write16(addr, value);
                self.set_nz16(value);
                self.tick(6);
            }
            0x7a => {
                let offset = self.fetch();
                let left = self.read16(self.dp(offset));
                let right = self.ya();
                let result = left.wrapping_add(right);
                self.psw = (self.psw & !0x49)
                    | if (left as u32 + right as u32) > 0xffff { 1 } else { 0 }
                    | if (!(left ^ right) & (left ^ result) & 0x8000) != 0 {
                        0x40
                    } else {
                        0
                    }
                    | if ((left & 0x0fff) + (right & 0x0fff)) > 0x0fff {
                        0x08
                    } else {
                        0
                    };
                self.set_ya(result);
                self.set_nz16(result);
                self.tick(5);
            }
            0x9a => {
                let offset = self.fetch();
                let left = self.read16(self.dp(offset));
                let right = self.ya();
                let result = left.wrapping_sub(right);
                self.psw = (self.psw & !0x49) | if left >= right { 1 } else { 0 };
                self.set_ya(result);
                self.set_nz16(result);
                self.tick(5);
            }
            0x5a => {
                let offset = self.fetch();
                let left = self.read16(self.dp(offset));
                let right = self.ya();
                let result = left.wrapping_sub(right);
                self.psw = (self.psw & !0x83)
                    | if left >= right { 1 } else { 0 }
                    | if result & 0x8000 != 0 { 0x80 } else { 0 }
                    | if result == 0 { 0x02 } else { 0 };
                self.tick(4);
            }
            0x4e => {
                let addr = self.fetch16();
                let value = self.read(addr);
                self.set_nz(self.a.wrapping_sub(value));
                self.write(addr, value & !self.a);
                self.tick(6);
            }
            0x0e => {
                let addr = self.fetch16();
                let value = self.read(addr);
                self.set_nz(self.a.wrapping_sub(value));
                self.write(addr, value | self.a);
                self.tick(6);
            }
            0xaa => {
                let (addr, bit) = self.membit();
                self.psw = (self.psw & !1) | ((self.read(addr) >> bit) & 1);
                self.tick(4);
            }
            0xca => {
                let (addr, bit) = self.membit();
                let mut value = self.read(addr);
                if self.psw & 1 != 0 {
                    value |= 1 << bit;
                } else {
                    value &= !(1 << bit);
                }
                self.write(addr, value);
                self.tick(6);
            }
            0xea => {
                let (addr, bit) = self.membit();
                let value = self.read(addr) ^ (1 << bit);
                self.write(addr, value);
                self.tick(5);
            }
            0x4a => {
                let (addr, bit) = self.membit();
                if (self.read(addr) >> bit) & 1 == 0 {
                    self.psw &= !1;
                }
                self.tick(4);
            }
            0x6a => {
                let (addr, bit) = self.membit();
                if (self.read(addr) >> bit) & 1 != 0 {
                    self.psw &= !1;
                }
                self.tick(4);
            }
            0x0a => {
                let (addr, bit) = self.membit();
                self.psw |= (self.read(addr) >> bit) & 1;
                self.tick(5);
            }
            0x2a => {
                let (addr, bit) = self.membit();
                self.psw |= !((self.read(addr) >> bit) & 1) & 1;
                self.tick(5);
            }
            0x8a => {
                let (addr, bit) = self.membit();
                self.psw ^= (self.read(addr) >> bit) & 1;
                self.tick(4);
            }
            _ => self.halt(self.pc.wrapping_sub(1), opcode),
        }
    }
}

impl Timer {
    fn new(period: u16) -> Self {
        Self {
            enabled: false,
            divider: 0,
            stage: 0,
            phase: 0,
            counter: 0,
            period,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spc::dump::SpcDump;

    fn blank() -> SpcCpu {
        let dump = SpcDump {
            song: String::new(),
            game: String::new(),
            seconds: None,
            pc: 0x0200,
            a: 0,
            x: 0,
            y: 0,
            psw: 0,
            sp: 0xef,
            ram: [0; 0x10000],
            dsp: [0; 128],
            ipl: IPL_ROM,
        };
        SpcCpu::from_dump(&dump)
    }

    #[test]
    fn runs_immediate_moves_and_a_taken_branch() {
        let mut cpu = blank();
        cpu.ram[0x0200] = 0xe8;
        cpu.ram[0x0201] = 0x2a;
        cpu.ram[0x0202] = 0xd0;
        cpu.ram[0x0203] = 0x02;
        cpu.ram[0x0204] = 0xff;
        cpu.ram[0x0206] = 0x8d;
        cpu.ram[0x0207] = 0x11;
        cpu.ram[0x0208] = 0xff;
        cpu.step();
        cpu.step();
        cpu.step();
        cpu.step();
        assert_eq!(cpu.a, 0x2a);
        assert_eq!(cpu.y, 0x11);
        assert!(cpu.halted);
    }

    #[test]
    fn copies_a_into_y() {
        let mut cpu = blank();
        cpu.ram[0x0200] = 0xe8;
        cpu.ram[0x0201] = 0x5a;
        cpu.ram[0x0202] = 0xfd;
        cpu.ram[0x0203] = 0xff;
        cpu.step();
        cpu.step();
        assert_eq!(cpu.a, 0x5a);
        assert_eq!(cpu.y, 0x5a);
    }

    #[test]
    fn advances_super_metroid_opening_when_the_dump_is_present() {
        let path = "/media/ari/HD/Music/spc-packs/Super Metroid (USA)/sm-15.spc";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let dump = crate::spc::dump::parse_spc(&bytes).unwrap();
        let mut cpu = SpcCpu::from_dump(&dump);
        let start = cpu.pc;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..20_000 {
            seen.insert(cpu.pc);
            cpu.step();
            if cpu.halted {
                break;
            }
        }
        assert_ne!(cpu.pc, start);
        assert!(seen.len() > 4, "CPU stayed in a tiny loop");
    }
}
