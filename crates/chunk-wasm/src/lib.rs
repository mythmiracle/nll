#![no_std]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

const fn make_gear() -> [u32; 256] {
    let mut gear = [0u32; 256];
    let mut seed: u32 = 0x9e37_79b9;
    let mut i = 0;
    while i < 256 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        gear[i] = seed;
        i += 1;
    }
    gear
}

const GEAR: [u32; 256] = make_gear();
const BUF_CAP: usize = 2 * 1024 * 1024;
const OUT_CAP: usize = 16384;

static mut BUF: [u8; BUF_CAP] = [0; BUF_CAP];
static mut OUT: [u32; OUT_CAP] = [0; OUT_CAP];
static mut GEAR_MASKED: [u32; 256] = [0; 256];
static mut ROLLING: u32 = 0;
static mut CHUNK_SIZE: u32 = 0;

#[unsafe(no_mangle)]
pub extern "C" fn buf_ptr() -> *mut u8 {
    (&raw mut BUF).cast::<u8>()
}

#[unsafe(no_mangle)]
pub extern "C" fn buf_cap() -> u32 {
    BUF_CAP as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn out_ptr() -> *const u32 {
    (&raw const OUT).cast::<u32>()
}

#[unsafe(no_mangle)]
pub extern "C" fn out_cap() -> u32 {
    OUT_CAP as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn reset(rolling_mask: u32) {
    unsafe {
        ROLLING = 0;
        CHUNK_SIZE = 0;
        let mut i = 0;
        while i < 256 {
            GEAR_MASKED[i] = GEAR[i] & rolling_mask;
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn scan_window(
    len: u32,
    global_offset: u32,
    is_last: u32,
    min: u32,
    max: u32,
    mask: u32,
    rolling_mask: u32,
    bits: u32,
) -> u32 {
    let len = (len as usize).min(BUF_CAP);
    let warmup_start = min.saturating_sub(bits);

    unsafe {
        let buf = &*(&raw const BUF);
        let out = &mut *(&raw mut OUT);
        let gear = &*(&raw const GEAR_MASKED);
        let mut pos = 0usize;
        let mut count = 0usize;
        let mut rolling = ROLLING;
        let mut chunk_size = CHUNK_SIZE;

        while pos < len && count < OUT_CAP {
            if chunk_size < warmup_start {
                let skip = (warmup_start - chunk_size).min((len - pos) as u32);
                pos += skip as usize;
                chunk_size += skip;
                rolling = 0;
                if pos == len {
                    break;
                }
            }

            while chunk_size < min && pos < len {
                let b = *buf.get_unchecked(pos);
                rolling = ((rolling << 1).wrapping_add(*gear.get_unchecked(b as usize))) & rolling_mask;
                pos += 1;
                chunk_size += 1;
            }

            if chunk_size < min {
                break;
            }

            if chunk_size == min {
                if (rolling & mask) == 0 || chunk_size >= max {
                    *out.get_unchecked_mut(count) = global_offset + pos as u32;
                    count += 1;
                    chunk_size = 0;
                    rolling = 0;
                    continue;
                }
            }

            let avail = (len - pos) as u32;
            let until_max = max.saturating_sub(chunk_size);
            let step = avail.min(until_max) as usize;
            let limit = pos + step;
            let mut cut = false;

            while pos < limit {
                let b = *buf.get_unchecked(pos);
                rolling = ((rolling << 1).wrapping_add(*gear.get_unchecked(b as usize))) & rolling_mask;
                pos += 1;
                if (rolling & mask) == 0 {
                    cut = true;
                    break;
                }
            }

            if cut {
                *out.get_unchecked_mut(count) = global_offset + pos as u32;
                count += 1;
                chunk_size = 0;
                rolling = 0;
            } else {
                chunk_size += step as u32;
                if chunk_size >= max {
                    *out.get_unchecked_mut(count) = global_offset + pos as u32;
                    count += 1;
                    chunk_size = 0;
                    rolling = 0;
                }
            }
        }

        if is_last != 0 && chunk_size > 0 && count < OUT_CAP {
            *out.get_unchecked_mut(count) = global_offset + len as u32;
            count += 1;
            chunk_size = 0;
            rolling = 0;
        }

        ROLLING = rolling;
        CHUNK_SIZE = chunk_size;
        count as u32
    }
}
