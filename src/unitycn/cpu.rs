//! A tiny x86-64 interpreter for the game's metadata decoder.
//!
//! The routine is generated code, not a normal function: it only touches its
//! arguments, a dispatch table, and a byte buffer. This interpreter implements
//! exactly the instruction subset that routine uses, with addresses modelled
//! as RVAs plus synthetic ranges for the payload, tables, and stack. It is a
//! decoder helper, not a general emulator.

use std::collections::HashMap;
use std::fmt;

use super::pe::Image;

/// Base of the synthetic stack.
pub(crate) const STACK_BASE: u64 = 0x4000_0000_00;
/// Base of the synthetic payload.
pub(crate) const PAYLOAD_BASE: u64 = 0x5000_0000_00;
const TABLE_A_BASE: u64 = PAYLOAD_BASE + 0x0100_0000;
const TABLE_B_BASE: u64 = TABLE_A_BASE + 0x100;
const STACK_POINTER: u64 = STACK_BASE + 0x4000;
const STEP_LIMIT: usize = 2_000_000;

/// Holds the static decoder tables between blocks.
#[derive(Debug)]
pub(crate) struct Cpu {
    table_a: [u8; 256],
    table_b: [u8; 64],
}

impl Cpu {
    pub(crate) fn new(table_a: &[u8], table_b: &[u8]) -> Result<Self, CpuError> {
        if table_a.len() != 256 || table_b.len() != 64 {
            return Err(CpuError::TableSize {
                table_a: table_a.len(),
                table_b: table_b.len(),
            });
        }
        let mut a = [0_u8; 256];
        a.copy_from_slice(table_a);
        let mut b = [0_u8; 64];
        b.copy_from_slice(table_b);
        Ok(Self {
            table_a: a,
            table_b: b,
        })
    }

    /// Run the decoder over one block of `payload`.
    pub(crate) fn run(
        &self,
        image: &Image<'_>,
        payload: &mut [u8],
        func_rva: u32,
        length: u64,
    ) -> Result<(), CpuError> {
        let mut machine = Machine::new(image, self.table_a, self.table_b, payload);
        machine.set_argument(length);
        machine.execute(func_rva)
    }
}

struct Machine<'img, 'data, 'p> {
    image: &'img Image<'data>,
    table_a: [u8; 256],
    table_b: [u8; 64],
    payload: &'p mut [u8],
    stack: HashMap<u64, u8>,
    regs: [u64; 16],
    zf: bool,
    cf: bool,
    offset: usize,
    rva: u32,
    steps: usize,
}

struct Rm {
    reg: usize,
    is_register: bool,
    index: usize,
    address: u64,
    raw: u8,
}

impl<'img, 'data, 'p> Machine<'img, 'data, 'p> {
    fn new(
        image: &'img Image<'data>,
        table_a: [u8; 256],
        table_b: [u8; 64],
        payload: &'p mut [u8],
    ) -> Self {
        let mut regs = [0_u64; 16];
        regs[1] = TABLE_B_BASE;
        regs[2] = 0x40;
        regs[4] = STACK_POINTER;
        regs[8] = TABLE_A_BASE;
        regs[9] = PAYLOAD_BASE;
        Self {
            image,
            table_a,
            table_b,
            payload,
            stack: HashMap::new(),
            regs,
            zf: false,
            cf: false,
            offset: 0,
            rva: 0,
            steps: 0,
        }
    }

    fn set_argument(&mut self, length: u64) {
        self.write(STACK_POINTER + 0x28, 8, length);
    }

