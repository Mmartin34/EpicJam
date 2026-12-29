//! 3/4: twelve sixteenths, or nine triplets where the style swings.

use super::super::kit::Piece::{
    HatClosed as HH, HatOpen as OH, HatPedal as HP, Kick as BD, Ride as RD, RideBell as RB,
    SideStick as SS, Snare as SD, Sweep as SW, TomHigh as T1, TomLow as T3, TomMid as T2,
};
use super::super::patterns::{Bars, Fill, Groove};
use super::Style;

pub fn three_four(style: Style) -> Option<Bars> {
    Some(match style {
        Style::Rock => ROCK,
        Style::Ballad => BALLAD,
        Style::Blues => BLUES,
        Style::Jazz => JAZZ,
        Style::Country => COUNTRY,
        _ => return None,
    })
}

static ROCK: Bars = Bars {
    grooves: &[
        Groove::new(
            "Rock waltz",
            [
                &[
                    (HH, "X.o.x.o.x.o."),
                    (SD, "....x...X..?"),
                    (BD, "X..........."),
                ],
                &[(BD, "X.........y.")],
            ],
            [
                &[
                    (OH, "X...x...x..."),
                    (SD, "....X...X..."),
                    (BD, "X.....x....."),
                ],
                &[(BD, "X.x.......x."), (SD, "....X...X..?")],
            ],
        ),
        Groove::new(
            "Heavy three",
            [
                &[
                    (HH, "X.o.x.o.x.o."),
                    (SD, "........X..."),
                    (BD, "X.....x....."),
                ],
                &[(SD, "........X..?"), (BD, "X..x..x...y.")],
            ],
            [
                &[
                    (OH, "X...x...x..."),
                    (SD, "........X..."),
                    (BD, "X.x...x....."),
                ],
                &[(BD, "X.x..xx...x.")],
            ],
        ),
        Groove::new(
            "Backbeat over two bars",
            [
                &[
                    (HH, "X.o.x.o.x.o."),
                    (SD, "....X......."),
                    (BD, "X.......X..."),
                ],
                &[(SD, "X.......X..."), (BD, "....X.....y.")],
            ],
            [
                &[
                    (RD, "X.o.x.o.x.o."),
                    (SD, "....X......?"),
                    (BD, "X.....x.X..."),
                ],
                &[(SD, "X.......X..."), (BD, "..x.X.......")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 2.0,
            lines: &[(SD, "........xxXX"), (BD, "........X...")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "....X.xx...."),
                (T1, "........Xx.."),
                (T3, "..........XX"),
                (BD, "....X...X..."),
            ],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "....xXx....."),
                (T1, ".......xXx.."),
                (T3, "..........xX"),
                (HP, "....o...o..."),
            ],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "....X..X..X."),
                (T3, "....x..x..x."),
                (BD, ".....x..x..x"),
            ],
        },
    ],
};

static BALLAD: Bars = Bars {
    grooves: &[
        Groove::new(
            "Soft waltz",
            [
                &[
                    (HH, "o.g.o.g.o.g."),
                    (SS, "....o...x..."),
                    (BD, "x..........."),
                ],
                &[(BD, "x.........o.")],
            ],
            [
                &[
                    (RD, "x.o.x.o.x.o."),
                    (SD, "....x...x..."),
                    (BD, "x.....o....."),
                ],
                &[(SD, "....x...x..?"), (BD, "x.......o.o.")],
            ],
        ),
        Groove::new(
            "Snare on three",
            [
                &[
                    (HH, "o.g.o.g.o.g."),
                    (SS, "........x..."),
                    (BD, "x.....o....."),
                ],
                &[(BD, "x..o..o.....")],
            ],
            [
                &[
                    (RD, "x.o.x.o.x.o."),
                    (HP, "....g...g..."),
                    (SD, "........X..."),
                    (BD, "X.....x....."),
                ],
                &[(SD, "........X..?"), (BD, "X.....x...x.")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 2.0,
            lines: &[
                (T1, "........x..."),
                (T3, "..........xx"),
                (BD, "........o..."),
            ],
        },
        Fill {
            from: 2.0,
            lines: &[(SD, "........o.xx"), (BD, "........o...")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "....x......."),
                (T1, "......x.x..."),
                (T2, ".........x.."),
                (T3, "..........xX"),
                (BD, "....x...x..."),
            ],
        },
    ],
};

static BLUES: Bars = Bars {
    grooves: &[
        Groove::new(
            "Shuffle waltz",
            [
                &[(HH, "X.ox.ox.o"), (SD, "...x..X.."), (BD, "X........")],
                &[(SD, "...x..X.?"), (BD, "X....x...")],
            ],
            [
                &[
                    (RD, "X.ox.ox.o"),
                    (HP, "...o..o.."),
                    (SD, "...X..X.."),
                    (BD, "X....x..."),
                ],
                &[(SD, "...X.gX.?")],
            ],
        ),
        Groove::new(
            "Lazy three",
            [
                &[(HH, "x..x.ox.."), (SS, "......X.."), (BD, "x....x...")],
                &[(HH, "x.ox..x.o"), (BD, "x....x..y")],
            ],
            [
                &[
                    (RD, "x.ox.ox.o"),
                    (HP, "...o..o.."),
                    (SD, "......X.."),
                    (BD, "X..x.x..."),
                ],
                &[(SD, "..?...X.g"), (BD, "X..x.x..x")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 2.0,
            lines: &[(SD, "......xxX"), (BD, "......x..")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "...Xxx..."),
                (T1, "......Xx."),
                (T3, "........X"),
                (BD, "...x..x.."),
            ],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "...X.xX.x"), (T3, "...o.oo.o"), (BD, "...x..x..")],
        },
    ],
};

