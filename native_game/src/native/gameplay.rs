//! Readable kart physics and the adapter for calling it from the lifted game.

use super::{Native, enter, math::Fx32, ret};
use crate::rt::{self, Bus, Cpu};

const BOUNCING: u32 = 1 << 2;
const CLEAR_ON_LANDING: u32 = BOUNCING | (1 << 11);
const EXTRA_COAST_DRAG: Fx32 = 0xe66;
const SPEED_LIMIT_DECAY: Fx32 = 0xf37;

/// Apply the bounce impulse to the kart's main vertical speed.
pub fn add_bounce_to_vertical_speed(speed: Fx32, bounce_velocity: Fx32) -> Fx32 {
    speed.wrapping_add(bounce_velocity)
}

/// Scale the forward speed by the active friction factors, in game update order.
pub fn apply_coast_friction(speed: Fx32, coast_friction: Option<Fx32>, extra_drag: bool) -> Fx32 {
    let speed = coast_friction.map_or(speed, |factor| scaled_speed(fixed_product(speed, factor)));
    if extra_drag {
        scaled_speed(fixed_product(speed, EXTRA_COAST_DRAG))
    } else {
        speed
    }
}

/// Raise the speed limit immediately, or decay a higher limit towards the target.
pub fn ease_speed_limit(current: Fx32, target: Fx32) -> Fx32 {
    if current > target {
        scaled_speed(fixed_product(current, SPEED_LIMIT_DECAY)).max(target)
    } else {
        target
    }
}

fn fixed_product(speed: Fx32, factor: Fx32) -> i64 {
    i64::from(speed) * i64::from(factor)
}

fn scaled_speed(product: i64) -> Fx32 {
    (product >> 12) as Fx32
}

/// The vertical motion of a bouncing kart. Values use signed 20.12 fixed point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BounceState {
    pub active: bool,
    pub height: Fx32,
    pub vertical_speed: Fx32,
    pub vertical_acceleration: Fx32,
}

impl BounceState {
    /// Advance the bounce by one physics tick. Landing clears the height and speed.
    pub fn tick(&mut self) {
        if self.active && advance_bounce(self).landed() {
            finish_bounce(self);
            self.active = false;
        }
    }
}

trait BounceKart {
    fn acceleration(&mut self) -> Fx32;
    fn vertical_speed(&mut self) -> Fx32;
    fn set_vertical_speed(&mut self, speed: Fx32);
    fn height(&mut self) -> Fx32;
    fn set_height(&mut self, height: Fx32);
}

impl BounceKart for BounceState {
    fn acceleration(&mut self) -> Fx32 {
        self.vertical_acceleration
    }
    fn vertical_speed(&mut self) -> Fx32 {
        self.vertical_speed
    }
    fn set_vertical_speed(&mut self, speed: Fx32) {
        self.vertical_speed = speed;
    }
    fn height(&mut self) -> Fx32 {
        self.height
    }
    fn set_height(&mut self, height: Fx32) {
        self.height = height;
    }
}

struct BounceStep {
    previous_height: Fx32,
    height: Fx32,
}

impl BounceStep {
    fn landed(&self) -> bool {
        self.height < 0
    }
}

fn advance_bounce(kart: &mut impl BounceKart) -> BounceStep {
    let speed = add_bounce_to_vertical_speed(kart.vertical_speed(), kart.acceleration());
    kart.set_vertical_speed(speed);
    let previous_height = kart.height();
    let height = previous_height.wrapping_add(kart.vertical_speed());
    kart.set_height(height);
    BounceStep {
        previous_height,
        height: kart.height(),
    }
}

fn finish_bounce(kart: &mut impl BounceKart) {
    kart.set_height(0);
    kart.set_vertical_speed(0);
}

const BOUNCE_ENTRY: u32 = 0x01ff_9c40;
const ADVANCE_BLOCK: u32 = 0x01ff_9c4c;
const LANDING_BLOCK: u32 = 0x01ff_9c78;

struct GuestKart<'a> {
    address: u32,
    bus: &'a mut dyn Bus,
}

