//! Pop, ballad, disco, funk, soul and hip-hop.

use super::super::kit::Piece::{
    HatClosed as HH, HatOpen as OH, HatPedal as HP, Kick as BD, Ride as RD, RideBell as RB,
    SideStick as SS, Snare as SD, TomHigh as T1, TomLow as T3, TomMid as T2,
};
use super::super::patterns::{Bars, Fill, Groove, StyleBook};

pub static POP: StyleBook = StyleBook {
    name: "Pop",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Light",
                [
                    &[
                        (HH, "x.ogx.ogx.ogx.og"),
                        (SS, "....X.......X..."),
                        (BD, "X.......x.x....."),
                    ],
                    &[
                        (HH, "x.ogx.ogx.ogx.oo"),
                        (SS, "....X.......X..y"),
                        (BD, "X......yx.x....."),
                    ],
                ],
                [
                    &[
                        (RD, "x.o.x.o.x.o.x.o."),
                        (HP, "....o.......o..."),
                        (SD, "....X..?....X..."),
                        (BD, "X..x..x.x......."),
                    ],
                    &[(SD, "....X..?.?..X..?"), (BD, "X..x..x.x.x.....")],
                ],
            ),
            Groove::new(
                "Radio",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "....X..?.?..X..."),
                        (BD, "X..x....x..x...."),
                    ],
                    &[
                        (HH, "x.o.x.o.x.o.x..."),
                        (OH, "..............o."),
                        (BD, "X..x....x..x..y."),
                    ],
                ],
                [
                    &[
                        (HH, "XgogXgogXgogXgog"),
                        (SD, "....X.......X..."),
                        (BD, "X...x..xx...x..."),
                    ],
                    &[
                        (HH, "XgogXgogXgogXg.."),
                        (OH, "..............x."),
                        (BD, "X...x..xx...x..y"),
                    ],
                ],
            ),
            Groove::new(
                "Sixteenths",
                [
                    &[
                        (HH, "xgogxgogxgogxgog"),
                        (SD, "....X.......X..."),
                        (BD, "X.....x...x....."),
                    ],
                    &[(SD, "....X..g.g..X..."), (BD, "X.....x...x..y..")],
                ],
                [
                    &[
                        (HH, "XgogXgogXgogXgog"),
                        (SD, "....X.......X..?"),
                        (BD, "X..x..x.X.x....."),
                    ],
                    &[(BD, "X..x..x.X.x..x..")],
                ],
            ),
            Groove::new(
                "Dance",
                [
                    &[
                        (HH, "o.x.o.x.o.x.o.x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(HH, "o.x.o.x.o.x.o.xo")],
                ],
                [
                    &[
                        (HH, "o...o...o...o..."),
                        (OH, "..x...x...x...x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(SD, "....X.......X..?"), (BD, "X...X...X...X.y.")],
                ],
            ),
            Groove::new(
                "Half-time",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "........X......."),
                        (BD, "X......x..x....."),
                    ],
                    &[(HH, "x.o.x.o.x.o.xoo."), (BD, "X.....x....x..y.")],
                ],
                [
                    &[
                        (RD, "x...x...x...x..."),
                        (HH, "..o...o...o...o."),
                        (SD, "........X......?"),
                        (BD, "X..x...x..x....."),
                    ],
                    &[(BD, "X..x...x..x..x..")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............x.xX"), (BD, "............x...")],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............Xx.."),
                    (T3, "..............Xx"),
                    (BD, "............x..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........x.gxX.gx"),
                    (BD, "........X.....x."),
                    (HP, "........o...o..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X..x...."),
                    (T1, "..........x.x..."),
                    (T2, ".............x.."),
                    (T3, "..............xX"),
                    (BD, "........x...x..."),
                ],
            },
        ],
    },
    crash: 0.8,
    level: 1.0,
    laid_back_ms: 1.0,
};

