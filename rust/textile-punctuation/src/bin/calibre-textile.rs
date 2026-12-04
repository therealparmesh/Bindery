//! Convert one complete Textile output stream, called once per book.
use std::io::{self, Read, Write};

fn main() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().lock().read_to_string(&mut input)?;
    let output = textile_punctuation::port::unsmarten(input).map_err(io::Error::other)?;
    io::stdout().lock().write_all(output.as_bytes())
}
