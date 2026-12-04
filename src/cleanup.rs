//! Text cleanup produces character ranges, never a replacement document.

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    BlankLines,
    Trim,
    Hash,
    Slash,
    Html,
}

/// Return non-overlapping character ranges, suitable for reverse-order GTK deletion.
/// Only complete deletion ranges within the selection are applied. Line boundaries
/// and comment state are determined from the entire source, not a selection fragment.
pub fn ranges(text: &str, operation: Cleanup, selection: (usize, usize)) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = match operation {
        Cleanup::BlankLines | Cleanup::Trim => whitespace(&chars, operation),
        _ => comments(&chars, operation),
    };
    out.retain(|&(a, b)| a < b && a >= selection.0 && b <= selection.1);
    out
}

fn whitespace(chars: &[char], operation: Cleanup) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let end = chars[start..].iter().position(|&c| c == '\n').map_or(chars.len(), |i| start + i);
        let next = (end + 1).min(chars.len());
        let content_end = if end > start && end < chars.len() && chars[end - 1] == '\r' { end - 1 } else { end };
        let line = &chars[start..content_end];
        if operation == Cleanup::BlankLines {
            if line.iter().all(|c| c.is_whitespace()) {
                out.push((start, next));
            }
        } else {
            let left = line.iter().position(|c| !c.is_whitespace()).unwrap_or(line.len());
            let right = line.iter().rposition(|c| !c.is_whitespace()).map_or(left, |i| i + 1);
            if left != 0 {
                out.push((start, start + left));
            }
            if right < line.len() {
                out.push((start + right, content_end));
            }
        }
        start = next;
    }
    out
}

fn starts(chars: &[char], i: usize, token: &[char]) -> bool {
    chars.get(i..).is_some_and(|tail| tail.starts_with(token))
}

fn line_end(chars: &[char], i: usize) -> usize {
    let end = chars[i..].iter().position(|&c| c == '\n').map_or(chars.len(), |n| i + n);
    if end > i && chars[end - 1] == '\r' { end - 1 } else { end }
}