impl GuestKart<'_> {
    fn read(&mut self, offset: u32) -> u32 {
        rt::ldr(self.bus, self.address.wrapping_add(offset))
    }

    fn write(&mut self, offset: u32, value: u32) {
        rt::str_(self.bus, self.address.wrapping_add(offset), value);
    }

    fn movement_flags(&mut self) -> u32 {
        self.read(0x44)
    }
    fn set_movement_flags(&mut self, flags: u32) {
        self.write(0x44, flags);
    }

    fn save_return_address(&mut self, cpu: &mut Cpu) {
        rt::str_(self.bus, cpu.r[13].wrapping_sub(4), cpu.r[14]);
        cpu.r[13] = cpu.r[13].wrapping_sub(8);
    }

    fn restore_return_address(&mut self, cpu: &mut Cpu) {
        cpu.r[14] = self.bus.r32(cpu.r[13].wrapping_add(4) & !3);
        cpu.r[13] = cpu.r[13].wrapping_add(8);
    }
}

impl BounceKart for GuestKart<'_> {
    fn acceleration(&mut self) -> Fx32 {
        self.read(0xc8) as Fx32
    }
    fn vertical_speed(&mut self) -> Fx32 {
        self.read(0x2b8) as Fx32
    }
    fn set_vertical_speed(&mut self, speed: Fx32) {
        self.write(0x2b8, speed as u32);
    }
    fn height(&mut self) -> Fx32 {
        self.read(0x2bc) as Fx32
    }
    fn set_height(&mut self, height: Fx32) {
        self.write(0x2bc, height as u32);
    }
}

fn update_bounce_block(c: &mut Cpu, bus: &mut dyn Bus, pc: u32) -> u32 {
    if !enter(c, pc, 3) {
        return rt::BUDGET_EXHAUSTED;
    }

    let mut kart = GuestKart {
        address: c.r[0],
        bus,
    };
    c.r[1] = kart.movement_flags() & BOUNCING;
    rt::set_nz(c, c.r[1]);
    if c.z {
        return ret(c);
    }

    // Exact builds can yield at either original block boundary. The dispatcher will
    // resume with lifted code at that PC, using the register values written so far.
    if !enter(c, ADVANCE_BLOCK, 11) {
        return rt::BUDGET_EXHAUSTED;
    }
    let step = advance_bounce(&mut kart);
    c.r[1] = step.height as u32;
    c.r[2] = step.previous_height as u32;
    rt::subs(c, c.r[1], 0);
    if !step.landed() {
        return ret(c);
    }

    if !enter(c, LANDING_BLOCK, 8) {
        return rt::BUDGET_EXHAUSTED;
    }
    finish_bounce(&mut kart);
    c.r[2] = kart.movement_flags();
    c.r[1] = c.r[2] & !CLEAR_ON_LANDING;
    kart.set_movement_flags(c.r[1]);
    ret(c)
}

fn add_bounce_to_speed_block(c: &mut Cpu, bus: &mut dyn Bus, pc: u32) -> u32 {
    if !enter(c, pc, 5) {
        return rt::BUDGET_EXHAUSTED;
    }
    let mut kart = GuestKart {
        address: c.r[0],
        bus,
    };
    c.r[2] = kart.read(0x260);
    c.r[1] = add_bounce_to_vertical_speed(c.r[2] as Fx32, kart.acceleration()) as u32;
    kart.write(0x260, c.r[1]);
    ret(c)
}

