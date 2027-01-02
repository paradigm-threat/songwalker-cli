//! Official 6502 interpreter for NSF note logging.

pub struct Cpu {
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub sp: u8,
    pub pc: u16,
    pub p: u8,
    pub cycles: u64,
    pub halted: bool,
    pub halt_pc: u16,
    pub halt_opcode: u8,
}

const C: u8 = 0x01;
const Z: u8 = 0x02;
const I: u8 = 0x04;
const D: u8 = 0x08;
const B: u8 = 0x10;
const U: u8 = 0x20;
const V: u8 = 0x40;
const N: u8 = 0x80;

impl Cpu {
    pub fn new(pc: u16) -> Self {
        Self {
            a: 0,
            x: 0,
            y: 0,
            sp: 0xfd,
            pc,
            p: U | I,
            cycles: 0,
            halted: false,
            halt_pc: pc,
            halt_opcode: 0,
        }
    }

    pub fn write_return(&mut self) {}

    pub fn step(&mut self, bus: &mut impl Bus) {
        if self.halted {
            return;
        }
        let opcode = self.fetch(bus);
        self.exec(opcode, bus);
        self.cycles = self.cycles.saturating_add(2);
    }

    fn halt(&mut self, opcode: u8) {
        self.halted = true;
        self.halt_opcode = opcode;
        self.halt_pc = self.pc.wrapping_sub(1);
    }