    fn execute(&mut self, func_rva: u32) -> Result<(), CpuError> {
        self.offset = self
            .image
            .rva_to_offset(func_rva as u64)
            .ok_or(CpuError::BadJump { target: func_rva })?;
        self.rva = func_rva;
        loop {
            self.steps += 1;
            if self.steps > STEP_LIMIT {
                return Err(CpuError::StepLimit);
            }
            let start_offset = self.offset;
            let start_rva = self.rva;
            let mut opcode = self.fetch_u8()?;
            let mut rex = 0_u8;
            while (0x40..=0x4f).contains(&opcode) {
                rex = opcode;
                opcode = self.fetch_u8()?;
            }
            let rex_r = rex & 4 != 0;
            let rex_x = rex & 2 != 0;
            let rex_b = rex & 1 != 0;
            let size64 = rex & 8 != 0;
            let mut jumped = false;
            match opcode {
                0xc3 => return Ok(()),
                0x57 => {
                    self.regs[4] = self.regs[4].wrapping_sub(8);
                    let value = self.regs[7];
                    self.write(self.regs[4], 8, value);
                }
                0x5f => {
                    self.regs[7] = self.read(self.regs[4], 8);
                    self.regs[4] = self.regs[4].wrapping_add(8);
                }
                0x89 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.regs[rm.reg];
                    self.set_rm(&rm, if size64 { 8 } else { 4 }, value);
                }
                0x8b => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    self.regs[rm.reg] = self.rm_value(&rm, if size64 { 8 } else { 4 });
                }
                0x8d => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    self.regs[rm.reg] = rm.address;
                }
                0x88 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.regs[rm.reg];
                    self.set_rm(&rm, 1, value);
                }
                0x85 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, if size64 { 8 } else { 4 });
                    self.zf = ((self.regs[rm.reg] as u32) & (value as u32)) == 0;
                }
                0x3b => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, if size64 { 8 } else { 4 });
                    let left = self.regs[rm.reg] as u32;
                    let right = value as u32;
                    self.cf = left < right;
                    self.zf = left == right;
                }
                0x01 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value =
                        (self.rm_value(&rm, 4) as u32).wrapping_add(self.regs[rm.reg] as u32);
                    self.set_rm(&rm, if size64 { 8 } else { 4 }, u64::from(value));
                }
                0x33 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 4) as u32;
                    self.regs[rm.reg] = u64::from((self.regs[rm.reg] as u32) ^ value);
                    self.zf = self.regs[rm.reg] == 0;
                }
                0x03 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 4) as u32;
                    self.regs[rm.reg] = u64::from((self.regs[rm.reg] as u32).wrapping_add(value));
                }
                0x2b => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 4) as u32;
                    self.regs[rm.reg] = u64::from((self.regs[rm.reg] as u32).wrapping_sub(value));
                }
                0x05 => {
                    let immediate = self.fetch_i32()? as u32;
                    self.regs[0] = u64::from((self.regs[0] as u32).wrapping_add(immediate));
                }
                0x2d => {
                    let immediate = self.fetch_i32()? as u32;
                    self.regs[0] = u64::from((self.regs[0] as u32).wrapping_sub(immediate));
                }
                0x0a => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 1);
                    self.regs[rm.reg] = (self.regs[rm.reg] | value) & 0xff;
                }
                0x32 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 1);
                    self.regs[rm.reg] = (self.regs[rm.reg] ^ value) & 0xff;
                }
                0x2a => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 1);
                    self.regs[rm.reg] = self.regs[rm.reg].wrapping_sub(value) & 0xff;
                }
                0x28 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let value = self.rm_value(&rm, 1);
                    self.set_rm(&rm, 1, value.wrapping_sub(self.regs[rm.reg]) & 0xff);
                }
                0xd2 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let count = (self.regs[1] & 31) as u32;
                    let value = self.rm_value(&rm, 1) as u32;
                    let subopcode = (rm.raw >> 3) & 7;
                    let result = if subopcode == 4 {
                        (value << count) & 0xff
                    } else {
                        value >> count
                    };
                    self.set_rm(&rm, 1, u64::from(result));
                }
                0x80 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let immediate = self.fetch_u8()?;
                    let subopcode = rm.reg & 7;
                    let value = self.rm_value(&rm, 1) as u8;
                    let result = match subopcode {
                        0 => value.wrapping_add(immediate),
                        1 => value | immediate,
                        4 => value & immediate,
                        5 => value.wrapping_sub(immediate),
                        6 => value ^ immediate,
                        _ => value,
                    };
                    self.set_rm(&rm, 1, u64::from(result));
                }
                0x83 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let immediate = self.fetch_i8()? as i32 as u32;
                    let subopcode = rm.reg & 7;
                    let value = self.rm_value(&rm, 4) as u32;
                    let result = match subopcode {
                        0 => value.wrapping_add(immediate),
                        4 => value & immediate,
                        5 => value.wrapping_sub(immediate),
                        _ => value,
                    };
                    self.set_rm(&rm, 4, u64::from(result));
                }
                0xb8..=0xbf => {
                    let register = (opcode - 0xb8) as usize | if rex_b { 8 } else { 0 };
                    let immediate = self.fetch_u32()?;
                    self.regs[register] = u64::from(immediate);
                }
                0xe9 => {
                    let relative = self.fetch_i32()? as i64;
                    let target = next_rva(start_rva, self.offset, start_offset)
                        .wrapping_add(relative as u32);
                    self.jump(target, &mut jumped)?;
                }
                0xeb => {
                    let relative = self.fetch_i8()? as i64;
                    let target = next_rva(start_rva, self.offset, start_offset)
                        .wrapping_add(relative as i32 as u32);
                    self.jump(target, &mut jumped)?;
                }
                0xff => {
                    let group = (self.peek_u8()? >> 3) & 7;
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    match group {
                        4 => {
                            let target = self.rm_value(&rm, 8) as u32;
                            self.jump(target, &mut jumped)?;
                        }
                        0 => {
                            if rm.is_register {
                                self.regs[rm.index] =
                                    self.regs[rm.index].wrapping_add(1) & 0xffff_ffff;
                            }
                        }
                        1 => {
                            if rm.is_register {
                                self.regs[rm.index] =
                                    self.regs[rm.index].wrapping_sub(1) & 0xffff_ffff;
                            }
                        }
                        _ => {
                            return Err(CpuError::UnsupportedModRm {
                                opcode,
                                group,
                                rva: start_rva,
                            });
                        }
                    }
                }
                0xfe => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let group = (rm.raw >> 3) & 7;
                    let value = self.rm_value(&rm, 1) as u8;
                    let result = if group == 1 {
                        value.wrapping_sub(1)
                    } else {
                        value.wrapping_add(1)
                    };
                    self.set_rm(&rm, 1, u64::from(result));
                }
                0xf7 => {
                    let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                    let group = (rm.reg & 7) as u8;
                    if group != 6 {
                        return Err(CpuError::UnsupportedModRm {
                            opcode,
                            group,
                            rva: start_rva,
                        });
                    }
                    let divisor = self.rm_value(&rm, 4) as u32;
                    if divisor == 0 {
                        return Err(CpuError::DivideByZero);
                    }
                    let dividend =
                        (u64::from(self.regs[2] as u32) << 32) | u64::from(self.regs[0] as u32);
                    let divisor = u64::from(divisor);
                    self.regs[0] = u64::from((dividend / divisor) as u32);
                    self.regs[2] = u64::from((dividend % divisor) as u32);
                }
                0x0f => {
                    let second = self.fetch_u8()?;
                    match second {
                        0xb6 => {
                            let rm = self.modrm(rex_r, rex_x, rex_b, start_rva, start_offset)?;
                            self.regs[rm.reg] = self.rm_value(&rm, 1) & 0xff;
                        }
                        0x84 => {
                            let relative = self.fetch_i32()? as i64;
                            if self.zf {
                                let target = next_rva(start_rva, self.offset, start_offset)
                                    .wrapping_add(relative as u32);
                                self.jump(target, &mut jumped)?;
                            }
                        }
                        0x82 => {
                            let relative = self.fetch_i32()? as i64;
                            if self.cf {
                                let target = next_rva(start_rva, self.offset, start_offset)
                                    .wrapping_add(relative as u32);
                                self.jump(target, &mut jumped)?;
                            }
                        }
                        _ => {
                            return Err(CpuError::UnsupportedOpcode {
                                opcode: 0x0f,
                                second,
                                rva: start_rva,
                            });
                        }
                    }
                }
                _ => {
                    return Err(CpuError::UnsupportedOpcode {
                        opcode,
                        second: 0,
                        rva: start_rva,
                    });
                }
            }
            if !jumped {
                self.rva = next_rva(start_rva, self.offset, start_offset);
            }
        }
    }

    fn jump(&mut self, target: u32, jumped: &mut bool) -> Result<(), CpuError> {
        self.offset = self
            .image
            .rva_to_offset(target as u64)
            .ok_or(CpuError::BadJump { target })?;
        self.rva = target;
        *jumped = true;
        Ok(())
    }

    fn fetch_u8(&mut self) -> Result<u8, CpuError> {
        let byte = self
            .image
            .bytes()
            .get(self.offset)
            .copied()
            .ok_or(CpuError::Truncated { rva: self.rva })?;
        self.offset += 1;
        Ok(byte)
    }

    fn peek_u8(&self) -> Result<u8, CpuError> {
        self.image
            .bytes()
            .get(self.offset)
            .copied()
            .ok_or(CpuError::Truncated { rva: self.rva })
    }

    fn fetch_i8(&mut self) -> Result<i8, CpuError> {
        Ok(self.fetch_u8()? as i8)
    }

    fn fetch_u32(&mut self) -> Result<u32, CpuError> {
        let mut bytes = [0_u8; 4];
        for byte in &mut bytes {
            *byte = self.fetch_u8()?;
        }
        Ok(u32::from_le_bytes(bytes))
    }

    fn fetch_i32(&mut self) -> Result<i32, CpuError> {
        Ok(self.fetch_u32()? as i32)
    }

    fn modrm(
        &mut self,
        rex_r: bool,
        rex_x: bool,
        rex_b: bool,
        start_rva: u32,
        start_offset: usize,
    ) -> Result<Rm, CpuError> {
        let byte = self.fetch_u8()?;
        let mode = byte >> 6;
        let register = usize::from((byte >> 3) & 7) + if rex_r { 8 } else { 0 };
        let rm = byte & 7;
        if mode == 3 {
            return Ok(Rm {
                reg: register,
                is_register: true,
                index: usize::from(rm) + if rex_b { 8 } else { 0 },
                address: 0,
                raw: byte,
            });
        }

        let mut base = usize::from(rm) + if rex_b { 8 } else { 0 };
        let mut index_register = None;
        let mut scale = 1_u64;
        let mut displacement = 0_i64;
        let mut have_base = true;
        let mut rip_relative = false;
        if rm == 4 {
            let sib = self.fetch_u8()?;
            scale = 1_u64 << (sib >> 6);
            index_register = Some(usize::from((sib >> 3) & 7) + if rex_x { 8 } else { 0 });
            base = usize::from(sib & 7) + if rex_b { 8 } else { 0 };
            if sib & 7 == 5 && mode == 0 {
                displacement = i64::from(self.fetch_i32()?);
                have_base = false;
                rip_relative = true;
            }
        } else if rm == 5 && mode == 0 {
            displacement = i64::from(self.fetch_i32()?);
            have_base = false;
            rip_relative = true;
        }
        if mode == 1 {
            displacement = displacement.wrapping_add(i64::from(self.fetch_i8()?));
        } else if mode == 2 {
            displacement = displacement.wrapping_add(i64::from(self.fetch_i32()?));
        }

        let mut address = displacement as u64;
        if rip_relative {
            address =
                address.wrapping_add(u64::from(next_rva(start_rva, self.offset, start_offset)));
        }
        if have_base {
            address = address.wrapping_add(self.regs[base]);
        }
        if let Some(index) = index_register {
            if index != 4 {
                address = address.wrapping_add(self.regs[index].wrapping_mul(scale));
            }
        }
        Ok(Rm {
            reg: register,
            is_register: false,
            index: 0,
            address,
            raw: byte,
        })
    }

    fn rm_value(&self, rm: &Rm, size: usize) -> u64 {
        if rm.is_register {
            self.regs[rm.index]
        } else {
            self.read(rm.address, size)
        }
    }

    fn set_rm(&mut self, rm: &Rm, size: usize, value: u64) {
        if rm.is_register {
            self.regs[rm.index] = value;
        } else {
            self.write(rm.address, size, value);
        }
    }

    fn read_byte(&self, address: u64) -> u8 {
        if let Some(offset) = address
            .checked_sub(PAYLOAD_BASE)
            .and_then(|offset| usize::try_from(offset).ok())
        {
            if offset < self.payload.len() {
                return self.payload[offset];
            }
        }
        if let Some(offset) = address.checked_sub(TABLE_A_BASE) {
            if let Some(offset) = usize::try_from(offset).ok().filter(|at| *at < 256) {
                return self.table_a[offset];
            }
        }
        if let Some(offset) = address.checked_sub(TABLE_B_BASE) {
            if let Some(offset) = usize::try_from(offset).ok().filter(|at| *at < 64) {
                return self.table_b[offset];
            }
        }
        if address >= STACK_BASE {
            return *self.stack.get(&address).unwrap_or(&0);
        }
        self.image
            .rva_to_offset(address)
            .map(|offset| self.image.bytes()[offset])
            .unwrap_or(0)
    }

    fn write_byte(&mut self, address: u64, value: u8) {
        if let Some(offset) = address
            .checked_sub(PAYLOAD_BASE)
            .and_then(|offset| usize::try_from(offset).ok())
        {
            if offset < self.payload.len() {
                self.payload[offset] = value;
                return;
            }
        }
        if let Some(offset) = address.checked_sub(TABLE_A_BASE) {
            if let Some(offset) = usize::try_from(offset).ok().filter(|at| *at < 256) {
                self.table_a[offset] = value;
                return;
            }
        }
        if let Some(offset) = address.checked_sub(TABLE_B_BASE) {
            if let Some(offset) = usize::try_from(offset).ok().filter(|at| *at < 64) {
                self.table_b[offset] = value;
                return;
            }
        }
        if address >= STACK_BASE {
            self.stack.insert(address, value);
        }
    }

    fn read(&self, address: u64, size: usize) -> u64 {
        let mut value = 0_u64;
        for index in (0..size).rev() {
            value = value.wrapping_mul(256).wrapping_add(u64::from(
                self.read_byte(address.wrapping_add(index as u64)),
            ));
        }
        value
    }

    fn write(&mut self, address: u64, size: usize, value: u64) {
        for index in 0..size {
            self.write_byte(
                address.wrapping_add(index as u64),
                (value >> (index * 8)) as u8,
            );
        }
    }
}

