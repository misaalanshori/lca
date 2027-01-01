//! One lexer for the shell analyzer: read a command line under one shell's
//! rules into simple commands (words and redirections). `None` means: ask.
//!
//! Split from the analyzer file for gate 11; its rows live on in `tests.rs`,
//! under the same `shell::tests::<row>` paths. The three readings (gh #756)
//! carry the platform differences the old `windows` flag could not express:
//! POSIX quoting and escapes, PowerShell's doubled quotes and curly quotes,
//! and `cmd`'s caret escape, literal backslash, and single-quote-as-literal.

/// The shell whose rules a command line is read by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// POSIX `sh`/`bash`.
    Posix,
    /// `cmd.exe`.
    Cmd,
    /// PowerShell (`pwsh`/`powershell`).
    PowerShell,
}

/// One simple command: words without quotes, and its redirections.
#[derive(Debug, Default)]
pub(super) struct Simple {
    /// Unquoted words in order.
    pub(super) words: Vec<String>,
    /// Redirections in order.
    pub(super) redirects: Vec<Redirect>,
}

/// One redirection. `op` is without the descriptor number in front of it.
#[derive(Debug)]
pub(super) struct Redirect {
    /// The operator: `>`, `>>`, `>|`, `>&`, `<`, `<>`, `<&`, `&>`, `&>>`, `>&`.
    pub(super) op: &'static str,
    /// The target word, unquoted.
    pub(super) target: String,
}

/// Split `command` into simple commands under `reading`. `None` means the
/// analyzer cannot read the line and must ask.
pub(super) fn lex(command: &str, reading: Reading) -> Option<Vec<Simple>> {
    let normalized;
    let command =
        if matches!(reading, Reading::Cmd | Reading::PowerShell) && command.contains("\r\n") {
            normalized = command.replace("\r\n", "\n");
            normalized.as_str()
        } else {
            command
        };
    if command
        .chars()
        .any(|c| (c.is_whitespace() || c.is_control()) && !matches!(c, ' ' | '\t' | '\n'))
    {
        return None;
    }
    let mut scanner = Scanner {
        chars: command.chars().collect(),
        i: 0,
        reading,
    };
    if reading == Reading::PowerShell
        && scanner
            .chars
            .iter()
            .any(|c| ('\u{2018}'..='\u{201E}').contains(c))
    {
        return None;
    }
    let mut out = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut redirects: Vec<Redirect> = Vec::new();
    let mut amp_redirect = false;
    let mut pending: Option<&'static str> = None;
    while scanner.i < scanner.chars.len() {
        if let Some(op) = pending {
            while scanner.peek(0).is_some_and(is_blank) {
                scanner.i += 1;
            }
            let c = *scanner.chars.get(scanner.i)?;
            if c == '\n' || matches!(c, ';' | '|' | '&' | '<' | '>') {
                return None;
            }
            if c == '#' && reading != Reading::Cmd {
                return None;
            }
            let mut target = String::new();
            let mut tainted = false;
            scanner.scan_word(&mut target, &mut tainted, false)?;
            if target.is_empty() {
                return None;
            }
            redirects.push(Redirect { op, target });
            pending = None;
            if matches!(op, "&>" | "&>>") {
                amp_redirect = true;
            }
            continue;
        }
        let c = *scanner.chars.get(scanner.i)?;
        if is_blank(c) {
            scanner.i += 1;
            continue;
        }
        if c == '\n' || matches!(c, ';' | '|') {
            finish_command(&mut out, &mut words, &mut redirects);
            amp_redirect = false;
            scanner.i += 1;
            continue;
        }
        if c == '&' {
            if scanner.peek(1) == Some('>') {
                if amp_redirect {
                    return None;
                }
                let op = if scanner.peek(2) == Some('>') {
                    "&>>"
                } else {
                    "&>"
                };
                scanner.i += op.len();
                pending = Some(op);
                continue;
            }
            finish_command(&mut out, &mut words, &mut redirects);
            amp_redirect = false;
            scanner.i += 1;
            continue;
        }
        if c == '<' || c == '>' {
            if amp_redirect {
                return None;
            }
            if c == '<' && scanner.peek(1) == Some('<') {
                return None;
            }
            if scanner.peek(1) == Some('(') {
                return None;
            }
            let next = scanner.peek(1);
            let op = match (c, next) {
                ('>', Some('>')) => ">>",
                ('>', Some('|')) => ">|",
                ('>', Some('&')) => ">&",
                ('<', Some('>')) => "<>",
                ('<', Some('&')) => "<&",
                ('>', _) => ">",
                ('<', _) => "<",
                _ => return None,
            };
            scanner.i += op.len();
            pending = Some(op);
            continue;
        }
        if c == '#' && reading != Reading::Cmd {
            while scanner.peek(0).is_some_and(|ch| ch != '\n') {
                scanner.i += 1;
            }
            continue;
        }
        if c == '@' && reading == Reading::Cmd && words.is_empty() {
            scanner.i += 1;
            continue;
        }
        if c == '(' && reading == Reading::Cmd && words.is_empty() {
            return None;
        }
        if amp_redirect {
            return None;
        }
        let mut word = String::new();
        let mut tainted = false;
        let cmd_first = reading == Reading::Cmd && words.is_empty();
        scanner.scan_word(&mut word, &mut tainted, cmd_first)?;
        if !word.is_empty() {
            let touches_operator = match scanner.peek(0) {
                Some('<') | Some('>') => true,
                Some('&') => scanner.peek(1) == Some('>'),
                _ => false,
            };
            let descriptor =
                !tainted && touches_operator && word.chars().all(|ch| ch.is_ascii_digit());
            if !descriptor {
                words.push(word);
            }
        }
    }
    if pending.is_some() {
        return None;
    }
    finish_command(&mut out, &mut words, &mut redirects);
    Some(out)
}