    fn fetch(&mut self, bus: &mut impl Bus) -> u8 {
        let value = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn fetch16(&mut self, bus: &mut impl Bus) -> u16 {
        let lo = self.fetch(bus) as u16;
        let hi = self.fetch(bus) as u16;
        lo | (hi << 8)
    }

    fn push(&mut self, bus: &mut impl Bus, value: u8) {
        bus.write(0x0100 | u16::from(self.sp), value);
        self.sp = self.sp.wrapping_sub(1);
    }

    fn pop(&mut self, bus: &mut impl Bus) -> u8 {
        self.sp = self.sp.wrapping_add(1);
        bus.read(0x0100 | u16::from(self.sp))
    }

    fn set_zn(&mut self, value: u8) {
        self.p = (self.p & !(Z | N)) | if value == 0 { Z } else { 0 } | (value & N);
    }

    fn branch(&mut self, bus: &mut impl Bus, take: bool) {
        let offset = self.fetch(bus) as i8;
        if take {
            self.pc = self.pc.wrapping_add(offset as u16);
        }
    }

    fn addr(&mut self, mode: Mode, bus: &mut impl Bus) -> u16 {
        match mode {
            Mode::Imm => {
                let pc = self.pc;
                self.pc = self.pc.wrapping_add(1);
                pc
            }
            Mode::Zp => u16::from(self.fetch(bus)),
            Mode::Zpx => u16::from(self.fetch(bus).wrapping_add(self.x)),
            Mode::Zpy => u16::from(self.fetch(bus).wrapping_add(self.y)),
            Mode::Abs => self.fetch16(bus),
            Mode::Absx => self.fetch16(bus).wrapping_add(u16::from(self.x)),
            Mode::Absy => self.fetch16(bus).wrapping_add(u16::from(self.y)),
            Mode::Indx => {
                let base = self.fetch(bus).wrapping_add(self.x);
                let lo = bus.read(u16::from(base)) as u16;
                let hi = bus.read(u16::from(base.wrapping_add(1))) as u16;
                lo | (hi << 8)
            }
            Mode::Indy => {
                let base = self.fetch(bus);
                let lo = bus.read(u16::from(base)) as u16;
                let hi = bus.read(u16::from(base.wrapping_add(1))) as u16;
                (lo | (hi << 8)).wrapping_add(u16::from(self.y))
            }
            Mode::Acc | Mode::Imp => 0,
        }
    }

    fn exec(&mut self, opcode: u8, bus: &mut impl Bus) {
        match opcode {
            0x00 => {
                self.pc = self.pc.wrapping_add(1);
                self.push(bus, (self.pc >> 8) as u8);
                self.push(bus, self.pc as u8);
                self.push(bus, self.p | B | U);
                self.p |= I;
                let lo = bus.read(0xfffe) as u16;
                let hi = bus.read(0xffff) as u16;
                self.pc = lo | (hi << 8);
            }
            0xea => {}
            0x78 => self.p |= I,
            0x58 => self.p &= !I,
            0x18 => self.p &= !C,
            0x38 => self.p |= C,
            0xb8 => self.p &= !V,
            0xd8 => self.p &= !D,
            0xf8 => self.p |= D,
            0x48 => self.push(bus, self.a),
            0x08 => self.push(bus, self.p | B | U),
            0x68 => {
                self.a = self.pop(bus);
                self.set_zn(self.a);
            }
            0x28 => self.p = (self.pop(bus) & !B) | U,
            0x4c => self.pc = self.fetch16(bus),
            0x6c => {
                let addr = self.fetch16(bus);
                let lo = bus.read(addr) as u16;
                let hi_addr = (addr & 0xff00) | u16::from((addr as u8).wrapping_add(1));
                let hi = bus.read(hi_addr) as u16;
                self.pc = lo | (hi << 8);
            }
            0x20 => {
                let target = self.fetch16(bus);
                let ret = self.pc.wrapping_sub(1);
                self.push(bus, (ret >> 8) as u8);
                self.push(bus, ret as u8);
                self.pc = target;
            }
            0x60 => {
                let lo = self.pop(bus) as u16;
                let hi = self.pop(bus) as u16;
                self.pc = (lo | (hi << 8)).wrapping_add(1);
            }
            0x40 => {
                self.p = (self.pop(bus) & !B) | U;
                let lo = self.pop(bus) as u16;
                let hi = self.pop(bus) as u16;
                self.pc = lo | (hi << 8);
            }
            0x10 => self.branch(bus, self.p & N == 0),
            0x30 => self.branch(bus, self.p & N != 0),
            0x50 => self.branch(bus, self.p & V == 0),
            0x70 => self.branch(bus, self.p & V != 0),
            0x90 => self.branch(bus, self.p & C == 0),
            0xb0 => self.branch(bus, self.p & C != 0),
            0xd0 => self.branch(bus, self.p & Z == 0),
            0xf0 => self.branch(bus, self.p & Z != 0),
            0xa9 => self.lda(Mode::Imm, bus),
            0xa5 => self.lda(Mode::Zp, bus),
            0xb5 => self.lda(Mode::Zpx, bus),
            0xad => self.lda(Mode::Abs, bus),
            0xbd => self.lda(Mode::Absx, bus),
            0xb9 => self.lda(Mode::Absy, bus),
            0xa1 => self.lda(Mode::Indx, bus),
            0xb1 => self.lda(Mode::Indy, bus),
            0xa2 => self.ldx(Mode::Imm, bus),
            0xa6 => self.ldx(Mode::Zp, bus),
            0xb6 => self.ldx(Mode::Zpy, bus),
            0xae => self.ldx(Mode::Abs, bus),
            0xbe => self.ldx(Mode::Absy, bus),
            0xa0 => self.ldy(Mode::Imm, bus),
            0xa4 => self.ldy(Mode::Zp, bus),
            0xb4 => self.ldy(Mode::Zpx, bus),
            0xac => self.ldy(Mode::Abs, bus),
            0xbc => self.ldy(Mode::Absx, bus),
            0x85 => self.store(Mode::Zp, bus, self.a),
            0x95 => self.store(Mode::Zpx, bus, self.a),
            0x8d => self.store(Mode::Abs, bus, self.a),
            0x9d => self.store(Mode::Absx, bus, self.a),
            0x99 => self.store(Mode::Absy, bus, self.a),
            0x81 => self.store(Mode::Indx, bus, self.a),
            0x91 => self.store(Mode::Indy, bus, self.a),
            0x86 => self.store(Mode::Zp, bus, self.x),
            0x96 => self.store(Mode::Zpy, bus, self.x),
            0x8e => self.store(Mode::Abs, bus, self.x),
            0x84 => self.store(Mode::Zp, bus, self.y),
            0x94 => self.store(Mode::Zpx, bus, self.y),
            0x8c => self.store(Mode::Abs, bus, self.y),
            0xaa => {
                self.x = self.a;
                self.set_zn(self.x);
            }
            0xa8 => {
                self.y = self.a;
                self.set_zn(self.y);
            }
            0x8a => {
                self.a = self.x;
                self.set_zn(self.a);
            }
            0x98 => {
                self.a = self.y;
                self.set_zn(self.a);
            }
            0xba => {
                self.x = self.sp;
                self.set_zn(self.x);
            }
            0x9a => self.sp = self.x,
            0xe8 => {
                self.x = self.x.wrapping_add(1);
                self.set_zn(self.x);
            }
            0xc8 => {
                self.y = self.y.wrapping_add(1);
                self.set_zn(self.y);
            }
            0xca => {
                self.x = self.x.wrapping_sub(1);
                self.set_zn(self.x);
            }
            0x88 => {
                self.y = self.y.wrapping_sub(1);
                self.set_zn(self.y);
            }
            0x69 => self.adc(Mode::Imm, bus),
            0x65 => self.adc(Mode::Zp, bus),
            0x75 => self.adc(Mode::Zpx, bus),
            0x6d => self.adc(Mode::Abs, bus),
            0x7d => self.adc(Mode::Absx, bus),
            0x79 => self.adc(Mode::Absy, bus),
            0x61 => self.adc(Mode::Indx, bus),
            0x71 => self.adc(Mode::Indy, bus),
            0xe9 | 0xeb => self.sbc(Mode::Imm, bus),
            0xe5 => self.sbc(Mode::Zp, bus),
            0xf5 => self.sbc(Mode::Zpx, bus),
            0xed => self.sbc(Mode::Abs, bus),
            0xfd => self.sbc(Mode::Absx, bus),
            0xf9 => self.sbc(Mode::Absy, bus),
            0xe1 => self.sbc(Mode::Indx, bus),
            0xf1 => self.sbc(Mode::Indy, bus),
            0x29 => self.logic(Mode::Imm, bus, |a, b| a & b),
            0x25 => self.logic(Mode::Zp, bus, |a, b| a & b),
            0x35 => self.logic(Mode::Zpx, bus, |a, b| a & b),
            0x2d => self.logic(Mode::Abs, bus, |a, b| a & b),
            0x3d => self.logic(Mode::Absx, bus, |a, b| a & b),
            0x39 => self.logic(Mode::Absy, bus, |a, b| a & b),
            0x21 => self.logic(Mode::Indx, bus, |a, b| a & b),
            0x31 => self.logic(Mode::Indy, bus, |a, b| a & b),
            0x09 => self.logic(Mode::Imm, bus, |a, b| a | b),
            0x05 => self.logic(Mode::Zp, bus, |a, b| a | b),
            0x15 => self.logic(Mode::Zpx, bus, |a, b| a | b),
            0x0d => self.logic(Mode::Abs, bus, |a, b| a | b),
            0x1d => self.logic(Mode::Absx, bus, |a, b| a | b),
            0x19 => self.logic(Mode::Absy, bus, |a, b| a | b),
            0x01 => self.logic(Mode::Indx, bus, |a, b| a | b),
            0x11 => self.logic(Mode::Indy, bus, |a, b| a | b),
            0x49 => self.logic(Mode::Imm, bus, |a, b| a ^ b),
            0x45 => self.logic(Mode::Zp, bus, |a, b| a ^ b),
            0x55 => self.logic(Mode::Zpx, bus, |a, b| a ^ b),
            0x4d => self.logic(Mode::Abs, bus, |a, b| a ^ b),
            0x5d => self.logic(Mode::Absx, bus, |a, b| a ^ b),
            0x59 => self.logic(Mode::Absy, bus, |a, b| a ^ b),
            0x41 => self.logic(Mode::Indx, bus, |a, b| a ^ b),
            0x51 => self.logic(Mode::Indy, bus, |a, b| a ^ b),
            0xc9 => self.compare(Mode::Imm, bus, self.a),
            0xc5 => self.compare(Mode::Zp, bus, self.a),
            0xd5 => self.compare(Mode::Zpx, bus, self.a),
            0xcd => self.compare(Mode::Abs, bus, self.a),
            0xdd => self.compare(Mode::Absx, bus, self.a),
            0xd9 => self.compare(Mode::Absy, bus, self.a),
            0xc1 => self.compare(Mode::Indx, bus, self.a),
            0xd1 => self.compare(Mode::Indy, bus, self.a),
            0xe0 => self.compare(Mode::Imm, bus, self.x),
            0xe4 => self.compare(Mode::Zp, bus, self.x),
            0xec => self.compare(Mode::Abs, bus, self.x),
            0xc0 => self.compare(Mode::Imm, bus, self.y),
            0xc4 => self.compare(Mode::Zp, bus, self.y),
            0xcc => self.compare(Mode::Abs, bus, self.y),
            0x24 => self.bit(Mode::Zp, bus),
            0x2c => self.bit(Mode::Abs, bus),
            0x0a => self.shift_acc(bus, true, false),
            0x4a => self.shift_acc(bus, false, false),
            0x2a => self.shift_acc(bus, true, true),
            0x6a => self.shift_acc(bus, false, true),
            0x06 => self.shift(Mode::Zp, bus, Shift::Asl),
            0x16 => self.shift(Mode::Zpx, bus, Shift::Asl),
            0x0e => self.shift(Mode::Abs, bus, Shift::Asl),
            0x1e => self.shift(Mode::Absx, bus, Shift::Asl),
            0x46 => self.shift(Mode::Zp, bus, Shift::Lsr),
            0x56 => self.shift(Mode::Zpx, bus, Shift::Lsr),
            0x4e => self.shift(Mode::Abs, bus, Shift::Lsr),
            0x5e => self.shift(Mode::Absx, bus, Shift::Lsr),
            0x26 => self.shift(Mode::Zp, bus, Shift::Rol),
            0x36 => self.shift(Mode::Zpx, bus, Shift::Rol),
            0x2e => self.shift(Mode::Abs, bus, Shift::Rol),
            0x3e => self.shift(Mode::Absx, bus, Shift::Rol),
            0x66 => self.shift(Mode::Zp, bus, Shift::Ror),
            0x76 => self.shift(Mode::Zpx, bus, Shift::Ror),
            0x6e => self.shift(Mode::Abs, bus, Shift::Ror),
            0x7e => self.shift(Mode::Absx, bus, Shift::Ror),
            0xe6 => self.inc(Mode::Zp, bus, 1),
            0xf6 => self.inc(Mode::Zpx, bus, 1),
            0xee => self.inc(Mode::Abs, bus, 1),
            0xfe => self.inc(Mode::Absx, bus, 1),
            0xc6 => self.inc(Mode::Zp, bus, -1),
            0xd6 => self.inc(Mode::Zpx, bus, -1),
            0xce => self.inc(Mode::Abs, bus, -1),
            0xde => self.inc(Mode::Absx, bus, -1),
            other => self.halt(other),
        }
    }

    fn lda(&mut self, mode: Mode, bus: &mut impl Bus) {
        let addr = self.addr(mode, bus);
        self.a = bus.read(addr);
        self.set_zn(self.a);
    }
    fn ldx(&mut self, mode: Mode, bus: &mut impl Bus) {
        let addr = self.addr(mode, bus);
        self.x = bus.read(addr);
        self.set_zn(self.x);
    }
    fn ldy(&mut self, mode: Mode, bus: &mut impl Bus) {
        let addr = self.addr(mode, bus);
        self.y = bus.read(addr);
        self.set_zn(self.y);
    }
    fn store(&mut self, mode: Mode, bus: &mut impl Bus, value: u8) {
        let addr = self.addr(mode, bus);
        bus.write(addr, value);
    }
    fn logic(&mut self, mode: Mode, bus: &mut impl Bus, op: impl Fn(u8, u8) -> u8) {
        let addr = self.addr(mode, bus);
        self.a = op(self.a, bus.read(addr));
        self.set_zn(self.a);
    }
    fn compare(&mut self, mode: Mode, bus: &mut impl Bus, register: u8) {
        let addr = self.addr(mode, bus);
        let value = bus.read(addr);
        let result = register.wrapping_sub(value);
        self.p = (self.p & !C) | if register >= value { C } else { 0 };
        self.set_zn(result);
    }
    fn bit(&mut self, mode: Mode, bus: &mut impl Bus) {
        let addr = self.addr(mode, bus);
        let value = bus.read(addr);
        self.p = (self.p & !(Z | V | N))
            | if self.a & value == 0 { Z } else { 0 }
            | (value & (V | N));
    }
    fn adc(&mut self, mode: Mode, bus: &mut impl Bus) {
        let addr = self.addr(mode, bus);
        self.add(bus.read(addr));
    }
    fn sbc(&mut self, mode: Mode, bus: &mut impl Bus) {
        let addr = self.addr(mode, bus);
        self.add(!bus.read(addr));
    }
    fn add(&mut self, value: u8) {
        let carry = u16::from(self.p & C);
        let sum = u16::from(self.a) + u16::from(value) + carry;
        let result = sum as u8;
        self.p = (self.p & !(C | V))
            | if sum > 0xff { C } else { 0 }
            | if (self.a ^ result) & (value ^ result) & 0x80 != 0 {
                V
            } else {
                0
            };
        self.a = result;
        self.set_zn(self.a);
    }
    fn shift_acc(&mut self, _bus: &mut impl Bus, left: bool, rotate: bool) {
        self.a = self.shift_value(self.a, left, rotate);
    }
    fn shift(&mut self, mode: Mode, bus: &mut impl Bus, kind: Shift) {
        let addr = self.addr(mode, bus);
        let value = bus.read(addr);
        let (left, rotate) = match kind {
            Shift::Asl => (true, false),
            Shift::Lsr => (false, false),
            Shift::Rol => (true, true),
            Shift::Ror => (false, true),
        };
        bus.write(addr, self.shift_value(value, left, rotate));
    }
    fn shift_value(&mut self, value: u8, left: bool, rotate: bool) -> u8 {
        let carry_in = if rotate && self.p & C != 0 { 1 } else { 0 };
        let (result, carry) = if left {
            (value << 1 | carry_in, value & 0x80 != 0)
        } else {
            (value >> 1 | (carry_in << 7), value & 1 != 0)
        };
        self.p = (self.p & !C) | if carry { C } else { 0 };
        self.set_zn(result);
        result
    }
    fn inc(&mut self, mode: Mode, bus: &mut impl Bus, delta: i8) {
        let addr = self.addr(mode, bus);
        let value = bus.read(addr).wrapping_add(delta as u8);
        bus.write(addr, value);
        self.set_zn(value);
    }
}

enum Mode {
    Imp,
    Acc,
    Imm,
    Zp,
    Zpx,
    Zpy,
    Abs,
    Absx,
    Absy,
    Indx,
    Indy,
}

enum Shift {
    Asl,
    Lsr,
    Rol,
    Ror,
}

pub trait Bus {
    fn read(&mut self, addr: u16) -> u8;
    fn write(&mut self, addr: u16, value: u8);
}