pub static BALLAD: StyleBook = StyleBook {
    name: "Ballad",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Side stick",
                [
                    &[
                        (HH, "o.g.o.g.o.g.o.g."),
                        (SS, "....x.......x..."),
                        (BD, "x.......x......."),
                    ],
                    &[(BD, "x......ox.......")],
                ],
                [
                    &[
                        (RD, "o.g.o.g.o.g.o.g."),
                        (HP, "....g.......g..."),
                        (SD, "....x.......x..."),
                        (BD, "x......ox.o....."),
                    ],
                    &[(SD, "....x.......x..?")],
                ],
            ),
            Groove::new(
                "Soft backbeat",
                [
                    &[
                        (HH, "o.g.o.g.o.g.o.g."),
                        (SD, "....x..?....x..."),
                        (BD, "x.....o.x......."),
                    ],
                    &[(BD, "x.....o.x.o.....")],
                ],
                [
                    &[
                        (RD, "x.o.x.o.x.o.x.o."),
                        (SD, "....X.......X..."),
                        (BD, "X.....x.X.x....."),
                    ],
                    &[(SD, "....X..?....X..?")],
                ],
            ),
            Groove::new(
                "Slow triplets",
                [
                    &[
                        (HH, "xooxooxooxoo"),
                        (SS, "...x.....x.."),
                        (BD, "x....ox....."),
                    ],
                    &[(BD, "x....ox....o")],
                ],
                [
                    &[
                        (RD, "xooxooxooxoo"),
                        (SD, "...X.....X.."),
                        (BD, "X....xX....."),
                    ],
                    &[(SD, "...X.....X.g"), (BD, "X....xX.x...")],
                ],
            ),
            Groove::new(
                "Power ballad",
                [
                    &[
                        (HH, "x...x...x...x..."),
                        (SD, "....X.......X..."),
                        (BD, "X.......X......."),
                    ],
                    &[(BD, "X.......X.x.....")],
                ],
                [
                    &[
                        (OH, "x...x...x...x..."),
                        (SD, "....X.......X..."),
                        (BD, "X......xX......."),
                    ],
                    &[(BD, "X......xX.x...x.")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............x..."),
                    (T3, "..............xx"),
                    (BD, "............o..."),
                ],
            },
            Fill {
                from: 3.0,
                lines: &[(SD, "............o.xx"), (BD, "............o...")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........x......."),
                    (T1, "..........x.x..."),
                    (T2, ".............x.."),
                    (T3, "..............xX"),
                    (BD, "........x...x..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (T1, "........x..x...."),
                    (T3, "............x.xx"),
                    (BD, "........o.....o."),
                ],
            },
        ],
    },
    crash: 0.65,
    level: 1.25,
    laid_back_ms: 5.0,
};

