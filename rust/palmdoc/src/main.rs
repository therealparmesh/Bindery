//! Persistent PalmDOC codec for a calibre process. Each frame is an opcode and a
//! big-endian u64 length followed by that many bytes, in either direction.
#![forbid(unsafe_code)]

use calibre_palmdoc::{CodecError, compress, decompress};
use std::io::{self, Read, Write};

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut operation = [0_u8];
    let mut length = [0_u8; 8];
    let mut record = Vec::new();
    while input.read(&mut operation)? != 0 {
        input.read_exact(&mut length)?;
        let size = usize::try_from(u64::from_be_bytes(length))
            .map_err(|_| io::Error::other("PalmDOC request exceeds platform limit"))?;
        record.clear();
        record.try_reserve(size).map_err(io::Error::other)?;
        record.resize(size, 0);
        input.read_exact(&mut record)?;
        let answer = match operation[0] {
            b'C' => compress(&record),
            b'D' => decompress(&record),
            _ => return Err(io::Error::other("Unknown PalmDOC operation")),
        };
        let (status, payload) = match answer {
            Ok(bytes) => (0, bytes),
            Err(error) => {
                let code = match error {
                    CodecError::Allocation => 1,
                    CodecError::InputTooLarge => 2,
                    CodecError::InvalidBackReference => 3,
                };
                (code, error.to_string().into_bytes())
            }
        };
        output.write_all(&[status])?;
        output.write_all(&(payload.len() as u64).to_be_bytes())?;
        output.write_all(&payload)?;
        output.flush()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout().lock())
}