static JAZZ: Bars = Bars {
    grooves: &[
        Groove::new(
            "Jazz waltz",
            [
                &[
                    (RD, "x..x.ox.."),
                    (HP, "...x....."),
                    (SW, "x..X..X.."),
                    (SD, "..?.....?"),
                    (BD, "o.....g.."),
                ],
                &[(RD, "x..x.ox.o"), (SD, ".....g..."), (BD, "o....g...")],
            ],
            [
                &[
                    (RD, "x..X.xx.."),
                    (HP, "...x..x.."),
                    (SW, "x..X..X.."),
                    (SD, "..o..g..?"),
                    (BD, "o....og.."),
                ],
                &[(RD, "x.oX..x.o"), (SD, ".....o..o"), (BD, "o..g..o..")],
            ],
        ),
        Groove::new(
            "In one",
            [
                &[
                    (RD, "x.....x.."),
                    (HP, "...x....."),
                    (SW, "x..X..X.."),
                    (SS, "......o.."),
                    (BD, "x........"),
                ],
                &[(RD, "x..x.ox.."), (BD, "x.......g")],
            ],
            [
                &[
                    (RD, "x.ox..x.."),
                    (HP, "...x..x.."),
                    (SW, "x..X..X.."),
                    (SD, ".....?o.."),
                    (BD, "x....g..."),
                ],
                &[(SD, "..?..o..?"), (BD, "x.......o")],
            ],
        ),
        Groove::new(
            "Floating",
            [
                &[
                    (RD, "x.ox..x.o"),
                    (HP, "...x..x.."),
                    (SD, "..?..o..."),
                    (BD, "o.......o"),
                ],
                &[(RD, "x..x.o..x"), (SD, "..o.....?"), (BD, "o....o...")],
            ],
            [
                &[
                    (RB, "x....xx.."),
                    (HP, "...x..x.."),
                    (SD, "..x..?..o"),
                    (BD, "o..o....."),
                ],
                &[(RB, "x..x....x"), (SD, ".....x..?"), (BD, "o....o..o")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 2.0,
            lines: &[(SD, "......oox"), (BD, "........o")],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "...oxox.x"), (HP, "...x....."), (BD, ".......x.")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "...xo...."),
                (T1, ".....xo.."),
                (T3, ".......ox"),
                (HP, "...x....."),
            ],
        },
    ],
};

static COUNTRY: Bars = Bars {
    grooves: &[
        Groove::new(
            "Country waltz",
            [
                &[
                    (HH, "x...o...o..."),
                    (SS, "....x...x..."),
                    (BD, "X..........."),
                ],
                &[(HH, "x...o...o.o."), (BD, "X.........y.")],
            ],
            [
                &[
                    (RD, "x...x.o.x.o."),
                    (HP, "....o...o..."),
                    (SD, "....x...X..."),
                    (BD, "X..........."),
                ],
                &[(SD, "....x...X..?"), (BD, "X.....x.....")],
            ],
        ),
        Groove::new(
            "Train waltz",
            [
                &[
                    (SD, "ggggxgggxggo"),
                    (HP, "....o...o..."),
                    (BD, "X..........."),
                ],
                &[(SD, "ggggxggoxgoo")],
            ],
            [
                &[
                    (SD, "ooooxoooxooo"),
                    (HP, "....o...o..."),
                    (BD, "X.......x..."),
                ],
                &[(SD, "ooooxoooxoxx"), (BD, "X.....x.....")],
            ],
        ),
        Groove::new(
            "Shuffle waltz",
            [
                &[(HH, "x.ox.ox.o"), (SS, "...x..x.."), (BD, "X........")],
                &[(BD, "X.......y")],
            ],
            [
                &[
                    (RD, "x.ox.ox.o"),
                    (HP, "...o..o.."),
                    (SD, "...x..X.."),
                    (BD, "X....x..."),
                ],
                &[(SD, "...x.gX.g")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 2.0,
            lines: &[(SD, "........xxxX"), (BD, "........x...")],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "....xoxoxoxX"), (BD, "....x...x...")],
        },
        Fill {
            from: 2.0,
            lines: &[(SD, "......xxX"), (BD, "......x..")],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "...x.xX.x"), (BD, "...x..x..")],
        },
    ],
};
