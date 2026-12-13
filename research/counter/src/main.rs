//! Replay fixed Orbit functions from the native CI build. No executable mapping.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read;

type Result<T> = std::result::Result<T, &'static str>;
const MAX_FILE: usize = 1 << 20;
const STEPS: usize = 1024;
const PIXELS: usize = 16 * 16;
const RECORD: usize = 2 + PIXELS;
const SUB: u32 = 0x4b00_0020; // sub w0, w1, w0
const ASR: u32 = 0x131f_7c00; // asr w0, w0, #31
const ADD: u32 = 0x0b01_0000; // add w0, w0, w1
const MASK: u32 = 0x1200_1c00; // and w0, w0, #255
const RET: u32 = 0xd65f_03c0; // ret

fn read(path: &str, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| "missing CI evidence")?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "read failure")?;
    if bytes.len() > limit {
        return Err("evidence exceeds limit");
    }
    Ok(bytes)
}

fn word(bytes: &[u8], offset: usize) -> Result<u32> {
    let raw = bytes.get(offset..offset + 4).ok_or("truncated word")?;
    Ok(u32::from_le_bytes(raw.try_into().unwrap()))
}

// Inspect only a thin arm64 MH_EXECUTE and one exact section. Never load dependencies.
fn routine(image: &[u8]) -> Result<[u32; 7]> {
    if image.len() > MAX_FILE
        || word(image, 0)? != 0xfeed_facf
        || word(image, 4)? != 0x0100_000c
        || word(image, 12)? != 2
    {
        return Err("expected arm64 Mach-O executable");
    }
    let count = word(image, 16)?;
    if count > 128 {
        return Err("too many load commands");
    }
    let end = 32 + word(image, 20)? as usize;
    let mut commands = image.get(32..end).ok_or("truncated load commands")?;
    let mut found = None;
    for _ in 0..count {
        let size = word(commands, 4)? as usize;
        if size < 8 || size > commands.len() {
            return Err("invalid command length");
        }
        let (cmd, rest) = commands.split_at(size);
        commands = rest;
        if word(cmd, 0)? != 0x19 {
            continue;
        } // LC_SEGMENT_64
        let nsects = word(cmd, 64)? as usize;
        if nsects > 256 || size != 72 + 80 * nsects {
            return Err("invalid segment");
        }
        if &cmd[8..24] != b"__TEXT\0\0\0\0\0\0\0\0\0\0" {
            continue;
        }
        for section in cmd[72..].as_chunks::<80>().0 {
            if &section[..16] != b"__orbit\0\0\0\0\0\0\0\0\0" {
                continue;
            }
            let offset = word(section, 48)? as usize;
            if found.is_some()
                || section[16..32] != cmd[8..24]
                || section[40..48] != 28u64.to_le_bytes()
                || offset < end
                || !offset.is_multiple_of(4)
            {
                return Err("unexpected counter section");
            }
            let code = [
                word(image, offset)?,
                word(image, offset + 4)?,
                word(image, offset + 8)?,
                word(image, offset + 12)?,
                word(image, offset + 16)?,
                word(image, offset + 20)?,
                word(image, offset + 24)?,
            ];
            if code != [ADD, MASK, RET, SUB, ASR, MASK, RET] {
                return Err("unsupported instruction sequence");
            }
            found = Some(code);
        }
    }
    if !commands.is_empty() {
        return Err("trailing load commands");
    }
    found.ok_or("missing counter section")
}

fn step(code: &[u32], mut w0: u32, w1: i32) -> Result<u32> {
    for instruction in code {
        match *instruction {
            ADD => w0 = w0.wrapping_add(w1 as u32),
            SUB => w0 = (w1 as u32).wrapping_sub(w0),
            ASR => w0 = ((w0 as i32) >> 31) as u32,
            MASK => w0 &= 255,
            RET => return Ok(w0),
            _ => return Err("unsupported instruction"),
        }
    }
    Err("instruction budget exceeded")
}

fn replay(image: &[u8], trace: &[u8]) -> Result<()> {
    let code = routine(image)?;
    if trace.len() != STEPS * RECORD {
        return Err("unexpected trace length");
    }
    let mut state = 0;
    let mut seen = [false; 4];
    for row in trace.as_chunks::<RECORD>().0 {
        let input = row[0] as usize;
        let delta = [1, -1, 10, -10].get(input).ok_or("unsupported command")?;
        seen[input] = true;
        state = step(&code[..3], state, *delta)?;
        if state != u32::from(row[1]) {
            return Err("native trace mismatch");
        }
        for (pos, expected) in row[2..].iter().enumerate() {
            let pixel = step(&code[3..], state, pos as i32)?;
            if pixel != u32::from(*expected) {
                return Err("native pixel mismatch");
            }
        }
    }
    if !seen.iter().all(|&v| v) {
        return Err("missing command coverage");
    }
    Ok(())
}

fn main() -> Result<()> {
    if std::env::args_os().len() != 1 {
        return Err("no arguments accepted");
    }
    let image = read("evidence/counter", MAX_FILE)?;
    let trace = read("evidence/reference.bin", STEPS * RECORD)?;
    replay(&image, &trace)?;
    println!(
        "Matched {STEPS} native counter transitions and {} pixels. Functions only.",
        STEPS * PIXELS
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut bytes = vec![0; 212];
        for (pos, value) in [
            (0, 0xfeed_facf),
            (4, 0x0100_000c),
            (12, 2),
            (16, 1),
            (20, 152),
            (32, 0x19),
            (36, 152),
            (96, 1),
            (144, 28),
            (152, 184),
            (184, ADD),
            (188, MASK),
            (192, RET),
            (196, SUB),
            (200, ASR),
            (204, MASK),
            (208, RET),
        ] {
            bytes[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[40..46].copy_from_slice(b"__TEXT");
        bytes[104..111].copy_from_slice(b"__orbit");
        bytes[120..126].copy_from_slice(b"__TEXT");
        bytes
    }

    #[test]
    fn exact_routine_and_trace() {
        let mut block = Vec::new();
        for (command, level) in [(1, 255), (0, 0), (2, 10), (3, 0)] {
            block.extend([command, level]);
            block.extend((0..PIXELS).map(|i| if i < usize::from(level) { 255 } else { 0 }));
        }
        let mut trace = block.repeat(STEPS / 4);
        replay(&sample(), &trace).unwrap();
        trace[PIXELS + 1] ^= 255;
        assert_eq!(replay(&sample(), &trace), Err("native pixel mismatch"));
        trace[PIXELS + 1] ^= 255;
        trace[1] = 0;
        assert_eq!(replay(&sample(), &trace), Err("native trace mismatch"));
        trace[0] = 4;
        assert_eq!(replay(&sample(), &trace), Err("unsupported command"));
        assert!(replay(&sample(), &trace[..2]).is_err());
    }

    #[test]
    fn reject_non_fixture_data() {
        let bytes = sample();
        for n in 0..bytes.len() {
            assert!(routine(&bytes[..n]).is_err());
        }
        for index in [
            0, 4, 12, 16, 20, 36, 96, 104, 120, 144, 152, 184, 188, 192, 196, 200, 204, 208,
        ] {
            let mut changed = bytes.clone();
            changed[index] ^= 0xff;
            assert!(routine(&changed).is_err());
        }
        assert!(step(&[ADD; 3], 0, 1).is_err());
        assert!(step(&[0, MASK, RET], 0, 1).is_err());
    }
}
