//! Fixed original Orbit program only. No generic program or file input.
mod program;
pub use program::fixture;
use program::{CALL, RESTORE, RET, SAVE};
#[cfg(feature = "linked")]
mod linked;

pub trait Host {
    fn create(&mut self);
    fn receive(&mut self) -> u32;
    fn rect(&mut self, params: [u32; 6]);
    fn present(&mut self, text: u32, focus: u32);
    fn close(&mut self);
}

type Result<T> = std::result::Result<T, &'static str>;
const INPUTS: [u32; 9] = [1, 0x1281e, 260, 258, 3, 259, 0x18850, 5, 6];

pub fn exercise(code: &[u32], host: &mut impl Host) -> Result<()> {
    if code != fixture() {
        return Err("unexpected fixture");
    }
    let mut w = [0u32; 32];
    let mut pc = 0;
    let mut stack = Vec::new();
    let mut flags = std::cmp::Ordering::Equal;
    let mut received = 0;
    let mut frames = 0;
    let mut closed = false;
    for _ in 0..50000 {
        let op = *code.get(pc).ok_or("invalid PC")?;
        let d = (op & 31) as usize;
        let src = ((op >> 5) & 31) as usize;
        let n = (op >> 10) & 4095;
        let mut next = pc + 1;
        if SAVE.contains(&op) {
            stack.push((d, w[d], w[d + 1]));
        } else if RESTORE.contains(&op) {
            let (dest, left, right) = stack.pop().ok_or("stack underflow")?;
            if dest != d {
                return Err("wrong register pair");
            }
            w[d] = left;
            w[d + 1] = right;
        } else if op == RET {
            return if closed && stack.is_empty() && w[0] == 0 {
                Ok(())
            } else {
                Err("invalid return")
            };
        } else if op >> 26 == CALL >> 26 {
            match op - CALL {
                0 => host.create(),
                1 => {
                    if received != frames || received >= INPUTS.len() {
                        return Err("unexpected receive");
                    }
                    w[0] = host.receive();
                    if w[0] != INPUTS[received] {
                        return Err("unexpected event");
                    }
                    received += 1;
                }
                2 if w[6] == 1 => {
                    let params: [u32; 6] = w[..6].try_into().unwrap();
                    let [x, y, width, height, radius, rgb] = params;
                    if width == 0
                        || height == 0
                        || width > 192
                        || height > 112
                        || x > 192 - width
                        || y > 112 - height
                        || radius > width.min(height) / 2
                        || rgb > 0xffffff
                    {
                        return Err("invalid rectangle");
                    }
                    host.rect(params);
                }
                2 => {
                    host.present(w[0], w[1]);
                    frames += 1;
                }
                3 if received == 9 && frames == 8 => {
                    host.close();
                    closed = true;
                }
                _ => return Err("unknown bridge call"),
            }
        } else if op >> 26 == 5 {
            let offset = ((op << 6) as i32) >> 6;
            next = pc.checked_add_signed(offset as isize).ok_or("bad branch")?;
        } else if op >> 24 == 0x54 {
            let take = match op & 15 {
                0 => flags.is_eq(),
                1 => flags.is_ne(),
                2 => flags.is_ge(),
                3 => flags.is_lt(),
                _ => return Err("unknown condition"),
            };
            if take {
                next = pc + ((op >> 5) & 0x7ffff) as usize;
            }
        } else {
            match op & 0xffc00000 {
                0x52800000 => w[d] = (op >> 5) & 65535,
                0x72800000 => w[d] = (w[d] & 65535) | (((op >> 5) & 65535) << 16),
                0x11000000 => w[d] = w[src].wrapping_add(n),
                0x51000000 => w[d] = w[src].wrapping_sub(n),
                0x71000000 => flags = w[src].cmp(&n),
                0x0b000000 => w[d] = w[src].wrapping_add(w[((op >> 16) & 31) as usize]),
                0x53000000 => w[d] = w[src] >> 8,
                0x12000000 => w[d] = w[src] & 255,
                _ => return Err("unexpected instruction"),
            }
        }
        pc = next;
    }
    Err("instruction budget exceeded")
}
