#![cfg(feature = "interpreter")]

use recomp::native::gameplay::{
    BounceState, NATIVES, add_bounce_to_vertical_speed, apply_coast_friction, ease_speed_limit,
};
use recomp::{
    interp, lift,
    mem::Ram,
    rt::{self, Cpu, Mem},
};

#[test]
fn bounce_lands_after_crossing_zero() {
    let mut bounce = BounceState {
        active: true,
        height: 3 << 12,
        vertical_speed: 0,
        vertical_acceleration: -1 << 12,
    };
    bounce.tick();
    assert_eq!((bounce.height, bounce.vertical_speed), (2 << 12, -1 << 12));
    bounce.tick();
    assert!(bounce.active);
    assert_eq!(bounce.height, 0);
    bounce.tick();
    assert!(!bounce.active);
    assert_eq!((bounce.height, bounce.vertical_speed), (0, 0));
    let landed = bounce;
    bounce.tick();
    assert_eq!(bounce, landed);
}

#[test]
fn bounce_adapter_matches_rom() {
    let Some(path) = std::env::var_os("MKDS_ROM") else {
        eprintln!("set MKDS_ROM to run the kart bounce differential test");
        return;
    };
    let rom = std::fs::read(path).expect("read MKDS_ROM");
    let sections = mkds_builder::extract::arm9_sections(&rom).expect("read ARM9 sections");
    let native = &NATIVES[0];
    let section = sections
        .iter()
        .find(|section| section.name == native.segment)
        .expect("find ITCM");
    let image = lift::Image::new(section.ram_address, &section.data);
    let function =
        lift::discover(&image, native.entry, None, 128).expect("discover original kart bounce");
    assert!(function.undecoded.is_empty());
    assert!(
        function
            .insts
            .values()
            .all(|decoded| !decoded.inst.is_call())
    );
    let blocks: Vec<_> = function.blocks.iter().copied().collect();
    let instructions: Vec<_> = function.insts.keys().copied().collect();
    assert_eq!(blocks.len(), 3);

    let edges = [
        i32::MIN,
        i32::MIN + 1,
        -4096,
        -1,
        0,
        1,
        4096,
        i32::MAX - 1,
        i32::MAX,
    ];
    for (height_index, height) in edges.into_iter().enumerate() {
        for (speed_index, speed) in edges.into_iter().enumerate() {
            for (acceleration_index, acceleration) in edges.into_iter().enumerate() {
                let case = height_index * edges.len().pow(2)
                    + speed_index * edges.len()
                    + acceleration_index;
                for alignment in 0..4 {
                    let base: u32 = if case % 7 == 0 {
                        0xffff_ffe0
                    } else {
                        0x0230_1000
                    };
                    let address = base + alignment;
                    let rotate = alignment * 8;
                    let flags = if case % 5 == 0 {
                        0x6200_0800u32
                    } else {
                        0xa200_0804
                    };
                    let mut input = Cpu::default();
                    input.r[0] = address;
                    input.r[1] = 0x1234_5678;
                    input.r[2] = 0x9876_5432;
                    input.r[13] = 0x023f_8000;
                    input.r[14] = 0x0200_0000 | (case as u32 & 1);
                    input.n = case & 1 != 0;
                    input.z = case & 2 != 0;
                    input.c = case & 4 != 0;
                    input.v = case & 8 != 0;
                    input.q = case & 16 != 0;
                    input.budget = 100;

                    let memory = || {
                        let mut ram = Ram::new(&section.data, section.ram_address, case as u64);
                        for (offset, value) in [
                            (0x44, flags),
                            (0xc8, acceleration as u32),
                            (0x2b8, speed as u32),
                            (0x2bc, height as u32),
                        ] {
                            ram.w32(base.wrapping_add(offset), value.rotate_left(rotate));
                        }
                        ram
                    };
                    let (mut expected, mut actual) = (input.clone(), input.clone());
                    let (mut expected_ram, mut actual_ram) = (memory(), memory());
                    let expected_pc = interp::run(
                        &mut expected,
                        &mut expected_ram,
                        &blocks,
                        &instructions,
                        native.entry,
                    );
                    let actual_pc = (native.f)(&mut actual, &mut actual_ram, native.entry);
                    assert_eq!(
                        actual_pc, expected_pc,
                        "case {case} alignment {alignment}: return"
                    );
                    assert_eq!(
                        actual.state(),
                        expected.state(),
                        "case {case} alignment {alignment}: CPU"
                    );
                    assert_eq!(
                        actual.budget, expected.budget,
                        "case {case} alignment {alignment}: timing"
                    );
                    assert_eq!(
                        actual_ram.writes, expected_ram.writes,
                        "case {case} alignment {alignment}: RAM"
                    );
                    assert!(actual_ram.events.is_empty() && expected_ram.events.is_empty());

                    if alignment == 0 {
                        let mut state = BounceState {
                            active: flags & 4 != 0,
                            height,
                            vertical_speed: speed,
                            vertical_acceleration: acceleration,
                        };
                        state.tick();
                        assert_eq!(
                            state.active,
                            expected_ram.r32(base.wrapping_add(0x44)) & 4 != 0
                        );
                        assert_eq!(
                            state.vertical_speed,
                            expected_ram.r32(base.wrapping_add(0x2b8)) as i32
                        );
                        assert_eq!(
                            state.height,
                            expected_ram.r32(base.wrapping_add(0x2bc)) as i32
                        );
                    }
                }
            }
        }
    }

    for (executed, resume_at) in [(0, blocks[0]), (3, blocks[1]), (14, blocks[2])] {
        let address = 0x0230_1000u32;
        let mut input = Cpu {
            budget: executed,
            ..Cpu::default()
        };
        input.r[0] = address;
        input.r[14] = 0x0200_0000;
        let memory = || {
            let mut ram = Ram::new(&section.data, section.ram_address, 0);
            ram.w32(address + 0x44, 0x804);
            ram.w32(address + 0xc8, 0);
            ram.w32(address + 0x2b8, (-1i32) as u32);
            ram.w32(address + 0x2bc, 0);
            ram
        };
        let (mut expected, mut actual) = (input.clone(), input);
        let (mut expected_ram, mut actual_ram) = (memory(), memory());
        assert_eq!(
            interp::run(
                &mut expected,
                &mut expected_ram,
                &blocks,
                &instructions,
                native.entry
            ),
            rt::BUDGET_EXHAUSTED
        );
        expected.r[15] = resume_at;
        assert_eq!(
            (native.f)(&mut actual, &mut actual_ram, native.entry),
            rt::BUDGET_EXHAUSTED
        );
        assert_eq!(actual.state(), expected.state());
        assert_eq!(actual.budget, 0);
        assert_eq!(actual_ram.writes, expected_ram.writes);
    }
}

