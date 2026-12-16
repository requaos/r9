//! `games` — Harvey's `sys/src/games` in safe Rust: block games, life,
//! sokoban, sudoku, mahjongg, the cat clock, juggling, memory, word play
//! and the music filesystems over `r9-9p` and `r9-draw`.
//!
//! One multi-call binary: as `4s`, `life`… (the name it is run under) it
//! is that game; as `games <tool> …` it names the tool first; `-l`
//! lists the names.

#![forbid(unsafe_code)]

pub mod audio;
pub mod blockgame;
pub mod canvas;
pub mod catclock;
pub mod gui;
pub mod jukefs;
pub mod juggle;
pub mod life;
pub mod mahjongg;
pub mod memo;
pub mod play;
pub mod render;
pub mod rng;
pub mod sokoban;
pub mod sudoku;
pub mod textfun;
pub mod tools;

pub const TOOLS: &[&str] = &[
    "4s",
    "5s",
    "ana",
    "blabs",
    "catclock",
    "festoon",
    "jukebox",
    "jukefs",
    "juggle",
    "life",
    "mahjongg",
    "memo",
    "mp3dec",
    "mp3enc",
    "playlistfs",
    "sokoban",
    "sudoku",
    "xs",
];

pub use audio::{Jukebox, Mp3Header, Playlist, Track};
pub use blockgame::{BlockGame, PieceSet};
pub use catclock::CatClock;
pub use jukefs::{Jukefs, Playlistfs};
pub use juggle::{Juggler, Siteswap};
pub use life::{Life, Rule};
pub use mahjongg::Board;
pub use memo::Memo;
pub use sokoban::Sokoban;
pub use sudoku::SudokuGame;

#[cfg(test)]
mod tests {
    use super::TOOLS;

    #[test]
    fn every_harvey_game_has_a_name() {
        assert_eq!(TOOLS.len(), 18);
        for tool in ["4s", "5s", "life", "sokoban", "sudoku", "mahjongg", "catclock", "juggle", "memo", "xs"] {
            assert!(TOOLS.contains(&tool), "{tool}");
        }
        for tool in ["ana", "festoon", "blabs", "mp3dec", "mp3enc", "jukefs", "playlistfs"] {
            assert!(TOOLS.contains(&tool), "{tool}");
        }
    }
}