fn finish_command(out: &mut Vec<Simple>, words: &mut Vec<String>, redirects: &mut Vec<Redirect>) {
    if !words.is_empty() || !redirects.is_empty() {
        out.push(Simple {
            words: std::mem::take(words),
            redirects: std::mem::take(redirects),
        });
    }
}

enum WordEnd {
    End,
    CmdSplit,
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

struct Scanner {
    chars: Vec<char>,
    i: usize,
    reading: Reading,
}

impl Scanner {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.i + offset).copied()
    }

    fn read_single(&mut self, word: &mut String, tainted: &mut bool) -> Option<()> {
        *tainted = true;
        self.i += 1;
        match self.reading {
            Reading::Posix => loop {
                let c = self.peek(0)?;
                self.i += 1;
                if c == '\'' {
                    return Some(());
                }
                word.push(c);
            },
            Reading::PowerShell => loop {
                let c = self.peek(0)?;
                self.i += 1;
                if c == '\'' {
                    if self.peek(0) == Some('\'') {
                        word.push('\'');
                        self.i += 1;
                    } else {
                        return Some(());
                    }
                } else {
                    word.push(c);
                }
            },
            Reading::Cmd => {
                word.push('\'');
                Some(())
            }
        }
    }

    fn read_double(&mut self, word: &mut String, tainted: &mut bool) -> Option<()> {
        *tainted = true;
        self.i += 1;
        match self.reading {
            Reading::Posix => loop {
                let c = self.peek(0)?;
                self.i += 1;
                if c == '"' {
                    return Some(());
                }
                if c == '\\' {
                    let next = self.peek(0)?;
                    if next == '\n' {
                        self.i += 1;
                        continue;
                    }
                    if next == '"' || next == '\\' {
                        word.push(next);
                        self.i += 1;
                    } else {
                        word.push('\\');
                    }
                } else {
                    word.push(c);
                }
            },
            Reading::PowerShell => loop {
                let c = self.peek(0)?;
                self.i += 1;
                if c == '"' {
                    if self.peek(0) == Some('"') {
                        word.push('"');
                        self.i += 1;
                    } else {
                        return Some(());
                    }
                } else {
                    word.push(c);
                }
            },
            Reading::Cmd => loop {
                match self.peek(0) {
                    Some('"') => {
                        self.i += 1;
                        return Some(());
                    }
                    Some('\n') | None => return Some(()),
                    Some(c) => {
                        word.push(c);
                        self.i += 1;
                    }
                }
            },
        }
    }

    fn scan_word(
        &mut self,
        word: &mut String,
        tainted: &mut bool,
        cmd_first: bool,
    ) -> Option<WordEnd> {
        let mut at_word_start = true;
        loop {
            let Some(c) = self.peek(0) else {
                return Some(WordEnd::End);
            };
            if c == '\n' || matches!(c, ';' | '|' | '&' | '<' | '>') || is_blank(c) {
                return Some(WordEnd::End);
            }
            if c == '#'
                && self.reading != Reading::Cmd
                && word.is_empty()
                && !*tainted
                && at_word_start
            {
                while self.peek(0).is_some_and(|ch| ch != '\n') {
                    self.i += 1;
                }
                return Some(WordEnd::End);
            }
            match (self.reading, c) {
                (Reading::Cmd, '\'') => {
                    at_word_start = false;
                    word.push('\'');
                    self.i += 1;
                }
                (Reading::Posix, '\\') => {
                    self.i += 1;
                    if self.peek(0) == Some('\n') {
                        self.i += 1;
                        continue;
                    }
                    *tainted = true;
                    at_word_start = false;
                    if let Some(next) = self.peek(0) {
                        word.push(next);
                        self.i += 1;
                    } else {
                        word.push('\\');
                    }
                }
                (Reading::Cmd | Reading::PowerShell, '\\') => {
                    at_word_start = false;
                    word.push('\\');
                    self.i += 1;
                }
                (Reading::Cmd, '^') => {
                    self.i += 1;
                    if self.peek(0) == Some('\n') {
                        self.i += 1;
                        continue;
                    }
                    *tainted = true;
                    at_word_start = false;
                    if let Some(next) = self.peek(0) {
                        word.push(next);
                        self.i += 1;
                    } else {
                        word.push('^');
                    }
                }
                (Reading::Posix | Reading::PowerShell, '^') => {
                    at_word_start = false;
                    word.push('^');
                    self.i += 1;
                }
                (_, '"') => {
                    at_word_start = false;
                    self.read_double(word, tainted)?;
                }
                (_, '\'') => {
                    at_word_start = false;
                    self.read_single(word, tainted)?;
                }
                (Reading::Cmd, ',') | (Reading::Cmd, '=') if cmd_first => {
                    self.i += 1;
                    return Some(WordEnd::CmdSplit);
                }
                (Reading::Posix | Reading::PowerShell, '(' | ')') => return None,
                (Reading::Posix | Reading::PowerShell, '{') => {
                    if !word.ends_with('@') {
                        return None;
                    }
                    let start = self.i + 1;
                    let mut j = start;
                    while let Some(&ch) = self.chars.get(j) {
                        if ch == '}' {
                            break;
                        }
                        if !(ch.is_ascii_alphanumeric() || ch == '-') {
                            return None;
                        }
                        j += 1;
                    }
                    if j == start || self.chars.get(j) != Some(&'}') {
                        return None;
                    }
                    word.push('{');
                    for &name_ch in &self.chars[start..j] {
                        word.push(name_ch);
                    }
                    word.push('}');
                    self.i = j + 1;
                    at_word_start = false;
                }
                (Reading::Posix | Reading::PowerShell, '}') => return None,
                (Reading::PowerShell, '\u{2013}'..='\u{2015}') if at_word_start => {
                    return None;
                }
                _ => {
                    at_word_start = false;
                    word.push(c);
                    self.i += 1;
                }
            }
        }
    }
}
