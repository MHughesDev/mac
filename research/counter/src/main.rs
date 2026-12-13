//! Replay a fixed Orbit function from the native CI build. No executable mapping.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read;

type Result<T> = std::result::Result<T, &'static str>;
const MAX_FILE: usize = 1 << 20;
const STEPS: usize = 1024;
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
fn routine(image: &[u8]) -> Result<[u32; 3]> {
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
                || section[40..48] != 12u64.to_le_bytes()
                || offset < end
                || !offset.is_multiple_of(4)
            {
                return Err("unexpected counter section");
            }
            let code = [
                word(image, offset)?,
                word(image, offset + 4)?,
                word(image, offset + 8)?,
            ];
            if code != [ADD, MASK, RET] {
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

fn step(code: &[u32; 3], mut w0: u32, w1: i32) -> Result<u32> {
    for instruction in code {
        match *instruction {
            ADD => w0 = w0.wrapping_add(w1 as u32),
            MASK => w0 &= 255,
            RET => return Ok(w0),
            _ => return Err("unsupported instruction"),
        }
    }
    Err("instruction budget exceeded")
}

fn replay(image: &[u8], trace: &[u8]) -> Result<()> {
    let code = routine(image)?;
    if trace.len() != STEPS * 2 {
        return Err("unexpected trace length");
    }
    let mut state = 0;
    let mut seen = [false; 4];
    for row in trace.as_chunks::<2>().0 {
        let input = row[0] as usize;
        let delta = [1, -1, 10, -10].get(input).ok_or("unsupported command")?;
        seen[input] = true;
        state = step(&code, state, *delta)?;
        if state != u32::from(row[1]) {
            return Err("native trace mismatch");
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
    let trace = read("evidence/reference.bin", STEPS * 2)?;
    replay(&image, &trace)?;
    println!("Matched {STEPS} native counter transitions. Function only.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut bytes = vec![0; 196];
        for (pos, value) in [
            (0, 0xfeed_facf),
            (4, 0x0100_000c),
            (12, 2),
            (16, 1),
            (20, 152),
            (32, 0x19),
            (36, 152),
            (96, 1),
            (144, 12),
            (152, 184),
            (184, ADD),
            (188, MASK),
            (192, RET),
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
        let mut trace = [1, 255, 0, 0, 2, 10, 3, 0].repeat(STEPS / 4);
        replay(&sample(), &trace).unwrap();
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
        for index in [0, 4, 12, 16, 20, 36, 96, 104, 120, 144, 152, 184, 188, 192] {
            let mut changed = bytes.clone();
            changed[index] ^= 0xff;
            assert!(routine(&changed).is_err());
        }
        assert!(step(&[ADD; 3], 0, 1).is_err());
        assert!(step(&[0, MASK, RET], 0, 1).is_err());
    }
}
