//! 6/8 and 12/8: two or four slow beats of three eighths each, so 6 or 12 steps
//! (twice as many for a groove with sixteenths).

use super::super::kit::Piece::{
    HatClosed as HH, HatOpen as OH, HatPedal as HP, Kick as BD, Ride as RD, SideStick as SS,
    Snare as SD, TomHigh as T1, TomLow as T3, TomMid as T2,
};
use super::super::patterns::{Bars, Fill, Groove};
use super::Style;

pub fn six_eight(style: Style) -> Option<Bars> {
    Some(match style {
        Style::Rock => ROCK_6,
        Style::Pop => POP_6,
        Style::Ballad => BALLAD_6,
        Style::Soul => SOUL_6,
        Style::Blues => BLUES_6,
        _ => return None,
    })
}

pub fn twelve_eight(style: Style) -> Option<Bars> {
    Some(match style {
        Style::Ballad => BALLAD_12,
        Style::Soul => SOUL_12,
        Style::Blues => BLUES_12,
        _ => return None,
    })
}

static ROCK_6: Bars = Bars {
    grooves: &[
        Groove::new(
            "Six-eight",
            [
                &[(HH, "Xooxoo"), (SD, "...X.."), (BD, "X.....")],
                &[(SD, "...X.?"), (BD, "X.x..y")],
            ],
            [
                &[(OH, "X..x.."), (SD, "...X.."), (BD, "X.x..x")],
                &[(SD, "...X.?"), (BD, "X.xx.x")],
            ],
        ),
        Groove::new(
            "Driving",
            [
                &[
                    (HH, "X.o.o.x.o.o."),
                    (SD, "......X....?"),
                    (BD, "X...x......."),
                ],
                &[(BD, "X...x.....x.")],
            ],
            [
                &[
                    (RD, "X.o.o.x.o.o."),
                    (HP, "......o....."),
                    (SD, "......X....."),
                    (BD, "X.x.x.....x."),
                ],
                &[(SD, "......X..?.?"), (BD, "X...x...x...")],
            ],
        ),
        Groove::new(
            "Big and slow",
            [
                &[(HH, "Xooxoo"), (SD, ".....?"), (BD, "X..x.y")],
                &[(SD, "X....."), (BD, "...x.x")],
            ],
            [
                &[(OH, "X..x.."), (SD, ".....?"), (BD, "X.xx..")],
                &[(SD, "X....x"), (BD, "..xx..")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 1.0,
            lines: &[(SD, "...xXX"), (BD, "...X..")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "......XxX..."),
                (T1, ".........Xx."),
                (T3, "...........X"),
                (BD, "......x....."),
            ],
        },
        Fill {
            from: 0.0,
            lines: &[
                (SD, "Xxx..."),
                (T1, "...Xx."),
                (T3, ".....X"),
                (BD, "x..x.."),
            ],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "......X..X.."),
                (T3, "......x..x.."),
                (BD, "........x..x"),
            ],
        },
    ],
};

static POP_6: Bars = Bars {
    grooves: &[
        Groove::new(
            "Sway",
            [
                &[(HH, "xooxoo"), (SD, "...X.."), (BD, "X....x")],
                &[(BD, "X.x...")],
            ],
            [
                &[(OH, "x..x.."), (SD, "...X.."), (BD, "X.x..x")],
                &[(SD, "...X.?"), (BD, "X.xx..")],
            ],
        ),
        Groove::new(
            "Sixteenths",
            [
                &[
                    (HH, "xgogogxgogog"),
                    (SD, "......X....."),
                    (BD, "X.......x..."),
                ],
                &[(BD, "X...x.......")],
            ],
            [
                &[
                    (RD, "x.o.o.x.o.o."),
                    (SD, "......X....?"),
                    (BD, "X...x...x..."),
                ],
                &[(BD, "X.x.....x.x.")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 1.0,
            lines: &[(SD, "...xxX"), (BD, "...x..")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "......x.xx.."),
                (T3, "..........xX"),
                (BD, "......x....."),
            ],
        },
        Fill {
            from: 1.0,
            lines: &[
                (T1, "...x.."),
                (T2, "....x."),
                (T3, ".....X"),
                (BD, "...x.."),
            ],
        },
    ],
};

static BALLAD_6: Bars = Bars {
    grooves: &[
        Groove::new(
            "Side stick",
            [
                &[(HH, "oggogg"), (SS, "...x.."), (BD, "x.....")],
                &[(BD, "x....o")],
            ],
            [
                &[
                    (RD, "xooxoo"),
                    (HP, "...g.."),
                    (SD, "...X.."),
                    (BD, "X....x"),
                ],
                &[(SD, "...X.g"), (BD, "X.o..x")],
            ],
        ),
        Groove::new(
            "Slow dance",
            [
                &[
                    (HH, "x.o.oox.o.o."),
                    (SD, "......x....."),
                    (BD, "x.........o."),
                ],
                &[(BD, "x...o.....o.")],
            ],
            [
                &[
                    (RD, "x.o.o.x.o.o."),
                    (HP, "......o....."),
                    (SD, "......X....?"),
                    (BD, "X...x.....x."),
                ],
                &[(BD, "X...x.......")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 1.0,
            lines: &[(T1, "...x.."), (T3, "....xx"), (BD, "...o..")],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "...oxx"), (BD, "...o..")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "......x....."),
                (T1, "........xx.."),
                (T3, "..........xX"),
                (BD, "......x....."),
            ],
        },
    ],
};