pub static DISCO: StyleBook = StyleBook {
    name: "Disco",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Classic",
                [
                    &[
                        (HH, "x...x...x...x..."),
                        (OH, "..x...x...x...x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(SD, "....X.......X..?")],
                ],
                [
                    &[
                        (HH, "x...x...x...x..."),
                        (OH, "..X...X...X...X."),
                        (SD, "....X.......X.g."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(BD, "X...X...X...X.x.")],
                ],
            ),
            Groove::new(
                "Sixteenths",
                [
                    &[
                        (HH, "xoooxoooxoooxooo"),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(HH, "xoooxoooxoooxo.."), (OH, "..............x.")],
                ],
                [
                    &[
                        (HH, "xo.oxo.oxo.oxo.o"),
                        (OH, "..x...x...x...x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(SD, "....X..?....X..g")],
                ],
            ),
            Groove::new(
                "Cowbell",
                [
                    &[
                        (RB, "x...x...x...x..."),
                        (HH, "..x...x...x...x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(RB, "x...x...x..xx...")],
                ],
                [
                    &[
                        (RB, "x.x.x.x.x.x.x.x."),
                        (OH, "..x...x...x...x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(BD, "X...X...X...X..x")],
                ],
            ),
            Groove::new(
                "Boogie",
                [
                    &[
                        (HH, "x.oox.oox.oox.oo"),
                        (SD, "....X.......X..."),
                        (BD, "X......xX.x....."),
                    ],
                    &[(BD, "X..x...xX.x.....")],
                ],
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (OH, "......x.......x."),
                        (SD, "....X.......X..."),
                        (BD, "X..xX..xX..xX..."),
                    ],
                    &[(SD, "....X.......X.gg")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............XxXx"), (BD, "............X...")],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........x.xxX.xX"), (BD, "........X...X...")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (T1, "........X.x....."),
                    (T2, "...........x.x.."),
                    (T3, "..............xX"),
                    (BD, "........X...X..."),
                ],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............Xx.."),
                    (T3, "..............Xx"),
                    (BD, "............X..."),
                ],
            },
        ],
    },
    crash: 0.8,
    level: 1.0,
    laid_back_ms: 0.0,
};

pub static FUNK: StyleBook = StyleBook {
    name: "Funk",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Pocket",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "....X..g.g..X..g"),
                        (BD, "X.x.......x....."),
                    ],
                    &[(BD, "X.x....x..x..y..")],
                ],
                [
                    &[
                        (HH, "xoooxoooxoooxooo"),
                        (SD, "....X..g.g..X..g"),
                        (BD, "X.x....x..x..x.."),
                    ],
                    &[(HH, "xoooxoooxoooxo.."), (OH, "..............x.")],
                ],
            ),
            Groove::new(
                "Ghost notes",
                [
                    &[
                        (HH, "xgogxgogxgogxgog"),
                        (SD, ".g..X..g.g.gX..g"),
                        (BD, "X.....x...x....."),
                    ],
                    &[(SD, ".g..X..g.gg.X.g."), (BD, "X..x......x..x..")],
                ],
                [
                    &[
                        (RD, "x.o.x.o.x.o.x.o."),
                        (SD, ".g..X..g.g.gX..g"),
                        (BD, "X..x..x...x..x.."),
                    ],
                    &[(BD, "X.x...x..xx..x..")],
                ],
            ),
            Groove::new(
                "Displaced",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "....X..g.gX....g"),
                        (BD, "X.x.....x....x.."),
                    ],
                    &[(SD, "....X..g.g..X..X"), (BD, "X.x....x..x.....")],
                ],
                [
                    &[
                        (RB, "x...x...x...x..."),
                        (SD, "....X..g.gX....g"),
                        (BD, "X.x...x.x....x.."),
                    ],
                    &[(SD, "....X..g.g..X..X")],
                ],
            ),
            Groove::new(
                "Linear",
                [
                    &[
                        (HH, "x.x..x.x.x..x.x."),
                        (SD, "....X..g...gX..g"),
                        (BD, "X..x..x...x..x.."),
                    ],
                    &[(HH, "x.x..x.x.x..x..."), (OH, "..............x.")],
                ],
                [
                    &[
                        (HH, "x.xo.xox.xo.x.xo"),
                        (SD, "....X..g...gX..g"),
                        (BD, "X..x..x.x.x..x.."),
                    ],
                    &[(BD, "X..x..x.x.x...x.")],
                ],
            ),
            Groove::new(
                "Open hat",
                [
                    &[
                        (HH, "x.x.x.x.x.x.x..."),
                        (OH, "..............X."),
                        (SD, "....X..g.g..X..."),
                        (BD, "X..x...x..x....."),
                    ],
                    &[(HH, "x.x.x...x.x.x..."), (OH, "......X.......X.")],
                ],
                [
                    &[
                        (HH, "x...x...x...x..."),
                        (OH, "..x...X...x...X."),
                        (SD, "....X..g.g..X..g"),
                        (BD, "X..x...x..xx...."),
                    ],
                    &[(BD, "X..x...x..x..x..")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............xgxX"), (BD, "............x.x.")],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........Xgxg.xgX"), (BD, "........X...x.x.")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........x..x..x."),
                    (BD, ".........xx.xx.x"),
                    (HP, "........o...o..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........xgx....."),
                    (T1, "...........xx..."),
                    (T3, ".............xxX"),
                    (BD, "........x.....x."),
                ],
            },
        ],
    },
    crash: 0.8,
    level: 1.0,
    laid_back_ms: 4.0,
};

