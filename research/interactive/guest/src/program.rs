//! Generate the exact reviewed A64 instruction sequence for both build hosts.
//! The guest owns the event loop, field editing, hit tests and rectangle list.
pub const SAVE: [u32; 4] = [0xa9bf7bfd, 0xa9bf53f3, 0xa9bf5bf5, 0xa9bf63f7];
pub const RESTORE: [u32; 4] = [0xa8c163f7, 0xa8c15bf5, 0xa8c153f3, 0xa8c17bfd];
pub const RET: u32 = 0xd65f03c0;
pub const CALL: u32 = 0x94000000; // Relocated to one of four known functions at link time.
const EQ: u32 = 0;
const NE: u32 = 1;
const HS: u32 = 2;
const LO: u32 = 3;

#[derive(Default)]
struct Main(Vec<u32>);
impl Main {
    fn emit(&mut self, word: u32) {
        self.0.push(word);
    }
    fn value(&mut self, reg: u32, n: u32) {
        self.emit(0x52800000 | ((n & 65535) << 5) | reg);
        if n > 65535 {
            self.emit(0x72a00000 | ((n >> 16) << 5) | reg);
        }
    }
    fn add(&mut self, d: u32, r: u32, n: u32) {
        self.emit(0x11000000 | (n << 10) | (r << 5) | d);
    }
    fn sub(&mut self, d: u32, r: u32, n: u32) {
        self.emit(0x51000000 | (n << 10) | (r << 5) | d);
    }
    fn cmp(&mut self, r: u32, n: u32, condition: u32) -> usize {
        self.emit(0x7100001f | (n << 10) | (r << 5));
        self.emit(0x54000000 | condition);
        self.0.len() - 1
    }
    fn jump(&mut self) -> usize {
        self.emit(0x14000000);
        self.0.len() - 1
    }
    fn here(&mut self, branches: &[usize]) {
        let dest = self.0.len();
        for &src in branches {
            let shift = if self.0[src] == 0x14000000 { 0 } else { 5 };
            self.0[src] |= ((dest - src) as u32) << shift;
        }
    }
    fn rect(&mut self, args: [u32; 6]) {
        for (i, v) in args.into_iter().enumerate() {
            self.value(i as u32, v);
        }
        self.value(6, 1);
        self.emit(CALL | 2);
    }
    fn digit(&mut self, reg: u32, x: u32) {
        for (digit, mask) in [
            0x7b6f, 0x2c97, 0x73e7, 0x73cf, 0x5bc9, 0x79cf, 0x79ef, 0x7249, 0x7bef, 0x7bcf,
        ]
        .into_iter()
        .enumerate()
        {
            let skip = self.cmp(reg, digit as u32, NE);
            for bit in 0..15 {
                if mask & (1 << (14 - bit)) != 0 {
                    self.rect([x + (bit % 3) * 5, 20 + (bit / 3) * 5, 5, 5, 0, 0xf8f8ff]);
                }
            }
            self.here(&[skip]);
        }
    }
    fn when(
        &mut self,
        reg: u32,
        n: u32,
        cond: u32,
        yes: impl FnOnce(&mut Self),
        no: impl FnOnce(&mut Self),
    ) {
        let otherwise = self.cmp(reg, n, cond ^ 1);
        yes(self);
        let end = self.jump();
        self.here(&[otherwise]);
        no(self);
        self.here(&[end]);
    }
    fn draw(&mut self) {
        self.rect([0, 0, 192, 112, 0, 0x151731]);
        self.when(
            20,
            1,
            EQ,
            |b| b.rect([12, 12, 168, 42, 10, 0x8cfbd9]),
            |b| b.rect([12, 12, 168, 42, 10, 0x485077]),
        );
        self.rect([14, 14, 164, 38, 8, 0x222647]);
        // w22 and w23 hold tens and units following a bounded decimal split.
        self.when(
            19,
            100,
            EQ,
            |b| {
                b.when(20, 1, EQ, |b| b.rect([25, 20, 2, 25, 0, 0x8cfbd9]), |_| {});
            },
            |b| {
                b.when(
                    19,
                    10,
                    LO,
                    |b| {
                        b.digit(23, 25);
                        b.rect([45, 20, 2, 25, 0, 0x8cfbd9]);
                    },
                    |b| {
                        b.digit(22, 25);
                        b.digit(23, 45);
                        b.when(20, 1, EQ, |b| b.rect([65, 20, 2, 25, 0, 0x8cfbd9]), |_| {});
                    },
                );
            },
        );
        for i in 0..5 {
            self.rect([
                112 + i * 11,
                29,
                6,
                6,
                3,
                if i < 3 { 0xb39bff } else { 0x58608b },
            ]);
        }
        self.when(
            20,
            2,
            EQ,
            |b| b.rect([108, 62, 72, 38, 11, 0xffffff]),
            |b| b.rect([108, 62, 72, 38, 11, 0x60eaca]),
        );
        self.rect([110, 64, 68, 34, 9, 0x60eaca]);
        self.rect([142, 72, 4, 18, 0, 0x152841]);
        self.rect([135, 79, 18, 4, 0, 0x152841]);
        for i in 0..3 {
            self.rect([16 + i * 10, 78 - i * 5, 7, 12 + i * 5, 3, 0xb39bff]);
        }
        self.add(0, 19, 0);
        self.add(1, 20, 0);
        self.value(6, 0);
        self.emit(CALL | 2);
    }
}

