//! Rock, punk and metal.

use super::super::kit::Piece::{
    HatClosed as HH, HatOpen as OH, HatPedal as HP, Kick as BD, Ride as RD, RideBell as RB,
    Snare as SD, TomHigh as T1, TomLow as T3, TomMid as T2,
};
use super::super::patterns::{Bars, Fill, Groove, StyleBook};

pub static ROCK: StyleBook = StyleBook {
    name: "Rock",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Straight",
                [
                    &[
                        (HH, "X.o.x.o.X.o.x.o."),
                        (SD, "....X.......X..?"),
                        (BD, "X.......X......."),
                    ],
                    &[(SD, "....X..?....X..."), (BD, "X.......X.x...y.")],
                ],
                [
                    &[
                        (OH, "X...x...X...x..."),
                        (SD, "....X.......X..."),
                        (BD, "X.....x.X.x....."),
                    ],
                    &[(SD, "....X.......X..?"), (BD, "X.x...x.X.x...y.")],
                ],
            ),
            Groove::new(
                "Driving",
                [
                    &[
                        (HH, "X.o.x.o.X.o.x.o."),
                        (SD, "....X..?.?..X..."),
                        (BD, "X.....x.X......."),
                    ],
                    &[
                        (HH, "X.o.x.o.X.o.x..."),
                        (OH, "..............x."),
                        (BD, "X.....x.X.x....."),
                    ],
                ],
                [
                    &[
                        (RD, "X.o.x.o.X.o.x.o."),
                        (HP, "....o.......o..."),
                        (SD, "....X.......X..."),
                        (BD, "X.x.....X.x....."),
                    ],
                    &[(SD, "....X..?....X..?"), (BD, "X.x...x..xx.....")],
                ],
            ),
            Groove::new(
                "Syncopated",
                [
                    &[
                        (HH, "X.o.x.o.X.o.x.o."),
                        (SD, "....X..g.g..X..."),
                        (BD, "X..x......X....."),
                    ],
                    &[(SD, "....X..g.g..X..?"), (BD, "X..x..y...X..y..")],
                ],
                [
                    &[
                        (RB, "x...x...x...x..."),
                        (SD, "....X..?....X..."),
                        (BD, "X.....x...X...y."),
                    ],
                    &[(SD, "....X.....g.X..."), (BD, "X..x..x.X.......")],
                ],
            ),
            Groove::new(
                "Half-time",
                [
                    &[
                        (HH, "X.o.x.o.x.o.x.o."),
                        (SD, "........X......?"),
                        (BD, "X.....x.......y."),
                    ],
                    &[(SD, "......?.X......."), (BD, "X..x........x...")],
                ],
                [
                    &[
                        (OH, "X...x...x...x..."),
                        (SD, "........X......."),
                        (BD, "X.x...x.....x..."),
                    ],
                    &[(BD, "X.x..x......x.x.")],
                ],
            ),
            Groove::new(
                "Tom groove",
                [
                    &[
                        (T3, "X.x.x.x.X.x.x.x."),
                        (SD, "....X.......X..."),
                        (BD, "X.......X......."),
                    ],
                    &[
                        (T3, "X.x.x.x.X.x.x..."),
                        (T1, "..............x."),
                        (BD, "X.....x.X......."),
                    ],
                ],
                [
                    &[
                        (OH, "X...x...X...x..."),
                        (T3, "..x...x...x...x."),
                        (SD, "....X.......X..."),
                        (BD, "X...x...X...x..."),
                    ],
                    &[(BD, "X...x...X.x.x...")],
                ],
            ),
            Groove::new(
                "Sixteenths",
                [
                    &[
                        (HH, "xgogxgogxgogxgog"),
                        (SD, "....X.......X..."),
                        (BD, "X......xX......."),
                    ],
                    &[(HH, "xgogxgogxgogxgoo"), (BD, "X..x...xX..y....")],
                ],
                [
                    &[
                        (HH, "XgogXgogXgogXgog"),
                        (SD, "....X.......X..?"),
                        (BD, "X.x....xX.x....."),
                    ],
                    &[(BD, "X.x..x.xX.x...y.")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............xxXX"), (BD, "............X...")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X.xx...."),
                    (T1, "............Xx.."),
                    (T3, "..............XX"),
                    (BD, "........X...X..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........xXx....."),
                    (T1, "..........xX...."),
                    (T2, "............xX.."),
                    (T3, "..............xX"),
                    (HP, "........o...o..."),
                ],
            },
            Fill {
                from: 1.0,
                lines: &[
                    (SD, "....XxXx........"),
                    (T1, "........XxXx...."),
                    (T3, "............XxXX"),
                    (BD, "....x...x...x..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X..X..X."),
                    (T3, "........x..x..x."),
                    (BD, ".........x..x..x"),
                ],
            },
        ],
    },
    crash: 0.95,
    level: 1.0,
    laid_back_ms: 1.5,
};

