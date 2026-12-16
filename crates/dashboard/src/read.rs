// SPDX-License-Identifier: GPL-3.0-only
//! What a tile shows after one request: the reply decoded through its equation and checked against
//! its range and warning limits. Pure: nothing here sends a request or keeps a time.

use std::collections::BTreeMap;

use opencardev_present::TileState;
use opencardev_script::expr::{Env, Outcome, eval};

use crate::model::Tile;

/// The outcome of one request for one tile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer<'a> {
    /// A positive reply: the service's reply bytes, starting with the positive service byte.
    Positive(&'a [u8]),
    Negative,
    Timeout,
    /// No reply has arrived for this tile yet.
    NoReply,
}

/// The state of a tile and, when a positive reply decoded, its value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub state: TileState,
    pub value: Option<f64>,
}

/// Reads one answer for one tile.
pub fn read(tile: &Tile, answer: Answer<'_>) -> Reading {
    let reply = match answer {
        Answer::Positive(reply) => reply,
        Answer::Negative => return bare(TileState::Negative),
        Answer::Timeout => return bare(TileState::Timeout),
        Answer::NoReply => return bare(TileState::NoReply),
    };
    let vars = BTreeMap::new();
    let env = Env {
        vars: &vars,
        reply: Some(reply),
        outcome: Outcome {
            reply: true,
            negative: false,
            timeout: false,
        },
    };
    let Ok(value) = eval(&tile.formula.expr, &env) else {
        return bare(TileState::BadReply);
    };
    let [min, max] = tile.range;
    let state = if value < min || value > max {
        TileState::OutOfRange
    } else if tile.warn_above.is_some_and(|limit| value > limit)
        || tile.warn_below.is_some_and(|limit| value < limit)
    {
        TileState::Warning
    } else {
        TileState::Value
    };
    Reading {
        state,
        value: Some(value),
    }
}

fn bare(state: TileState) -> Reading {
    Reading { state, value: None }
}
