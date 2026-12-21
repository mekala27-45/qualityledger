//! Small regular expression engine for pattern rules.
//!
//! Supported syntax: literals, dot, anchors ^ and $, character classes
//! with ranges and negation, escapes \d \D \w \W \s \S and escaped
//! punctuation, groups with alternation, and the quantifiers * + ?
//! {n} {n,} {n,m}. Matching is a backtracking search with a step budget,
//! so a hostile pattern and input pair ends in a clean no-match instead
//! of a hang. Patterns are anchored by the caller when a full match is
//! required; the rule engine always asks for a full match.

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class { negated: bool, ranges: Vec<(char, char)> },
    Start,
    End,
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: u32, max: Option<u32> },
}

#[derive(Clone, Debug)]
pub struct Pattern {
    root: Node,
    source: String,
}

const STEP_BUDGET: u64 = 200_000;

impl Pattern {
    pub fn compile(source: &str) -> Result<Pattern, String> {
        let chars: Vec<char> = source.chars().collect();
        let mut parser = Parser { chars: &chars, pos: 0 };
        let root = parser.alternation()?;
        if parser.pos != chars.len() {
            return Err(format!("unexpected {} at offset {}", chars[parser.pos], parser.pos));
        }
        Ok(Pattern { root, source: source.to_string() })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// True when the whole text matches.
    pub fn is_full_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let steps = std::cell::Cell::new(0u64);
        match_node(&self.root, &chars, 0, &steps, &mut |end| end == chars.len())
    }

    /// True when any substring matches.
    pub fn is_search_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let steps = std::cell::Cell::new(0u64);
        for start in 0..=chars.len() {
            if match_node(&self.root, &chars, start, &steps, &mut |_| true) {
                return true;
            }
            if steps.get() > STEP_BUDGET {
                return false;
            }
        }
        false
    }
}

fn match_node(
    node: &Node,
    text: &[char],
    pos: usize,
    steps: &std::cell::Cell<u64>,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    steps.set(steps.get() + 1);
    if steps.get() > STEP_BUDGET {
        return false;
    }
    match node {
        Node::Empty => cont(pos),
        Node::Char(want) => pos < text.len() && text[pos] == *want && cont(pos + 1),
        Node::Any => pos < text.len() && text[pos] != '\n' && cont(pos + 1),
        Node::Class { negated, ranges } => {
            if pos >= text.len() {
                return false;
            }
            let inside = ranges.iter().any(|(lo, hi)| text[pos] >= *lo && text[pos] <= *hi);
            inside != *negated && cont(pos + 1)
        }
        Node::Start => pos == 0 && cont(pos),
        Node::End => pos == text.len() && cont(pos),
        Node::Concat(nodes) => match_concat(nodes, 0, text, pos, steps, cont),
        Node::Alt(options) => options
            .iter()
            .any(|option| match_node(option, text, pos, steps, cont)),
        Node::Repeat { node, min, max } => {
            match_repeat(node, *min, *max, 0, text, pos, steps, cont)
        }
    }
}

fn match_concat(
    nodes: &[Node],
    index: usize,
    text: &[char],
    pos: usize,
    steps: &std::cell::Cell<u64>,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if index == nodes.len() {
        return cont(pos);
    }
    match_node(&nodes[index], text, pos, steps, &mut |next| {
        match_concat(nodes, index + 1, text, next, steps, cont)
    })
}

