//! The bus as lifted code sees it (see [`Port`]).
use crate::rt::{Bus, Cpu, Mem};

/// The bus as lifted code uses it: main RAM and DTCM accesses go straight to memory when the bus
/// allows it ([`Bus::ram_window`]), everything else through the bus. Same results, same order: a RAM
/// access has no other effect on the machine.
pub struct Port<'a> {
    bus: &'a mut dyn Bus,
    hw: *mut crate::ds_mem::Bus,
}

impl<'a> Port<'a> {
    #[inline]
    pub fn new(bus: &'a mut dyn Bus) -> Self {
        let hw = bus.ram_window().cast::<crate::ds_mem::Bus>();
        Port { bus, hw }
    }
}

impl Mem for Port<'_> {
    #[inline(never)]
    fn r8(&mut self, a: u32) -> u8 {
        if !self.hw.is_null() {
            if let Some(v) = unsafe { (*self.hw).ram_read(a, 1) } {
                return v as u8;
            }
        }
        self.bus.r8(a)
    }
    #[inline(never)]
    fn r16(&mut self, a: u32) -> u16 {
        if !self.hw.is_null() {
            if let Some(v) = unsafe { (*self.hw).ram_read(a & !1, 2) } {
                return v as u16;
            }
        }
        self.bus.r16(a)
    }
    #[inline(never)]
    fn r32(&mut self, a: u32) -> u32 {
        if !self.hw.is_null() {
            if let Some(v) = unsafe { (*self.hw).ram_read(a & !3, 4) } {
                return v;
            }
        }
        self.bus.r32(a)
    }
    #[inline(never)]
    fn w8(&mut self, a: u32, v: u8) {
        if self.hw.is_null() || !unsafe { (*self.hw).ram_write(a, 1, v as u32) } {
            self.bus.w8(a, v)
        }
    }
    #[inline(never)]
    fn w16(&mut self, a: u32, v: u16) {
        if self.hw.is_null() || !unsafe { (*self.hw).ram_write(a & !1, 2, v as u32) } {
            self.bus.w16(a, v)
        }
    }
    #[inline(never)]
    fn w32(&mut self, a: u32, v: u32) {
        if self.hw.is_null() || !unsafe { (*self.hw).ram_write(a & !3, 4, v) } {
            self.bus.w32(a, v)
        }
    }
}

/// The bus calls, also callable where generated code has not imported [`Bus`] (as on a `dyn Bus`).
impl Port<'_> {
    #[inline]
    pub fn can_suspend(&self) -> bool { self.bus.can_suspend() }
    #[inline]
    pub fn call(&mut self, c: &mut Cpu, target: u32, ret: u32) -> u32 { self.bus.call(c, target, ret) }
    #[inline]
    pub fn call_quiet(&mut self, c: &mut Cpu, target: u32, ret: u32) -> u32 { self.bus.call_quiet(c, target, ret) }
    #[inline]
    pub fn swi(&mut self, c: &mut Cpu, n: u32) { self.bus.swi(c, n) }
    #[inline]
    pub fn mrc(&mut self, c: &mut Cpu, cp: u8, op1: u8, crn: u8, crm: u8, op2: u8) -> u32 { self.bus.mrc(c, cp, op1, crn, crm, op2) }
    #[inline]
    pub fn mcr(&mut self, c: &mut Cpu, cp: u8, op1: u8, crn: u8, crm: u8, op2: u8, v: u32) { self.bus.mcr(c, cp, op1, crn, crm, op2, v) }
    #[inline]
    pub fn slice_end(&mut self, c: &mut Cpu, pc: u32, cost: u32) -> bool { self.bus.slice_end(c, pc, cost) }
    #[inline]
    pub fn dispatch_due(&mut self) -> bool { self.bus.dispatch_due() }
    #[inline]
    pub fn dispatch_point(&mut self, c: &mut Cpu, pc: u32) { self.bus.dispatch_point(c, pc) }
}

impl Bus for Port<'_> {
    #[inline]
    fn dispatch_due(&mut self) -> bool { self.bus.dispatch_due() }
    fn dispatch_point(&mut self, c: &mut Cpu, pc: u32) { self.bus.dispatch_point(c, pc) }
    fn can_suspend(&self) -> bool { self.bus.can_suspend() }
    fn ram_window(&mut self) -> *mut () { self.hw.cast() }
    #[inline]
    fn call(&mut self, c: &mut Cpu, target: u32, ret: u32) -> u32 { self.bus.call(c, target, ret) }
    #[inline]
    fn call_quiet(&mut self, c: &mut Cpu, target: u32, ret: u32) -> u32 { self.bus.call_quiet(c, target, ret) }
    #[inline]
    fn swi(&mut self, c: &mut Cpu, n: u32) { self.bus.swi(c, n) }
    #[inline]
    fn mrc(&mut self, c: &mut Cpu, cp: u8, op1: u8, crn: u8, crm: u8, op2: u8) -> u32 { self.bus.mrc(c, cp, op1, crn, crm, op2) }
    #[inline]
    fn mcr(&mut self, c: &mut Cpu, cp: u8, op1: u8, crn: u8, crm: u8, op2: u8, v: u32) { self.bus.mcr(c, cp, op1, crn, crm, op2, v) }
    #[inline]
    fn slice_end(&mut self, c: &mut Cpu, pc: u32, cost: u32) -> bool { self.bus.slice_end(c, pc, cost) }
}


/// Dispatch points in direct code (`c.dispatch_point(m, callee, sp, lr)`): where a call used to pass the
/// dispatcher, a slice that is due ends here, with `sp` and `lr` (and the flags) where the IRQ entry reads
/// them; the caller's register file is put back afterwards.
impl Cpu {
    #[inline(always)]
    pub fn dispatch_point(&mut self, m: &mut Port, callee: u32, sp: u32, lr: u32) {
        if m.dispatch_due() {
            self.dispatch_now(m, callee, sp, lr, None);
        }
    }

    /// [`Cpu::dispatch_point`] in a function that keeps the flags in locals: they are written back first.
    #[inline(always)]
    pub fn dispatch_point_with_flags(&mut self, m: &mut Port, callee: u32, sp: u32, lr: u32, flags: [bool; 4]) {
        if m.dispatch_due() {
            self.dispatch_now(m, callee, sp, lr, Some(flags));
        }
    }

    #[cold]
    #[inline(never)]
    fn dispatch_now(&mut self, m: &mut Port, callee: u32, sp: u32, lr: u32, flags: Option<[bool; 4]>) {
        let outer = self.r;
        self.r[13] = sp;
        self.r[14] = lr;
        if let Some([n, z, c, v]) = flags {
            (self.n, self.z, self.c, self.v) = (n, z, c, v);
        }
        m.dispatch_point(self, callee);
        self.r = outer;
    }
}