/// Deliberately conservative lexical subset, not a language parser. Unknown
/// constructs are left alone: heredocs, raw strings, regex/division ambiguity,
/// unclosed quotes/blocks, backslash line continuations and URL tokens.
fn comments(chars: &[char], operation: Cleanup) -> Vec<(usize, usize)> {
    let source: String = chars.iter().collect();
    let yaml_block = source.lines().any(|line| {
        line.split_whitespace().any(|word| {
            matches!(word.chars().next(), Some('|' | '>'))
                && word.chars().skip(1).all(|c| matches!(c, '+' | '-' | '1'..='9'))
        })
    });
    if (operation == Cleanup::Hash
        && (source.contains("<<") || source.contains("${") || source.contains("$(") || yaml_block))
        || (operation == Cleanup::Slash && (source.contains("R\"") || source.contains("r#")))
        || (operation == Cleanup::Html
            && (source.to_ascii_lowercase().contains("<script") || source.to_ascii_lowercase().contains("<style")))
        || source.contains("\\\n")
        || source.contains("\\\r\n")
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    let mut ambiguous_slash = false;
    let mut in_tag = false;
    while i < chars.len() {
        let c = chars[i];
        if operation == Cleanup::Html && !in_tag && starts(chars, i, &['<', '!', '[', 'C', 'D', 'A', 'T', 'A', '[']) {
            let Some(end) = chars[i + 9..].windows(3).position(|w| w == [']', ']', '>']) else { break };
            i += 9 + end + 3;
            continue;
        }
        if c == '\n' {
            ambiguous_slash = false;
        }
        if c == '\\' && operation != Cleanup::Html {
            i = (i + 2).min(chars.len());
            continue;
        }
        // HTML quotes are meaningful inside tags; code quotes also include
        // backtick strings. An unterminated string protects the rest of the note.
        if matches!(c, '\'' | '"' | '\x60') && (operation != Cleanup::Html || in_tag) {
            let quote = c;
            let triple = starts(chars, i, &[quote, quote, quote]);
            i += if triple { 3 } else { 1 };
            while i < chars.len() {
                if chars[i] == '\\' && operation != Cleanup::Html {
                    i = (i + 2).min(chars.len());
                } else if triple && starts(chars, i, &[quote, quote, quote]) {
                    i += 3;
                    break;
                } else if !triple && chars[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // A scheme URL may contain additional // or # characters.
        if operation != Cleanup::Html && starts(chars, i, &[':', '/', '/']) {
            i += 3;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        let hash = operation == Cleanup::Hash
            && c == '#'
            && (i == 0 || chars[i - 1].is_whitespace())
            && chars.get(i + 1) != Some(&'!');
        let slash = operation == Cleanup::Slash && !ambiguous_slash && starts(chars, i, &['/', '/']);
        if hash || slash {
            let end = line_end(chars, i);
            out.push((i, end));
            i = end;
            continue;
        }
        let block = operation == Cleanup::Slash && !ambiguous_slash && starts(chars, i, &['/', '*']);
        let html = operation == Cleanup::Html && !in_tag && starts(chars, i, &['<', '!', '-', '-']);
        if block || html {
            let (open, close): (usize, &[char]) = if block { (2, &['*', '/']) } else { (4, &['-', '-', '>']) };
            let Some(end) = chars[i + open..].windows(close.len()).position(|w| w == close) else { break };
            let end = i + open + end + close.len();
            // Deleting an inline block must not concatenate adjacent tokens.
            if !block || i == 0 || end == chars.len() || chars[i - 1].is_whitespace() || chars[end].is_whitespace() {
                out.push((i, end));
            }
            i = end;
            continue;
        }
        if operation == Cleanup::Slash && c == '/' {
            // Could be a JS regexp. Its contents and subsequent delimiters
            // on this line are not safe to interpret without a parser.
            ambiguous_slash = true;
        }
        if operation == Cleanup::Html {
            if c == '<' {
                in_tag = true;
            } else if c == '>' {
                in_tag = false;
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(text: &str, op: Cleanup) -> String {
        let mut chars: Vec<char> = text.chars().collect();
        for (a, b) in ranges(text, op, (0, chars.len())).into_iter().rev() {
            chars.drain(a..b);
        }
        chars.into_iter().collect()
    }

    #[test]
    fn whitespace_and_selection() {
        assert_eq!(cleaned("\n \t\r\n  中文\n\u{3000}\nend\n\n", Cleanup::BlankLines), "  中文\nend\n");
        assert_eq!(cleaned("  中文  字 \t\r\n\t \n  x ", Cleanup::Trim), "中文  字\r\n\nx");
        assert_eq!(cleaned("", Cleanup::BlankLines), "");
        assert_eq!(ranges("  a \n  b ", Cleanup::Trim, (5, 9)), vec![(5, 7), (8, 9)]);
        assert!(ranges(" x ", Cleanup::Trim, (1, 2)).is_empty());
    }

    #[test]
    fn supported_comments_and_protected_text() {
        assert_eq!(
            cleaned("#!/bin/sh\n# comment\nx='# keep' # remove\nhttps://example.com/#keep", Cleanup::Hash),
            "#!/bin/sh\n\nx='# keep' \nhttps://example.com/#keep"
        );
        assert_eq!(
            cleaned("https://example.com/a//b\nx = \"// keep\"; // remove\n/* multi\nline */\ny", Cleanup::Slash),
            "https://example.com/a//b\nx = \"// keep\"; \n\ny"
        );
        assert_eq!(
            cleaned("<a title=\"<!--keep-->\">x</a><!-- a\nb -->", Cleanup::Html),
            "<a title=\"<!--keep-->\">x</a>"
        );
        assert_eq!(cleaned("a/* separator */b", Cleanup::Slash), "a/* separator */b");
        assert_eq!(cleaned("const x = /[//]/; // uncertain", Cleanup::Slash), "const x = /[//]/; // uncertain");
        assert_eq!(cleaned("cat <<EOF\n# literal\nEOF", Cleanup::Hash), "cat <<EOF\n# literal\nEOF");
        assert_eq!(cleaned("key: |\n  # literal", Cleanup::Hash), "key: |\n  # literal");
        assert_eq!(
            cleaned("<![CDATA[ > <!--literal--> ]]><!--remove-->", Cleanup::Html),
            "<![CDATA[ > <!--literal--> ]]>"
        );
        assert!(ranges("/* comment */", Cleanup::Slash, (2, 8)).is_empty());
    }
}
