// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
core::arch::global_asm!(include_str!("entry.S"), options(att_syntax));