pub fn fixture() -> Vec<u32> {
    let mut b = Main::default();
    b.0.extend(SAVE);
    b.emit(CALL);
    // w19 stores a decimal field (100 means blank), w20 stores focus.
    b.value(19, 100);
    b.value(20, 0);
    let receive = b.0.len();
    b.emit(CALL | 1);
    b.add(21, 0, 0);
    let close = b.cmp(21, 6, EQ);
    let open = b.cmp(21, 1, EQ);
    let redraw = b.cmp(21, 5, EQ);
    let pointer = b.cmp(21, 4095, HS);
    let unfocused = b.cmp(20, 1, NE);
    let erase = b.cmp(21, 3, EQ);
    b.sub(21, 21, 256);
    b.when(
        19,
        100,
        EQ,
        |b| b.add(19, 21, 0),
        |b| {
            b.when(
                19,
                10,
                LO,
                |b| {
                    for _ in 0..10 {
                        b.emit(0x0b1302b5);
                    } // add w21,w21,w19
                    b.add(19, 21, 0);
                },
                |_| {},
            );
        },
    );
    let edited = b.jump();
    b.here(&[erase]);
    b.when(19, 10, LO, |b| b.value(19, 100), |b| b.add(19, 22, 0));
    let erased = b.jump();
    b.here(&[pointer]);
    b.emit(0x53087ea1); // lsr w1,w21,#8
    b.emit(0x12001c21); // and w1,w1,#255
    b.emit(0x12001ea2); // and w2,w21,#255
    b.value(20, 0);
    let outside = [
        b.cmp(1, 12, LO),
        b.cmp(1, 180, HS),
        b.cmp(2, 12, LO),
        b.cmp(2, 100, HS),
    ];
    b.when(
        2,
        54,
        LO,
        |b| b.value(20, 1),
        |b| {
            let miss = [b.cmp(1, 108, LO), b.cmp(2, 62, LO)];
            b.value(20, 2);
            b.when(
                19,
                100,
                EQ,
                |b| b.value(19, 1),
                |b| {
                    b.add(19, 19, 1);
                    b.when(19, 100, EQ, |b| b.value(19, 0), |_| {});
                },
            );
            b.here(&miss);
        },
    );
    b.here(&outside);
    b.here(&[open, redraw, unfocused, edited, erased]);
    b.value(22, 0);
    b.add(23, 19, 0);
    for _ in 0..10 {
        b.when(
            23,
            10,
            HS,
            |b| {
                b.sub(23, 23, 10);
                b.add(22, 22, 1);
            },
            |_| {},
        );
    }
    b.draw();
    let back = (receive as i32 - b.0.len() as i32) as u32;
    b.emit(0x14000000 | (back & 0x03ffffff));
    b.here(&[close]);
    b.emit(CALL | 3);
    b.value(0, 0);
    b.0.extend(RESTORE);
    b.emit(RET);
    b.0
}
