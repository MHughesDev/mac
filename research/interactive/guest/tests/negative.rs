//! Exercise only the reviewed meter and its fixed nine-event script.
use orbit_window_guest::{exercise, fixture, Host};

const EVENTS: [u32; 9] = [1, 0x1281e, 260, 258, 3, 259, 0x18850, 5, 6];

#[derive(Default)]
struct Recorder {
    events: Vec<u32>,
    reads: usize,
    frames: Vec<(u32, u32)>,
    created: bool,
    closed: bool,
}

impl Recorder {
    fn scripted() -> Self {
        Self {
            events: EVENTS.to_vec(),
            ..Self::default()
        }
    }
    fn check_live(&self) {
        assert!(self.created && !self.closed);
    }
}

impl Host for Recorder {
    fn create(&mut self) {
        assert!(!self.created);
        self.created = true;
    }
    fn receive(&mut self) -> u32 {
        self.check_live();
        let event = self
            .events
            .get(self.reads)
            .copied()
            .expect("read past input");
        self.reads += 1;
        event
    }
    fn rect(&mut self, [x, y, w, h, radius, rgb]: [u32; 6]) {
        self.check_live();
        assert!(w > 0 && h > 0);
        assert!(x.checked_add(w).is_some_and(|right| right <= 192));
        assert!(y.checked_add(h).is_some_and(|bottom| bottom <= 112));
        assert!(radius <= w.min(h) / 2 && rgb <= 0xffffff);
    }
    fn present(&mut self, text: u32, focus: u32) {
        self.check_live();
        self.frames.push((text, focus));
    }
    fn close(&mut self) {
        self.check_live();
        self.closed = true;
    }
}

#[test]
fn reviewed_script_reaches_close() {
    let mut host = Recorder::scripted();
    assert!(exercise(&fixture(), &mut host).is_ok());
    assert_eq!(host.reads, EVENTS.len());
    assert!(host.closed);
    assert_eq!(
        host.frames,
        [
            (100, 0),
            (100, 1),
            (4, 1),
            (42, 1),
            (4, 1),
            (43, 1),
            (44, 2),
            (44, 2)
        ]
    );
}

#[test]
fn unsupported_first_word_never_presents() {
    let mut code = fixture();
    code[0] = u32::MAX;
    let mut host = Recorder::scripted();
    assert!(exercise(&code, &mut host).is_err());
    assert!(host.frames.is_empty());
}

#[test]
fn invalid_or_out_of_order_event_stops_the_script() {
    for (index, event) in [
        (0, 5),       // Redraw before opening.
        (1, 1),       // A second open.
        (1, 0x1ff1e), // Pointer outside the 192-pixel surface.
        (2, 0x10a),   // A digit outside 0..=9.
        (8, 5),       // A second redraw in place of close.
    ] {
        let mut host = Recorder::scripted();
        host.events[index] = event;
        assert!(
            exercise(&fixture(), &mut host).is_err(),
            "accepted event {event} at {index}"
        );
        assert!(
            host.reads <= index + 1,
            "continued past rejected event {index}"
        );
        assert!(
            host.frames.len() <= index,
            "presented the rejected event {index}"
        );
    }
}
