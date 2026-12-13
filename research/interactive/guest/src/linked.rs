//! The build embeds exactly one authenticated CI artifact. There is no loader API.
use super::*;
const IMAGE: &[u8] = include_bytes!("../../evidence/window");

fn word(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.get(at..at + 4).ok_or("truncated")?.try_into().unwrap(),
    ))
}
fn address(data: &[u8], at: usize) -> Result<usize> {
    Ok(u64::from_le_bytes(data.get(at..at + 8).ok_or("truncated")?.try_into().unwrap()) as usize)
}

fn linked_entry() -> Result<(usize, Vec<u32>)> {
    if IMAGE.len() > 1 << 20
        || word(IMAGE, 0)? != 0xfeedfacf
        || word(IMAGE, 4)? != 0x0100000c
        || word(IMAGE, 12)? != 2
    {
        return Err("unexpected build");
    }
    let mut entry = None;
    let mut table = None;
    let mut offset = 32;
    let count = word(IMAGE, 16)?;
    if count > 128 {
        return Err("too many commands");
    }
    for _ in 0..count {
        let size = word(IMAGE, offset + 4)? as usize;
        if size < 8 || size > IMAGE.len() - offset {
            return Err("bad load command");
        }
        let cmd = &IMAGE[offset..offset + size];
        match word(cmd, 0)? {
            0x80000028 => entry = Some(address(cmd, 8)?), // LC_MAIN
            2 => table = Some(cmd),                       // LC_SYMTAB
            _ => {}
        }
        offset += size;
    }
    let entry = entry.ok_or("missing main")?;
    if entry < offset || entry >= IMAGE.len() || entry % 4 != 0 {
        return Err("invalid entry");
    }
    let table = table.ok_or("missing symbols")?;
    let start = word(table, 8)? as usize;
    let symbols = word(table, 12)? as usize;
    let strings = word(table, 16)? as usize;
    let names = [
        "__mh_execute_header",
        "_main",
        "_bridge_create",
        "_bridge_receive",
        "_bridge_present",
        "_bridge_close",
    ];
    let mut targets = [0usize; 6];
    if symbols > 4096 {
        return Err("symbol limit");
    }
    for i in 0..symbols {
        let pos = start + i * 16;
        let key = strings + word(IMAGE, pos)? as usize;
        let name = IMAGE.get(key..).ok_or("bad string offset")?;
        for (j, expected) in names.iter().enumerate() {
            if name.starts_with(expected.as_bytes()) && name.get(expected.len()) == Some(&0) {
                targets[j] = address(IMAGE, pos + 8)?;
            }
        }
    }
    if targets.contains(&0) || targets[1].checked_sub(targets[0]) != Some(entry) {
        return Err("unexpected main address");
    }
    let mut code = Vec::new();
    for (i, expected) in fixture().into_iter().enumerate() {
        let actual = word(IMAGE, entry + 4 * i)?;
        if expected >> 26 == CALL >> 26 {
            let displacement = (((actual << 6) as i32) >> 6) as isize * 4;
            let dest = (targets[1] + 4 * i).checked_add_signed(displacement);
            if actual >> 26 != CALL >> 26 || dest != Some(targets[2 + (expected - CALL) as usize]) {
                return Err("unexpected bridge destination");
            }
            // Canonicalize only authenticated BL relocations for the interpreter.
            code.push(expected);
        } else {
            code.push(actual);
        }
    }
    Ok((entry, code))
}

type Action = extern "C" fn();
type ReadEvent = extern "C" fn() -> u32;
type Present = extern "C" fn(u32, u32, u32, u32, u32, u32, u32);
struct Adapter(Action, ReadEvent, Present, Action);
impl Host for Adapter {
    fn create(&mut self) {
        (self.0)()
    }
    fn receive(&mut self) -> u32 {
        (self.1)()
    }
    fn rect(&mut self, [x, y, w, h, r, c]: [u32; 6]) {
        (self.2)(x, y, w, h, r, c, 1)
    }
    fn present(&mut self, text: u32, focus: u32) {
        (self.2)(text, focus, 0, 0, 0, 0, 0)
    }
    fn close(&mut self) {
        (self.3)()
    }
}

// Private static-link boundary. All callbacks are owned by the Win32 harness.
#[no_mangle]
pub extern "C" fn orbit_entry(
    create: Action,
    receive: ReadEvent,
    present: Present,
    close: Action,
) -> i32 {
    match linked_entry().and_then(|(entry, code)| {
        println!("entry\t{entry}");
        exercise(&code, &mut Adapter(create, receive, present, close))
    }) {
        Ok(()) => 0,
        Err(reason) => {
            eprintln!("Stopped: {reason}");
            1
        }
    }
}
