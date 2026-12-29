//! Blues, jazz and country.

use super::super::kit::Piece::{
    HatClosed as HH, HatOpen as OH, HatPedal as HP, Kick as BD, Ride as RD, RideBell as RB,
    SideStick as SS, Snare as SD, Sweep as SW, TomHigh as T1, TomLow as T3,
};
use super::super::patterns::{Bars, Fill, Groove, StyleBook};

pub static BLUES: StyleBook = StyleBook {
    name: "Blues",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Shuffle",
                [
                    &[
                        (HH, "X.ox.oX.ox.o"),
                        (SD, "...X.....X.."),
                        (BD, "X.....x....."),
                    ],
                    &[(SD, "...X.?...X.?"), (BD, "X....yx.....")],
                ],
                [
                    &[
                        (RD, "X.ox.oX.ox.o"),
                        (HP, "...o.....o.."),
                        (SD, "...X.....X.."),
                        (BD, "X....xx....."),
                    ],
                    &[(SD, "...X.g..?X.?"), (BD, "X....xx....x")],
                ],
            ),
            Groove::new(
                "Double shuffle",
                [
                    &[
                        (HH, "X.ox.oX.ox.o"),
                        (SD, "..gX.g..gX.g"),
                        (BD, "X..o..x..o.."),
                    ],
                    &[
                        (HH, "X.ox.oX.ox.."),
                        (OH, "...........o"),
                        (BD, "X..o.xx..o.."),
                    ],
                ],
                [
                    &[
                        (RD, "X.ox.oX.ox.o"),
                        (HP, "...o.....o.."),
                        (SD, "o.oX.oo.oX.o"),
                        (BD, "X..o..X..o.."),
                    ],
                    &[(BD, "X..o.xX..o.y")],
                ],
            ),
            Groove::new(
                "Slow blues",
                [
                    &[
                        (HH, "xooxooxooxoo"),
                        (SD, "...X.....X.."),
                        (BD, "X.....x....."),
                    ],
                    &[(SD, "...X.....X.?"), (BD, "X....ox.....")],
                ],
                [
                    &[
                        (RD, "xooxooxooxoo"),
                        (HP, "...o.....o.."),
                        (SD, "...X.....X.."),
                        (BD, "X....xX....o"),
                    ],
                    &[(SD, "...X.....Xgg"), (BD, "X....xX.o...")],
                ],
            ),
            Groove::new(
                "Side stick",
                [
                    &[
                        (HH, "x.ox.ox.ox.o"),
                        (SS, "...X.....X.."),
                        (BD, "X....xx....."),
                    ],
                    &[(SS, "...X.....X.y"), (BD, "X....xx....y")],
                ],
                [
                    &[
                        (RD, "x.ox.ox.ox.o"),
                        (HP, "...o.....o.."),
                        (SD, "...X.....X.."),
                        (BD, "X....xx..o.."),
                    ],
                    &[(SD, "...X.g...X.?")],
                ],
            ),
            Groove::new(
                "Four on the floor",
                [
                    &[
                        (HH, "x.ox.ox.ox.o"),
                        (SD, "...X.....X.."),
                        (BD, "X..x..X..x.."),
                    ],
                    &[(SD, "...X.g...X..")],
                ],
                [
                    &[
                        (OH, "x..x..x..x.."),
                        (HH, "..o..o..o..o"),
                        (SD, "...X.....X.."),
                        (BD, "X..x..X..x.."),
                    ],
                    &[(BD, "X..x..X.xx..")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, ".........xxX"), (BD, ".........x..")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "......Xxx..."),
                    (T1, ".........Xx."),
                    (T3, "...........X"),
                    (BD, "......x..x.."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "......X.xX.x"),
                    (T3, "......o.oo.o"),
                    (BD, "......x..x.."),
                ],
            },
            Fill {
                from: 1.0,
                lines: &[
                    (SD, "...Xxx......"),
                    (T1, "......Xxx..."),
                    (T3, ".........XxX"),
                    (HP, "...o..o..o.."),
                ],
            },
        ],
    },
    crash: 0.8,
    level: 1.0,
    laid_back_ms: 7.0,
};