static SOUL_6: Bars = Bars {
    grooves: &[
        Groove::new(
            "Slow soul",
            [
                &[(HH, "xooxoo"), (SD, "...X.."), (BD, "X.x...")],
                &[(SD, "...X.g"), (BD, "X.x..x")],
            ],
            [
                &[
                    (RD, "xooxoo"),
                    (HP, "...o.."),
                    (SD, "...X.g"),
                    (BD, "X.x..x"),
                ],
                &[(SD, "..gX.g"), (BD, "X....x")],
            ],
        ),
        Groove::new(
            "Gospel six",
            [
                &[
                    (HH, "x.o.oox.o.oo"),
                    (SD, "...g..X...g."),
                    (BD, "X...x......."),
                ],
                &[(SD, "...g..X..g.?"), (BD, "X...x.....x.")],
            ],
            [
                &[
                    (RD, "x.x.x.x.x.x."),
                    (HP, "......o....."),
                    (SD, "..g...X..g.g"),
                    (BD, "X...x.....x."),
                ],
                &[(SD, "..g...X..g.x"), (BD, "X...x...x...")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 1.0,
            lines: &[(SD, "...X.x"), (BD, "...x.x")],
        },
        Fill {
            from: 1.0,
            lines: &[
                (SD, "......XxXx.."),
                (T3, "..........xX"),
                (BD, "......x...x."),
            ],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "......X..xxX"), (BD, "......x..x..")],
        },
    ],
};