fn match_repeat(
    node: &Node,
    min: u32,
    max: Option<u32>,
    count: u32,
    text: &[char],
    pos: usize,
    steps: &std::cell::Cell<u64>,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    // Greedy: try one more repetition first, then stop.
    if max.map_or(true, |limit| count < limit) {
        let progressed = match_node(node, text, pos, steps, &mut |next| {
            if next == pos {
                // Empty repetition cannot make progress.
                count + 1 >= min && cont(next)
            } else {
                match_repeat(node, min, max, count + 1, text, next, steps, cont)
            }
        });
        if progressed {
            return true;
        }
    }
    count >= min && cont(pos)
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.pos += 1;
        }
        ch
    }

    fn alternation(&mut self) -> Result<Node, String> {
        let mut options = vec![self.concat()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            options.push(self.concat()?);
        }
        if options.len() == 1 {
            Ok(options.pop().unwrap())
        } else {
            Ok(Node::Alt(options))
        }
    }

    fn concat(&mut self) -> Result<Node, String> {
        let mut nodes = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            let atom = self.atom()?;
            nodes.push(self.quantified(atom)?);
        }
        match nodes.len() {
            0 => Ok(Node::Empty),
            1 => Ok(nodes.pop().unwrap()),
            _ => Ok(Node::Concat(nodes)),
        }
    }

    fn quantified(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => {
                let save = self.pos;
                match self.brace_quantifier() {
                    Ok(bounds) => bounds,
                    Err(_) => {
                        self.pos = save;
                        return Ok(atom);
                    }
                }
            }
            _ => return Ok(atom),
        };
        // Lazy marker is accepted and treated as greedy; full match
        // results are identical for the patterns used in rules.
        if self.peek() == Some('?') {
            self.pos += 1;
        }
        if let Some(limit) = max {
            if limit < min {
                return Err("quantifier upper bound below lower bound".to_string());
            }
        }
        Ok(Node::Repeat { node: Box::new(atom), min, max })
    }

    fn brace_quantifier(&mut self) -> Result<(u32, Option<u32>), String> {
        self.pos += 1; // {
        let min = self.number()?;
        let max = if self.peek() == Some(',') {
            self.pos += 1;
            if self.peek() == Some('}') {
                None
            } else {
                Some(self.number()?)
            }
        } else {
            Some(min)
        };
        if self.bump() != Some('}') {
            return Err("unterminated quantifier".to_string());
        }
        Ok((min, max))
    }

    fn number(&mut self) -> Result<u32, String> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.pos += 1;
        }
        if start == self.pos {
            return Err("expected number".to_string());
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse().map_err(|_| "number too large".to_string())
    }

    fn atom(&mut self) -> Result<Node, String> {
        match self.bump() {
            None => Err("unexpected end of pattern".to_string()),
            Some('^') => Ok(Node::Start),
            Some('$') => Ok(Node::End),
            Some('.') => Ok(Node::Any),
            Some('(') => {
                if self.peek() == Some('?') {
                    self.pos += 1;
                    if self.bump() != Some(':') {
                        return Err("only non capturing groups are supported".to_string());
                    }
                }
                let inner = self.alternation()?;
                if self.bump() != Some(')') {
                    return Err("unterminated group".to_string());
                }
                Ok(inner)
            }
            Some('[') => self.class(),
            Some('\\') => self.escape(),
            Some(c @ ('*' | '+' | '?')) => Err(format!("quantifier {} has no target", c)),
            Some(c) => Ok(Node::Char(c)),
        }
    }

    fn escape(&mut self) -> Result<Node, String> {
        match self.bump() {
            Some('d') => Ok(class(false, vec![('0', '9')])),
            Some('D') => Ok(class(true, vec![('0', '9')])),
            Some('w') => Ok(class(false, word_ranges())),
            Some('W') => Ok(class(true, word_ranges())),
            Some('s') => Ok(class(false, space_ranges())),
            Some('S') => Ok(class(true, space_ranges())),
            Some(c) if !c.is_alphanumeric() => Ok(Node::Char(c)),
            other => Err(format!("unsupported escape {:?}", other)),
        }
    }

    fn class(&mut self) -> Result<Node, String> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let lo = match self.bump() {
                None => return Err("unterminated character class".to_string()),
                Some(']') if !first => break,
                Some('\\') => match self.escape()? {
                    Node::Class { negated: false, ranges: inner } => {
                        ranges.extend(inner);
                        first = false;
                        continue;
                    }
                    Node::Char(c) => c,
                    _ => return Err("negated escape inside class is not supported".to_string()),
                },
                Some(c) => c,
            };
            first = false;
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).map_or(false, |c| *c != ']')
            {
                self.pos += 1;
                let hi = match self.bump() {
                    Some('\\') => match self.escape()? {
                        Node::Char(c) => c,
                        _ => return Err("bad range end in class".to_string()),
                    },
                    Some(c) => c,
                    None => return Err("unterminated character class".to_string()),
                };
                if hi < lo {
                    return Err("character class range is reversed".to_string());
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        if ranges.is_empty() {
            return Err("empty character class".to_string());
        }
        Ok(class(negated, ranges))
    }
}

fn class(negated: bool, ranges: Vec<(char, char)>) -> Node {
    Node::Class { negated, ranges }
}

fn word_ranges() -> Vec<(char, char)> {
    vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')]
}

fn space_ranges() -> Vec<(char, char)> {
    vec![(' ', ' '), ('\t', '\t'), ('\n', '\n'), ('\r', '\r')]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full(pattern: &str, text: &str) -> bool {
        Pattern::compile(pattern).unwrap().is_full_match(text)
    }

    #[test]
    fn email_shape() {
        let p = r"[^@\s]+@[^@\s]+\.[^@\s]+";
        assert!(full(p, "ajay@example.com"));
        assert!(!full(p, "ajay.example.com"));
        assert!(!full(p, "ajay@ example.com"));
    }

    #[test]
    fn quantifiers_and_groups() {
        assert!(full(r"(ab|cd){2,3}", "abcdab"));
        assert!(!full(r"(ab|cd){2,3}", "ab"));
        assert!(full(r"\d{4}-\d{2}", "2026-12"));
        assert!(full(r"colou?r", "color"));
        assert!(full(r"colou?r", "colour"));
    }

    #[test]
    fn anchors_and_search() {
        let p = Pattern::compile(r"^ORD-\d+$").unwrap();
        assert!(p.is_full_match("ORD-1042"));
        assert!(!p.is_full_match("XORD-1042"));
        assert!(Pattern::compile(r"\d+").unwrap().is_search_match("abc123"));
    }

    #[test]
    fn invalid_patterns_refused() {
        assert!(Pattern::compile("(open").is_err());
        assert!(Pattern::compile("[z-a]").is_err());
        assert!(Pattern::compile("*star").is_err());
        assert!(Pattern::compile(r"\q").is_err());
    }
}