pub static JAZZ: StyleBook = StyleBook {
    name: "Jazz",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Swing",
                [
                    &[
                        (RD, "o..x.oo..x.o"),
                        (HP, "...x.....x.."),
                        (SW, "x..X..x..X.."),
                        (SD, ".....?..?..?"),
                        (BD, "g..g..g..g.."),
                    ],
                    &[(SD, "..?..g.....?"), (BD, "g..g..g..g.y")],
                ],
                [
                    &[
                        (RD, "x..X.xx..X.x"),
                        (HP, "...x.....x.."),
                        (SW, "x..X..x..X.."),
                        (SD, "..o..g..?..o"),
                        (BD, "g..g..g..g.."),
                    ],
                    &[(SD, ".....o..o..?"), (BD, "g.yg..g..g.o")],
                ],
            ),
            Groove::new(
                "Broken",
                [
                    &[
                        (RD, "o..x.oo..x.."),
                        (HP, "...x.....x.."),
                        (SW, "x..X..x..X.."),
                        (SD, "..?.....g..."),
                        (BD, "g..g..g..g.."),
                    ],
                    &[
                        (RD, "o..x..o..x.o"),
                        (SD, ".....?.....g"),
                        (BD, "g..g.og..g.."),
                    ],
                ],
                [
                    &[
                        (RD, "x..X..x..X.x"),
                        (HP, "...x.....x.."),
                        (SW, "x..X..x..X.."),
                        (SD, ".....x.....?"),
                        (BD, "g..g..g.xg.."),
                    ],
                    &[
                        (RD, "x..X.xx..X.."),
                        (SD, "..?..?..o..x"),
                        (BD, "g..g.xg..g.."),
                    ],
                ],
            ),
            Groove::new(
                "Two feel",
                [
                    &[
                        (HH, "o....oo....o"),
                        (OH, "...o.....o.."),
                        (SW, "x..X..x..X.."),
                        (SS, ".........o.."),
                        (BD, "o.....o....."),
                    ],
                    &[(SD, "..?..?......"), (BD, "o.....o....g")],
                ],
                [
                    &[
                        (RD, "o..x.oo..x.o"),
                        (HP, "...x.....x.."),
                        (SW, "x..X..x..X.."),
                        (SS, ".........o.."),
                        (BD, "o.....o....."),
                    ],
                    &[(SD, "..?..?..?...")],
                ],
            ),
            Groove::new(
                "Up-tempo",
                [
                    &[
                        (RD, "x..x..x..x.o"),
                        (HP, "...x.....x.."),
                        (SD, "........?..."),
                        (BD, "g..g..g..g.."),
                    ],
                    &[(RD, "x..x.ox..x.."), (SD, "..?........?")],
                ],
                [
                    &[
                        (RD, "X..x.oX..x.o"),
                        (HP, "...x.....x.."),
                        (SD, "..o.....o..."),
                        (BD, "g..g.og..g.."),
                    ],
                    &[(RD, "X..x..X..x.o"), (SD, ".....x..?..o")],
                ],
            ),
            Groove::new(
                "Loose",
                [
                    &[
                        (RD, "x....ox..x.."),
                        (HP, "...x.....x.."),
                        (SW, "x..X..x..X.."),
                        (SD, "...?.o......"),
                        (BD, "o.......o..."),
                    ],
                    &[(RD, "x..x..x....o"), (BD, "o....o..o...")],
                ],
                [
                    &[
                        (RB, "x....x...x.."),
                        (HP, "...x.....x.."),
                        (SD, "..o..?..o..?"),
                        (BD, "o....o..o..."),
                    ],
                    &[(RB, "x..x....x..x")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "......oxox.x"),
                    (BD, "..........x."),
                    (HP, ".........x.."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "......xo...."),
                    (T1, "........xo.."),
                    (T3, "..........ox"),
                    (HP, ".........x.."),
                ],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (SD, ".........oox"),
                    (BD, "...........o"),
                    (HP, ".........x.."),
                ],
            },
            Fill {
                from: 1.0,
                lines: &[
                    (SD, "...x.oo..x.."),
                    (T1, "....o......o"),
                    (T3, ".......ox..."),
                    (BD, "........x..o"),
                    (HP, "...x.....x.."),
                ],
            },
        ],
    },
    crash: 0.6,
    level: 1.6,
    laid_back_ms: 0.0,
};

pub static COUNTRY: StyleBook = StyleBook {
    name: "Country",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Train beat",
                [
                    &[
                        (SD, "ggoggggoggoggggo"),
                        (BD, "x...x...x...x..."),
                        (HP, "..o...o...o...o."),
                    ],
                    &[(SD, "ggoggggoggogggoo")],
                ],
                [
                    &[
                        (SD, "ooxoooxoooxoooxo"),
                        (BD, "X...x...X...x..."),
                        (HP, "..o...o...o...o."),
                    ],
                    &[(SD, "ooxoooxoooxooxxx")],
                ],
            ),
            Groove::new(
                "Two-step",
                [
                    &[
                        (HH, "x...x...x...x..."),
                        (SS, "....X.......X..."),
                        (BD, "X.......X......."),
                    ],
                    &[(HH, "x...x...x...x.o."), (BD, "X.......X.....y.")],
                ],
                [
                    &[
                        (RD, "x.o.x.o.x.o.x.o."),
                        (HP, "....o.......o..."),
                        (SD, "....X.......X..."),
                        (BD, "X.......X.x....."),
                    ],
                    &[(BD, "X.....x.X.......")],
                ],
            ),
            Groove::new(
                "Country rock",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "....X.......X..."),
                        (BD, "X.....x.x......."),
                    ],
                    &[(SD, "....X.......X..?"), (BD, "X.....x.x.x.....")],
                ],
                [
                    &[
                        (OH, "x...x...x...x..."),
                        (SD, "....X.......X..."),
                        (BD, "X..x..x.X......."),
                    ],
                    &[(BD, "X..x..x.X.x.....")],
                ],
            ),
            Groove::new(
                "Honky-tonk shuffle",
                [
                    &[
                        (HH, "x.ox.ox.ox.o"),
                        (SS, "...X.....X.."),
                        (BD, "X.....X....."),
                    ],
                    &[(BD, "X.....X....y")],
                ],
                [
                    &[
                        (RD, "x.ox.ox.ox.o"),
                        (HP, "...o.....o.."),
                        (SD, "...X.....X.."),
                        (BD, "X.....X....."),
                    ],
                    &[(SD, "...X.g...X.g")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............xxxX"), (BD, "............x...")],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........xoxoxoxX"), (BD, "........x...x...")],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (SD, "............x..."),
                    (T1, "..............x."),
                    (T3, "...............X"),
                    (BD, "............x..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X.xx...."),
                    (T3, "............x.xX"),
                    (BD, "........x...x..."),
                ],
            },
        ],
    },
    crash: 0.7,
    level: 1.15,
    laid_back_ms: 0.0,
};
