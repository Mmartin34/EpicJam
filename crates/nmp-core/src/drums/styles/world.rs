//! Reggae and bossa nova.

use super::super::kit::Piece::{
    HatClosed as HH, HatOpen as OH, HatPedal as HP, Kick as BD, Ride as RD, SideStick as SS,
    Snare as SD, Sweep as SW, TomHigh as T1, TomLow as T3,
};
use super::super::patterns::{Bars, Fill, Groove, StyleBook};

pub static REGGAE: StyleBook = StyleBook {
    name: "Reggae",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "One drop",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SS, "........X......."),
                        (BD, "........X......."),
                    ],
                    &[
                        (HH, "x.o.x.oox.o.x..."),
                        (OH, "..............o."),
                        (SS, "........X.....y."),
                    ],
                ],
                [
                    &[
                        (HH, "x.oox.o.x.oox.o."),
                        (SD, "........X......?"),
                        (BD, "........X......."),
                    ],
                    &[(HH, "x.oox.o.x.oox..."), (OH, "......x.......x.")],
                ],
            ),
            Groove::new(
                "Rockers",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SS, "........X......."),
                        (BD, "X.......X......."),
                    ],
                    &[(BD, "X.......X.....y.")],
                ],
                [
                    &[
                        (HH, "x.oox.oox.oox.oo"),
                        (SD, "........X......."),
                        (BD, "X.....x.X.x....."),
                    ],
                    &[(SD, "........X..?..x.")],
                ],
            ),
            Groove::new(
                "Steppers",
                [
                    &[
                        (HH, "..x...x...x...x."),
                        (SS, "........X......."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(SS, "........X..x..x.")],
                ],
                [
                    &[
                        (HH, "o.x.o.x.o.x.o.x."),
                        (SD, "........X......."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(OH, "..............x."), (HH, "o.x.o.x.o.x.o...")],
                ],
            ),
            Groove::new(
                "Dub",
                [
                    &[
                        (HH, "x..ox..ox..ox..o"),
                        (SS, "........X..y...."),
                        (BD, "........X......."),
                    ],
                    &[
                        (HH, "x..ox..ox..o...."),
                        (OH, "............x..."),
                        (SS, "...y....X.....x."),
                    ],
                ],
                [
                    &[
                        (HH, "x..ox..ox..ox..o"),
                        (SD, "........X......."),
                        (SS, "...x......x..x.."),
                        (BD, "........X.....x."),
                    ],
                    &[(T1, "...........x.x.."), (SS, "...x............")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............X.xx"), (BD, "............x...")],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............x.x."),
                    (T3, "...............X"),
                    (BD, "............x..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........X..x..x."), (BD, "........X.......")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........xxx....."),
                    (T1, "...........x.x.."),
                    (T3, "..............xX"),
                    (BD, "........x...x..."),
                ],
            },
        ],
    },
    crash: 0.75,
    level: 1.15,
    laid_back_ms: 4.0,
};

pub static BOSSA_NOVA: StyleBook = StyleBook {
    name: "Bossa nova",
    four_four: Bars {
        grooves: &[
            // The rim plays the bossa clave.
            Groove::new(
                "Classic",
                [
                    &[
                        (HH, "oooooooooooooooo"),
                        (SS, "x..x..x...x..x.."),
                        (HP, "....o.......o..."),
                        (BD, "x..ox..ox..ox..o"),
                    ],
                    &[(HH, "ooooooooooooogoo")],
                ],
                [
                    &[
                        (RD, "oooooooooooooooo"),
                        (SS, "x..x..x...x..x.."),
                        (HP, "....o.......o..."),
                        (BD, "x..ox..ox..ox..o"),
                    ],
                    &[(SS, "x..x..x...x..x.y")],
                ],
            ),
            Groove::new(
                "Reversed clave",
                [
                    &[
                        (HH, "o.o.o.o.o.o.o.o."),
                        (SS, "..x..x..x..x..x."),
                        (HP, "....o.......o..."),
                        (BD, "x..ox..ox..ox..o"),
                    ],
                    &[(SS, "..x..x..x..x....")],
                ],
                [
                    &[
                        (RD, "o.o.o.o.o.o.o.o."),
                        (SS, "..x..x..x..x..x."),
                        (HP, "....o.......o..."),
                        (BD, "x..ox..ox..ox..o"),
                    ],
                    &[(RD, "o.o.o.o.o.ooo.o.")],
                ],
            ),
            Groove::new(
                "Samba",
                [
                    &[
                        (HH, "xooxxooxxooxxoox"),
                        (SS, "x.x..x.x.x.x..x."),
                        (HP, "....o.......o..."),
                        (BD, "x..xX..xx..xX..x"),
                    ],
                    &[(SS, ".x.x.x..x.x..x.x")],
                ],
                [
                    &[
                        (RD, "xooxxooxxooxxoox"),
                        (SD, "g.ogg.o.g.ogg.og"),
                        (HP, "....o.......o..."),
                        (BD, "x..xX..xx..xX..x"),
                    ],
                    &[(SD, "gogg.ogo.gogg.og")],
                ],
            ),
            Groove::new(
                "Soft",
                [
                    &[
                        (HH, "o.g.o.g.o.g.o.g."),
                        (SW, "x...x...x...x..."),
                        (SS, "...o..o......o.."),
                        (BD, "o......go......g"),
                    ],
                    &[(SS, "...o......o...y.")],
                ],
                [
                    &[
                        (RD, "o.g.o.g.o.g.o.g."),
                        (SS, "x..x..x...x....."),
                        (HP, "....o.......o..."),
                        (BD, "o..go..go..go..g"),
                    ],
                    &[(SS, "..x..x....x..x..")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............o.oo"), (BD, "............x..o")],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............x.o."),
                    (T3, "...............x"),
                    (BD, "............x..o"),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SS, "........x..x...."),
                    (T1, ".............x.."),
                    (T3, "...............x"),
                    (BD, "........x..ox..o"),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........oogoogoo"),
                    (BD, "........x..ox..o"),
                    (HP, "............o..."),
                ],
            },
        ],
    },
    crash: 0.5,
    level: 1.4,
    laid_back_ms: 0.0,
};