fn apply_coast_friction_block(c: &mut Cpu, bus: &mut dyn Bus, pc: u32) -> u32 {
    const MOVEMENT_COAST_FRICTION: u32 = 0x400;
    const APPLY_EXTRA_DRAG: u32 = 0x2000;
    const FORWARD_SPEED: u32 = 0x2a8;

    if !enter(c, pc, 5) {
        return rt::BUDGET_EXHAUSTED;
    }
    let mut kart = GuestKart {
        address: c.r[0],
        bus,
    };
    kart.save_return_address(c);
    c.r[1] = kart.movement_flags() & MOVEMENT_COAST_FRICTION;
    rt::set_nz(c, c.r[1]);
    c.c = false;
    let needs_friction = if c.z {
        if !enter(c, 0x01ff_b9f4, 3) {
            return rt::BUDGET_EXHAUSTED;
        }
        c.r[1] = kart.read(0x180); // damage state
        rt::subs(c, c.r[1], 0);
        !c.z
    } else {
        true
    };

    if needs_friction {
        if !enter(c, 0x01ff_ba00, 7) {
            return rt::BUDGET_EXHAUSTED;
        }
        let stats = kart.read(0x2cc);
        let speed = kart.read(FORWARD_SPEED) as Fx32;
        let factor = rt::ldr(kart.bus, stats.wrapping_add(0x2c)) as Fx32;
        let product = fixed_product(speed, factor);
        c.r[1] = (product >> 32) as u32;
        c.r[2] = scaled_speed(product) as u32;
        c.r[3] = product as u32;
        kart.write(FORWARD_SPEED, c.r[2]);
    }

    if !enter(c, 0x01ff_ba1c, 5) {
        return rt::BUDGET_EXHAUSTED;
    }
    c.r[1] = kart.read(0x48) & APPLY_EXTRA_DRAG;
    rt::set_nz(c, c.r[1]);
    c.c = false;
    if !c.z {
        if !enter(c, 0x01ff_ba30, 13) {
            return rt::BUDGET_EXHAUSTED;
        }
        let speed = kart.read(FORWARD_SPEED) as Fx32;
        let product = fixed_product(speed, EXTRA_COAST_DRAG);
        c.r[1] = scaled_speed(product) as u32;
        c.r[2] = (speed >> 31) as u32;
        c.r[3] = speed as u32;
        c.r[12] = (product >> 32) as u32;
        c.r[14] = product as u32;
        kart.write(FORWARD_SPEED, c.r[1]);
    }
    kart.restore_return_address(c);
    ret(c)
}

fn ease_speed_limit_block(c: &mut Cpu, bus: &mut dyn Bus, pc: u32) -> u32 {
    const TARGET_LIMIT: u32 = 0xcc;
    const CURRENT_LIMIT: u32 = 0xd0;

    if !enter(c, pc, 6) {
        return rt::BUDGET_EXHAUSTED;
    }
    let mut kart = GuestKart {
        address: c.r[0],
        bus,
    };
    kart.save_return_address(c);
    c.r[1] = kart.read(TARGET_LIMIT);
    c.r[14] = kart.read(CURRENT_LIMIT);
    rt::subs(c, c.r[14], c.r[1]);
    if c.z || c.n != c.v {
        if !enter(c, 0x01ff_be5c, 4) {
            return rt::BUDGET_EXHAUSTED;
        }
        kart.write(CURRENT_LIMIT, c.r[1]);
    } else {
        if !enter(c, 0x01ff_be1c, 16) {
            return rt::BUDGET_EXHAUSTED;
        }
        let product = fixed_product(c.r[14] as Fx32, SPEED_LIMIT_DECAY);
        c.r[12] = product as u32;
        c.r[3] = (product >> 32) as u32;
        kart.write(CURRENT_LIMIT, scaled_speed(product) as u32);
        c.r[2] = kart.read(TARGET_LIMIT);
        c.r[1] = kart.read(CURRENT_LIMIT);
        rt::subs(c, c.r[1], c.r[2]);
        if c.n != c.v {
            kart.write(CURRENT_LIMIT, c.r[2]);
        }
    }
    kart.restore_return_address(c);
    ret(c)
}

pub static NATIVES: &[Native] = &[
    Native {
        segment: "arm9_autoload1_itcm",
        entry: BOUNCE_ENTRY,
        name: "kart_update_bounce_physics",
        f: update_bounce_block,
    },
    Native {
        segment: "arm9_autoload1_itcm",
        entry: 0x01ff_b9cc,
        name: "kart_add_bounce_to_vertical_speed",
        f: add_bounce_to_speed_block,
    },
    Native {
        segment: "arm9_autoload1_itcm",
        entry: 0x01ff_b9e0,
        name: "kart_apply_coast_friction",
        f: apply_coast_friction_block,
    },
    Native {
        segment: "arm9_autoload1_itcm",
        entry: 0x01ff_be04,
        name: "kart_update_speed_limit",
        f: ease_speed_limit_block,
    },
];

pub fn enabled() -> bool {
    matches!(
        std::env::var("MKDS_NATIVES").as_deref(),
        Ok("gameplay" | "all")
    )
}