#[test]
fn kart_motion_adapters_match_rom() {
    let Some(path) = std::env::var_os("MKDS_ROM") else {
        eprintln!("set MKDS_ROM to run the kart motion differential test");
        return;
    };
    let rom = std::fs::read(path).expect("read MKDS_ROM");
    let sections = mkds_builder::extract::arm9_sections(&rom).expect("read ARM9 sections");
    let edges = [i32::MIN, -0x5000, -1, 0, 1, 0x900, 0x1000, 0x5400, i32::MAX];

    for native in &NATIVES[1..] {
        let section = sections
            .iter()
            .find(|section| section.name == native.segment)
            .unwrap();
        let image = lift::Image::new(section.ram_address, &section.data);
        let original =
            lift::discover(&image, native.entry, None, 128).expect("discover original kart leaf");
        assert!(original.undecoded.is_empty());
        assert!(
            original
                .insts
                .values()
                .all(|decoded| !decoded.inst.is_call())
        );
        let blocks: Vec<_> = original.blocks.iter().copied().collect();
        let instructions: Vec<_> = original.insts.keys().copied().collect();

        for (first_index, first) in edges.into_iter().enumerate() {
            for (second_index, second) in edges.into_iter().enumerate() {
                for mode in 0u32..8 {
                    for alignment in 0..4 {
                        let base: u32 = if mode & 1 == 0 {
                            0x0230_1000
                        } else {
                            0xffff_ffc0
                        };
                        let stats = 0x0230_2000 + ((first_index + second_index) as u32 & 3);
                        let movement_friction = (mode & 1 != 0) as u32 * 0x400;
                        let damage_state = (mode & 2 != 0) as u32;
                        let extra_drag = mode & 4 != 0;
                        let memory = || {
                            let mut ram = Ram::new(&section.data, section.ram_address, 42);
                            for (offset, value) in [
                                (0x44, movement_friction),
                                (0x48, (extra_drag as u32) * 0x2000),
                                (0xc8, second as u32),
                                (0xcc, second as u32),
                                (0xd0, first as u32),
                                (0x180, damage_state),
                                (0x260, first as u32),
                                (0x2a8, first as u32),
                                (0x2cc, stats),
                            ] {
                                ram.w32(
                                    base.wrapping_add(offset),
                                    value.rotate_left(alignment * 8),
                                );
                            }
                            ram.w32(
                                (stats + 0x2c) & !3,
                                (second as u32).rotate_left((stats & 3) * 8),
                            );
                            ram
                        };

                        let mut cpu = Cpu {
                            budget: 100,
                            ..Cpu::default()
                        };
                        cpu.r[0] = base + alignment;
                        cpu.r[1] = 0x1234_5678;
                        cpu.r[2] = 0x9876_5432;
                        cpu.r[3] = 0x1234_5678;
                        cpu.r[12] = 0xffcc_0011;
                        cpu.r[13] = 0x023f_8000 + alignment;
                        cpu.r[14] = 0x0200_0000 | (mode & 1);
                        cpu.n = mode & 1 != 0;
                        cpu.z = mode & 2 != 0;
                        cpu.c = mode & 4 != 0;
                        cpu.v = first < 0;

                        let compare = |input: &Cpu, resume_at| {
                            let (mut expected, mut actual) = (input.clone(), input.clone());
                            let (mut expected_ram, mut actual_ram) = (memory(), memory());
                            let expected_pc = interp::run(
                                &mut expected,
                                &mut expected_ram,
                                &blocks,
                                &instructions,
                                native.entry,
                            );
                            let actual_pc = (native.f)(&mut actual, &mut actual_ram, native.entry);
                            assert_eq!(
                                actual_pc, expected_pc,
                                "{}: return, {input:?}",
                                native.name
                            );
                            if let Some(resume_at) = resume_at {
                                assert_eq!(expected_pc, rt::BUDGET_EXHAUSTED);
                                expected.r[15] = resume_at;
                            }
                            assert_eq!(
                                actual.state(),
                                expected.state(),
                                "{}: CPU, {input:?}",
                                native.name
                            );
                            assert_eq!(actual.budget, expected.budget, "{}: timing", native.name);
                            assert_eq!(
                                actual_ram.writes, expected_ram.writes,
                                "{}: RAM",
                                native.name
                            );
                            assert!(actual_ram.events.is_empty() && expected_ram.events.is_empty());
                            expected_ram
                        };
                        let mut expected_ram = compare(&cpu, None);

                        if alignment == 0 {
                            let (field, expected) = match native.name {
                                "kart_add_bounce_to_vertical_speed" => {
                                    (0x260, add_bounce_to_vertical_speed(first, second))
                                }
                                "kart_apply_coast_friction" => (
                                    0x2a8,
                                    apply_coast_friction(
                                        first,
                                        (movement_friction != 0 || damage_state != 0)
                                            .then_some(second),
                                        extra_drag,
                                    ),
                                ),
                                "kart_update_speed_limit" => {
                                    (0xd0, ease_speed_limit(first, second))
                                }
                                _ => unreachable!(),
                            };
                            assert_eq!(
                                expected_ram.r32(base.wrapping_add(field)) as i32,
                                expected,
                                "{}: pure update",
                                native.name
                            );
                        }

                        if alignment == 0 && first_index == 0 && second_index == 1 {
                            let stops: &[(u32, u32)] = match (native.name, mode) {
                                ("kart_add_bounce_to_vertical_speed", 0) => &[(0, blocks[0])],
                                ("kart_apply_coast_friction", 6) => &[
                                    (0, blocks[0]),
                                    (5, blocks[1]),
                                    (8, blocks[2]),
                                    (15, blocks[3]),
                                    (20, blocks[4]),
                                ],
                                ("kart_update_speed_limit", 0) => &[(0, blocks[0]), (6, blocks[2])],
                                _ => &[],
                            };
                            for &(budget, pc) in stops {
                                cpu.budget = budget;
                                compare(&cpu, Some(pc));
                            }
                        }
                        if alignment == 0
                            && first_index == 1
                            && second_index == 0
                            && mode == 0
                            && native.name == "kart_update_speed_limit"
                        {
                            cpu.budget = 6;
                            compare(&cpu, Some(blocks[1]));
                        }
                    }
                }
            }
        }
    }
}