pub static SOUL: StyleBook = StyleBook {
    name: "Soul / R&B",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Backbeat",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "....X.......X..."),
                        (BD, "X.....x.x......."),
                    ],
                    &[(SD, "....X..?....X..?"), (BD, "X.....x.x.x.....")],
                ],
                [
                    &[
                        (RD, "x.o.x.o.x.o.x.o."),
                        (SD, "....X.......X..?"),
                        (BD, "X..x..x.x.x....."),
                    ],
                    &[(BD, "X..x..x.x..x..x.")],
                ],
            ),
            Groove::new(
                "Motown",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "X...X...X...X..."),
                        (BD, "X.....x.X.....x."),
                    ],
                    &[(SD, "X...X...X...X.xx")],
                ],
                [
                    &[
                        (OH, "x...x...x...x..."),
                        (SD, "X...X...X...X..."),
                        (BD, "X..x..x.X..x..x."),
                    ],
                    &[(SD, "X...X...X...XxXx")],
                ],
            ),
            Groove::new(
                "Slow jam",
                [
                    &[
                        (HH, "x.ogx.ogx.ogx.og"),
                        (SS, "....X.......X..."),
                        (BD, "X......x..x....."),
                    ],
                    &[(HH, "x.ogx.ogx.ogxgoo"), (BD, "X......x..x..y..")],
                ],
                [
                    &[
                        (HH, "xgogxgogxgogxgog"),
                        (SD, "....X.......X..?"),
                        (BD, "X..x...x..x....."),
                    ],
                    &[(BD, "X..x...x..x...x.")],
                ],
            ),
            Groove::new(
                "Memphis",
                [
                    &[
                        (HH, "x.x.x.x.x.x.x.x."),
                        (SD, "....X.......X..."),
                        (BD, "X.x.....X.x...x."),
                    ],
                    &[(BD, "X.x...x...x.....")],
                ],
                [
                    &[
                        (RD, "x...x...x...x..."),
                        (HP, "..o...o...o...o."),
                        (SD, "....X..g.g..X..."),
                        (BD, "X.x...x.X.x...x."),
                    ],
                    &[(SD, "....X..g.g..X..X")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............XxXx"), (BD, "............x...")],
            },
            Fill {
                from: 3.0,
                lines: &[(SD, "............x..X"), (BD, "............x.x.")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X.xxX..."),
                    (T3, ".............xxX"),
                    (BD, "........x...x..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........x.g.x.xX"), (BD, "........X..x..x.")],
            },
        ],
    },
    crash: 0.75,
    level: 1.0,
    laid_back_ms: 6.0,
};

pub static HIP_HOP: StyleBook = StyleBook {
    name: "Hip-hop",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Boom bap",
                [
                    &[
                        (HH, "x.o.x.o.x.o.x.o."),
                        (SD, "....X.......X..."),
                        (BD, "X.x.......x....."),
                    ],
                    &[(BD, "X.x....x..x.....")],
                ],
                [
                    &[
                        (HH, "x.o.x.o.x.o.x..."),
                        (OH, "..............x."),
                        (SD, "....X.......X..?"),
                        (BD, "X.x....x.xx....."),
                    ],
                    &[(BD, "X..x...x.xx..x..")],
                ],
            ),
            Groove::new(
                "Lazy",
                [
                    &[
                        (HH, "x..ox..ox..ox..o"),
                        (SD, "....X.......X..."),
                        (BD, "X......x..x....."),
                    ],
                    &[(SD, "....X..?....X..."), (BD, "X..x......x....x")],
                ],
                [
                    &[
                        (HH, "x.oox.oox.oox.oo"),
                        (SD, "....X..g....X..."),
                        (BD, "X..x...x..x....."),
                    ],
                    &[(BD, "X..x...x..x..x.x")],
                ],
            ),
            Groove::new(
                "Trap",
                [
                    &[
                        (HH, "x.x.x.x.x.x.xxxx"),
                        (SD, "........X......."),
                        (BD, "X.....x....x...."),
                    ],
                    &[(HH, "x.x.xxx.x.x.x.x."), (BD, "X.....x.......x.")],
                ],
                [
                    &[
                        (HH, "xoxoxoxoxoxoxxxx"),
                        (OH, "......x........."),
                        (SD, "........X......."),
                        (BD, "X..x..x....x..x."),
                    ],
                    &[(HH, "xoxxxoxoxoxxxoxo"), (BD, "X..x......x...x.")],
                ],
            ),
            Groove::new(
                "Old school",
                [
                    &[
                        (HH, "x.x.x.x.x.x.x.x."),
                        (SD, "....X.......X..."),
                        (BD, "X.....x.X......."),
                    ],
                    &[(BD, "X..x..x.X.......")],
                ],
                [
                    &[
                        (HH, "x.x.x.x.x.x.x.x."),
                        (RB, "x..x..x...x.x..."),
                        (SD, "....X.......X..."),
                        (BD, "X..x..x.X.x....."),
                    ],
                    &[(SD, "....X.......X.xx")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............x.xx"), (BD, "............x...")],
            },
            Fill {
                from: 3.0,
                lines: &[(BD, "............x..x"), (SD, "..............x.")],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........X..x..x."), (BD, "........X.x.....")],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............x..."),
                    (T2, ".............x.."),
                    (T3, "..............xx"),
                ],
            },
        ],
    },
    crash: 0.6,
    level: 1.0,
    laid_back_ms: 8.0,
};
