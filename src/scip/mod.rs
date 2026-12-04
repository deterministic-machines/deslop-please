//! Read a SCIP index and use its occurrences to fill symbols in the IR.

mod fill;
mod protobuf;
mod symbol;

pub use fill::fill;

use std::borrow::Cow;

use protobuf::{Fields, Malformed, Value};

pub struct Index<'a> {
    documents: Vec<Document<'a>>,
}

struct Document<'a> {
    path: Cow<'a, str>,
    position_encoding: u64,
    occurrences: Vec<Occurrence<'a>>,
}

struct Occurrence<'a> {
    /// The start line and column, converted to one-based coordinates.
    position: (u32, u32),
    symbol: &'a str,
    definition: bool,
}

const UTF8_BYTE_OFFSETS: u64 = 1;

/// Decode the document paths and occurrences. Skip the other fields.
pub fn read(bytes: &[u8]) -> Result<Index<'_>, Malformed> {
    let mut documents = Vec::new();
    for field in Fields::new(bytes) {
        if let (2, value) = field? {
            documents.push(document(protobuf::bytes(value)?)?);
        }
    }
    Ok(Index { documents })
}

fn document(bytes: &[u8]) -> Result<Document<'_>, Malformed> {
    let mut path = "";
    let mut position_encoding = 0;
    let mut occurrences = Vec::new();
    for field in Fields::new(bytes) {
        match field? {
            (1, value) => path = protobuf::string(value)?,
            (2, value) => occurrences.push(occurrence(protobuf::bytes(value)?)?),
            (6, Value::Varint(value)) => position_encoding = value,
            (6, _) => return Err(Malformed("a document's position encoding")),
            _ => {}
        }
    }
    // rust-analyzer writes its platform's separator on Windows.
    let path = if cfg!(windows) && path.contains('\\') {
        Cow::Owned(path.replace('\\', "/"))
    } else {
        Cow::Borrowed(path)
    };
    Ok(Document {
        path,
        position_encoding,
        occurrences,
    })
}

fn occurrence(bytes: &[u8]) -> Result<Occurrence<'_>, Malformed> {
    let mut range = Vec::new();
    let mut symbol = "";
    let mut roles = 0;
    for field in Fields::new(bytes) {
        match field? {
            (1, value) => protobuf::integers(value, &mut range)?,
            (2, value) => symbol = protobuf::string(value)?,
            (3, Value::Varint(value)) => roles = value,
            (3, _) => return Err(Malformed("an occurrence's symbol roles")),
            _ => {}
        }
    }
    // A single-line range is [line, start column, end column]. A
    // multi-line range inserts the end line before the end column.
    let position = match range.as_slice() {
        [line, column, _] | [line, column, _, _]
            if range.iter().all(|&number| i32::try_from(number).is_ok()) =>
        {
            (*line as u32 + 1, *column as u32 + 1)
        }
        _ => return Err(Malformed("an occurrence's range")),
    };
    Ok(Occurrence {
        position,
        symbol,
        definition: roles & 1 != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_documents_with_packed_and_unpacked_ranges() {
        let index = read(&[
            0x0a, 0x00, // Index.metadata
            0x12, 31, // Index.documents
            0x0a, 6, b'l', b'i', b'b', b'.', b'r', b's', // Document.relative_path
            0x12, 10, 0x0a, 3, 0, 4, 5, 0x12, 1, b'x', 0x18, 3, // Definition
            0x12, 7, 0x08, 12, 0x08, 1, 0x0a, 1, 2, // Occurrence
            0x30, 0x01, // Document.position_encoding
        ])
        .unwrap();
        let [document] = &index.documents[..] else {
            panic!("expected one document");
        };
        assert_eq!(document.path, "lib.rs");
        assert_eq!(document.position_encoding, UTF8_BYTE_OFFSETS);
        let [first, second] = &document.occurrences[..] else {
            panic!("expected two occurrences");
        };
        assert_eq!(
            (first.position, first.symbol, first.definition),
            ((1, 5), "x", true)
        );
        assert_eq!((second.position, second.definition), ((13, 2), false));
        assert_eq!(
            occurrence(&[0x0a, 4, 9, 2, 10, 5]).unwrap().position,
            (10, 3)
        );
        assert_eq!(super::document(&[]).unwrap().position_encoding, 0);
    }

    #[test]
    fn rejects_bad_messages() {
        assert!(read(&[0x12, 5, 0]).is_err());
        assert!(read(&[0x12, 3, 0x0a, 1, 0xff]).is_err());
        assert!(occurrence(&[0x0a, 2, 0, 1]).is_err());
    }
}
