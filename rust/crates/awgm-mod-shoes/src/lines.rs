use std::io::{self, Read};

/// Longest line passed on; the rest of a longer line is dropped.
pub(crate) const MAX_LINE: usize = 1024;

/// Reads `reader` to its end and calls `line` for every line of text.
///
/// Memory does not depend on the amount of output or on line length: a line is
/// cut at [`MAX_LINE`] bytes. Invalid UTF-8 is replaced, `\r\n` ends a line
/// like `\n`, and a final line without a terminator is still delivered.
pub(crate) fn for_each_line(mut reader: impl Read, mut line: impl FnMut(&str)) -> io::Result<()> {
    let mut chunk = [0u8; 4096];
    let mut current = Vec::with_capacity(MAX_LINE);
    let mut emit = |current: &mut Vec<u8>| {
        if current.last() == Some(&b'\r') {
            current.pop();
        }
        line(&String::from_utf8_lossy(current));
        current.clear();
    };
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        for &byte in &chunk[..read] {
            if byte == b'\n' {
                emit(&mut current);
            } else if current.len() < MAX_LINE {
                current.push(byte);
            }
        }
    }
    if !current.is_empty() {
        emit(&mut current);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(input: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for_each_line(input, |line| out.push(line.to_owned())).expect("a slice reads");
        out
    }

    // B9: every line arrives once, with or without a final terminator.
    #[test]
    fn b9_splits_lines_and_keeps_the_last_one() {
        assert_eq!(lines(b"one\r\ntwo\n\nlast"), ["one", "two", "", "last"]);
        assert_eq!(lines(b""), Vec::<String>::new());
    }

    // B9: an overlong line is cut, and the line after it is intact.
    #[test]
    fn b9_cuts_long_lines() {
        let mut input = vec![b'a'; MAX_LINE * 3];
        input.extend_from_slice(b"\nnext\n");
        let out = lines(&input);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].len(), MAX_LINE);
        assert_eq!(out[1], "next");
    }

    // B9: bytes that are not UTF-8 do not stop the stream.
    #[test]
    fn b9_replaces_invalid_utf8() {
        assert_eq!(lines(b"a\xffb\nok\n"), ["a\u{fffd}b", "ok"]);
    }
}