static BLUES_6: Bars = Bars {
    grooves: &[
        Groove::new(
            "Slow six",
            [
                &[(HH, "xooxoo"), (SD, "...X.."), (BD, "X....x")],
                &[(SD, "...X.?"), (BD, "X.y..x")],
            ],
            [
                &[
                    (RD, "xooxoo"),
                    (HP, "...o.."),
                    (SD, "...X.."),
                    (BD, "X.x..x"),
                ],
                &[(SD, "...Xgg")],
            ],
        ),
        Groove::new(
            "Rolling",
            [
                &[(HH, "X.ox.o"), (SD, "..gX.g"), (BD, "X..o.x")],
                &[(SD, "..gX.?"), (BD, "X.yo..")],
            ],
            [
                &[
                    (RD, "X.ox.o"),
                    (HP, "...o.."),
                    (SD, "o.oX.o"),
                    (BD, "X..o.x"),
                ],
                &[(BD, "X.xo..")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 1.0,
            lines: &[(SD, "...Xxx"), (BD, "...x..")],
        },
        Fill {
            from: 1.0,
            lines: &[(SD, "...X.."), (T3, "....xX"), (BD, "...x..")],
        },
        Fill {
            from: 0.0,
            lines: &[
                (SD, "Xxx..."),
                (T1, "...Xx."),
                (T3, ".....X"),
                (BD, "x..x.."),
            ],
        },
    ],
};

static BALLAD_12: Bars = Bars {
    grooves: &[
        Groove::new(
            "Side stick",
            [
                &[
                    (HH, "oggoggoggogg"),
                    (SS, "...x.....x.."),
                    (BD, "x.o...x....."),
                ],
                &[(BD, "x.o...x....o")],
            ],
            [
                &[
                    (RD, "xooxooxooxoo"),
                    (HP, "...g.....g.."),
                    (SD, "...X.....X.."),
                    (BD, "X.x...X....o"),
                ],
                &[(SD, "...X.....X.g")],
            ],
        ),
        Groove::new(
            "Fifties",
            [
                &[
                    (HH, "xxxxxxxxxxxx"),
                    (SD, "...X.....X.."),
                    (BD, "X.....x....."),
                ],
                &[(BD, "X....xx.....")],
            ],
            [
                &[
                    (RD, "xxxxxxxxxxxx"),
                    (SD, "...X.....X.."),
                    (BD, "X....xX....x"),
                ],
                &[(SD, "...X.....Xxx"), (BD, "X....xX.....")],
            ],
        ),
    ],
    fills: &[
        Fill {
            from: 3.0,
            lines: &[
                (T1, ".........x.."),
                (T3, "..........xx"),
                (BD, ".........o.."),
            ],
        },
        Fill {
            from: 3.0,
            lines: &[(SD, ".........oxx"), (BD, ".........o..")],
        },
        Fill {
            from: 2.0,
            lines: &[
                (SD, "......x....."),
                (T1, ".......xx..."),
                (T3, ".........xxX"),
                (BD, "......x..x.."),
            ],
        },
    ],
};

static SOUL_12: Bars = Bars {
    grooves: &[
        Groove::new(
            "Slow soul",
            [
                &[
                    (HH, "xooxooxooxoo"),
                    (SD, "...X.....X.."),
                    (BD, "X.x...X....x"),
                ],
                &[(BD, "X.x..xX.....")],
            ],
            [
                &[
                    (RD, "xooxooxooxoo"),
                    (HP, "...o.....o.."),
                    (SD, "...X.g...X.g"),
                    (BD, "X.x..xX.x..x"),
                ],
                &[(SD, "...X.g..gX.g"), (BD, "X.x...X.x...")],
            ],
        ),
        Groove::new(
            "Gospel",
            [
                &[
                    (HH, "x.oxoox.oxoo"),
                    (SD, "..gX..g..X.g"),
                    (BD, "X....xX.x..."),
                ],
                &[(SD, "..gX..g..X.?"), (BD, "X....xX....x")],
            ],
            [
                &[
                    (RD, "xooxooxooxoo"),
                    (HP, "...o.....o.."),
                    (SD, "..gX.gg.gX.g"),
                    (BD, "X.x..xX.x..."),
                ],
                &[(BD, "X....xX.x..x")],
            ],
        ),
    ],
    fills: BLUES_12.fills,
};

static BLUES_12: Bars = Bars {
    grooves: &[
        Groove::new(
            "Slow twelve",
            [
                &[
                    (HH, "xooxooxooxoo"),
                    (SD, "...X.....X.."),
                    (BD, "X....xx....."),
                ],
                &[(SD, "...X.?...X.?"), (BD, "X....xx.y...")],
            ],
            [
                &[
                    (RD, "xooxooxooxoo"),
                    (HP, "...o.....o.."),
                    (SD, "...X.....X.."),
                    (BD, "X.x..xX....x"),
                ],
                &[(SD, "...X.....Xgg"), (BD, "X....xX.x...")],
            ],
        ),
        Groove::new(
            "Slow drag",
            [
                &[
                    (HH, "x.o.o.x.o.oox.o.o.x.o.oo"),
                    (SD, "......X...........X....."),
                    (BD, "X.........x.x..........."),
                ],
                &[
                    (SD, "......X..?........X..?.?"),
                    (BD, "X.........x.x...x......."),
                ],
            ],
            [
                &[
                    (RD, "x.o.o.x.o.o.x.o.o.x.o.o."),
                    (HP, "......o...........o....."),
                    (SD, "......X....g......X...?."),
                    (BD, "X...x.....x.X.........x."),
                ],
                &[(BD, "X.........x.X...x.....x.")],
            ],
        ),
        Groove::new(
            "Side stick",
            [
                &[
                    (HH, "ogoogoogoogo"),
                    (SS, "...X.....X.."),
                    (BD, "X....xX....."),
                ],
                &[(SS, "...X.....X.y"), (BD, "X....xX....x")],
            ],
            [
                &[
                    (RD, "x.ox.ox.ox.o"),
                    (HP, "...o.....o.."),
                    (SD, "...X..g..X.."),
                    (BD, "X....xX.x..."),
                ],
                &[(SD, "...X..g..X.?")],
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
            from: 1.0,
            lines: &[
                (SD, "...Xxx......"),
                (T1, "......Xxx..."),
                (T3, ".........XxX"),
                (HP, "...o..o..o.."),
            ],
        },
        Fill {
            from: 3.0,
            lines: &[
                (SD, "..................X.xxXX"),
                (BD, "..................x....."),
            ],
        },
    ],
};
