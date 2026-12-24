//! Native counterpart of the WASM ABI for cross-runtime parity tests.
use std::io;
use std::io::Read;
use std::io::Write;

fn main() -> io::Result<()> {
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input)?;
    io::stdout().write_all(&rshellcheck_wasm::check_json(&input))
}