pub static PUNK: StyleBook = StyleBook {
    name: "Punk",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Classic",
                [
                    &[
                        (HH, "X.x.X.x.X.x.X.x."),
                        (SD, "....X.......X..."),
                        (BD, "X.x.....X.x....."),
                    ],
                    &[(BD, "X.x...x.X.x.....")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X.x...x.X.x...x."),
                    ],
                    &[(BD, "X.x...x.x.x...x.")],
                ],
            ),
            Groove::new(
                "Skate",
                [
                    &[
                        (HH, "X...X...X...X..."),
                        (SD, "..X...X...X...X."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(BD, "X...X...X..xX...")],
                ],
                [
                    &[
                        (RD, "X...X...X...X..."),
                        (SD, "..X...X...X...X."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(BD, "X..xX...X..xX...")],
                ],
            ),
            Groove::new(
                "D-beat",
                [
                    &[
                        (HH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X..x..x.X..x..x."),
                    ],
                    &[(BD, "X..x..x.X..x..xx")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X..x..x.X..x..x."),
                    ],
                    &[(SD, "....X.......X.x.")],
                ],
            ),
            Groove::new(
                "Pop punk",
                [
                    &[
                        (HH, "X.x.X.x.X.x.X.x."),
                        (SD, "....X.......X..."),
                        (BD, "X.....x.x.x....."),
                    ],
                    &[(BD, "X.....x...x...y.")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X..x..x..xx....."),
                    ],
                    &[(BD, "X..x..x..xx...x.")],
                ],
            ),
            Groove::new(
                "Floor tom",
                [
                    &[
                        (T3, "X.x.X.x.X.x.X.x."),
                        (SD, "....X.......X..."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(SD, "....X.......X.x.")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "....X.....x.X..."),
                        (BD, "X.x.....X.x....."),
                    ],
                    &[(BD, "X.x...x.X.x.....")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 3.0,
                lines: &[(SD, "............XXXX"), (BD, "............X.X.")],
            },
            Fill {
                from: 2.0,
                lines: &[(SD, "........X.X.XXXX"), (BD, "........X.X.X...")],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........XXXX...."),
                    (T1, "............XX.."),
                    (T3, "..............XX"),
                    (BD, "........X...X..."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X.X.X.X."),
                    (T3, "........X.X.X.X."),
                    (BD, "........X...X..."),
                ],
            },
        ],
    },
    crash: 1.0,
    level: 1.0,
    laid_back_ms: 0.0,
};

pub static METAL: StyleBook = StyleBook {
    name: "Metal",
    four_four: Bars {
        grooves: &[
            Groove::new(
                "Heavy",
                [
                    &[
                        (HH, "X.x.X.x.X.x.X.x."),
                        (SD, "....X.......X..."),
                        (BD, "X.xx....X.xx...."),
                    ],
                    &[(BD, "X.xx..x.X.xx..xx")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X.xx..xxX.xx..xx"),
                    ],
                    &[(BD, "X.xx..xxxxxx..xx")],
                ],
            ),
            Groove::new(
                "Double kick",
                [
                    &[
                        (RD, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "XxxxxxxxXxxxxxxx"),
                    ],
                    &[(RD, "X...X...X...X.x.")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "XxxxxxxxXxxxxxxx"),
                    ],
                    &[(SD, "....X.......X..X")],
                ],
            ),
            Groove::new(
                "Gallop",
                [
                    &[
                        (HH, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X.xxX.xxX.xxX.xx"),
                    ],
                    &[(BD, "X.xxX.xxX.xxXxxx")],
                ],
                [
                    &[
                        (RB, "X...X...X...X..."),
                        (SD, "....X.......X..."),
                        (BD, "X.xxX.xxX.xxX.xx"),
                    ],
                    &[(BD, "X.xxX.xxXxxxX.xx")],
                ],
            ),
            Groove::new(
                "Breakdown",
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "........X......."),
                        (BD, "X..X..X....X..X."),
                    ],
                    &[(BD, "X..X..X...XX....")],
                ],
                [
                    &[
                        (OH, "X...X...X...X..."),
                        (SD, "........X......."),
                        (BD, "XX.X..XX...X.XX."),
                    ],
                    &[(BD, "XX.X..XX..XXXX..")],
                ],
            ),
            Groove::new(
                "Thrash",
                [
                    &[
                        (HH, "X...X...X...X..."),
                        (SD, "..X...X...X...X."),
                        (BD, "X...X...X...X..."),
                    ],
                    &[(BD, "X..xX..xX..xX..x")],
                ],
                [
                    &[
                        (RD, "X...X...X...X..."),
                        (SD, "..X...X...X...X."),
                        (BD, "Xx.xXx.xXx.xXx.x"),
                    ],
                    &[(RD, "X...X...X...X.X.")],
                ],
            ),
        ],
        fills: &[
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........XXXX...."),
                    (T1, "............XX.."),
                    (T3, "..............XX"),
                    (BD, "........xxxxxxxx"),
                ],
            },
            Fill {
                from: 3.0,
                lines: &[
                    (T1, "............XX.."),
                    (T3, "..............XX"),
                    (BD, "............xxxx"),
                ],
            },
            Fill {
                from: 1.0,
                lines: &[
                    (SD, "....XXXX........"),
                    (T1, "........XXXX...."),
                    (T3, "............XXXX"),
                    (BD, "....x.x.x.x.x.x."),
                ],
            },
            Fill {
                from: 2.0,
                lines: &[
                    (SD, "........X..X..X."),
                    (T3, "........X..X..X."),
                    (BD, ".........xx.xx.x"),
                ],
            },
        ],
    },
    crash: 1.0,
    level: 1.0,
    laid_back_ms: 0.0,
};
