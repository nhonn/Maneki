//! Splitting a line into words the way this computer's shell does: a Unix shell's rules (quotes, a backslash escapes)
//! on macOS and Linux, and on Windows command-line rules where backslashes stay literal except when escaping `"`.

/// `line`'s words by this computer's rules; `None` for an unclosed quote.
pub fn split(line: &str) -> Option<Vec<String>> {
    if cfg!(windows) { windows(line) } else { shlex::split(line) }
}

/// Windows command-line words (`CommandLineToArgvW` backslash rules): separated by whitespace outside double quotes,
/// backslashes stay literal except immediately before `"` (`2n` backslashes + `"` -> `n` backslashes and toggles
/// quotes; `2n + 1` backslashes + `"` -> `n` backslashes and a literal `"`). `None` for an unclosed quote.
fn windows(line: &str) -> Option<Vec<String>> {
    let (mut words, mut word, mut quoted, mut started, mut slashes) = (vec![], String::new(), false, false, 0usize);
    for c in line.chars() {
        if c == '\\' {
            slashes += 1;
            started = true;
            continue;
        }
        if c == '"' {
            word.extend(std::iter::repeat_n('\\', slashes / 2));
            if slashes % 2 == 1 {
                word.push('"');
            } else {
                quoted = !quoted;
            }
            slashes = 0;
            started = true;
            continue;
        }
        word.extend(std::iter::repeat_n('\\', slashes));
        slashes = 0;
        if c.is_whitespace() && !quoted {
            if started {
                words.push(std::mem::take(&mut word));
                started = false;
            }
        } else {
            word.push(c);
            started = true;
        }
    }
    word.extend(std::iter::repeat_n('\\', slashes));
    if started {
        words.push(word);
    }
    (!quoted).then_some(words)
}