fn next_rva(start_rva: u32, offset: usize, start_offset: usize) -> u32 {
    start_rva.wrapping_add((offset - start_offset) as u32)
}

/// The decoder routine could not be executed.
#[derive(Debug)]
pub(crate) enum CpuError {
    /// The supplied decoder tables have the wrong size.
    TableSize { table_a: usize, table_b: usize },
    /// An instruction pointer left the image.
    Truncated { rva: u32 },
    /// A jump left the image.
    BadJump { target: u32 },
    /// The routine used an instruction this interpreter does not implement.
    UnsupportedOpcode { opcode: u8, second: u8, rva: u32 },
    /// The routine used an unexpected ModRM group.
    UnsupportedModRm { opcode: u8, group: u8, rva: u32 },
    /// The routine divided by zero.
    DivideByZero,
    /// The routine ran past the instruction budget.
    StepLimit,
}

impl fmt::Display for CpuError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TableSize { table_a, table_b } => write!(
                formatter,
                "decoder tables are {table_a} and {table_b} bytes; expected 256 and 64"
            ),
            Self::Truncated { rva } => {
                write!(formatter, "decoder read past the image at RVA 0x{rva:x}")
            }
            Self::BadJump { target } => {
                write!(
                    formatter,
                    "decoder jumped outside the image to 0x{target:x}"
                )
            }
            Self::UnsupportedOpcode {
                opcode,
                second,
                rva,
            } => {
                if *second == 0 {
                    write!(
                        formatter,
                        "decoder used unsupported opcode 0x{opcode:02x} at RVA 0x{rva:x}"
                    )
                } else {
                    write!(
                        formatter,
                        "decoder used unsupported opcode 0x{opcode:02x} 0x{second:02x} at RVA 0x{rva:x}"
                    )
                }
            }
            Self::UnsupportedModRm { opcode, group, rva } => write!(
                formatter,
                "decoder used unsupported opcode 0x{opcode:02x} /{group} at RVA 0x{rva:x}"
            ),
            Self::DivideByZero => formatter.write_str("decoder divided by zero"),
            Self::StepLimit => formatter.write_str("decoder exceeded its instruction budget"),
        }
    }
}

impl std::error::Error for CpuError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_wrong_table_sizes() {
        let error = Cpu::new(&[0; 255], &[0; 64]).expect_err("short table");
        assert!(matches!(error, CpuError::TableSize { .. }));
    }
}
