//! Thin binary entry point. All logic lives in the `servo_shot` library crate
//! (see `lib.rs`); here we just parse the CLI and hand off to [`servo_shot::run`].

use clap::Parser;

use servo_shot::{run, Args, Result};

fn main() -> Result<()> {
    run(Args::parse())
}
