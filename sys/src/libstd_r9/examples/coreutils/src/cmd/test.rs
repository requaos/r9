//! `test` — evaluate an expression (`test(1)`, Plan 9's additions too).

pub fn run(args: &[String]) -> i32 {
    let mut arguments = args;
    if arguments.last().is_some_and(|argument| argument == "]") {
        arguments = &arguments[..arguments.len() - 1];
    }
    if arguments.is_empty() {
        return 2;
    }
    let mut parser = Parser { arguments, index: 0 };
    match parser.or() {
        Ok(true) if parser.index == arguments.len() => 0,
        Ok(false) if parser.index == arguments.len() => 1,
        Ok(_) | Err(_) => 2,
    }
}

struct Parser<'a> {
    arguments: &'a [String],
    index: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<String> {
        self.arguments.get(self.index).cloned()
    }

    fn next(&mut self) -> Option<String> {
        let value = self.peek()?;
        self.index += 1;
        Some(value)
    }

    fn or(&mut self) -> Result<bool, ()> {
        let mut value = self.and()?;
        while self.peek().as_deref() == Some("-o") {
            self.index += 1;
            let right = self.and()?;
            value = value || right;
        }
        Ok(value)
    }

    fn and(&mut self) -> Result<bool, ()> {
        let mut value = self.not()?;
        while self.peek().as_deref() == Some("-a") {
            self.index += 1;
            let right = self.not()?;
            value = value && right;
        }
        Ok(value)
    }

    fn not(&mut self) -> Result<bool, ()> {
        if self.peek().as_deref() == Some("!") {
            self.index += 1;
            return Ok(!self.not()?);
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<bool, ()> {
        if self.peek().as_deref() == Some("(") {
            self.index += 1;
            let value = self.or()?;
            if self.next().as_deref() != Some(")") {
                return Err(());
            }
            return Ok(value);
        }
        let Some(token) = self.next() else {
            return Ok(false);
        };
        if is_unary(&token) {
            let Some(operand) = self.next() else {
                return Err(());
            };
            return unary(&token, &operand);
        }
        if let Some(operator) = self.peek()
            && is_binary(&operator)
        {
            self.index += 1;
            let Some(right) = self.next() else {
                return Err(());
            };
            return binary(&token, &operator, &right);
        }
        Ok(!token.is_empty())
    }
}

fn is_unary(token: &str) -> bool {
    matches!(
        token,
        "-A" | "-L"
            | "-T"
            | "-f"
            | "-d"
            | "-r"
            | "-w"
            | "-x"
            | "-e"
            | "-c"
            | "-b"
            | "-u"
            | "-g"
            | "-s"
            | "-t"
            | "-n"
            | "-z"
    )
}

fn is_binary(token: &str) -> bool {
    matches!(
        token,
        "=" | "!=" | "-eq" | "-ne" | "-gt" | "-lt" | "-ge" | "-le" | "-older" | "-ot" | "-nt"
    )
}

fn unary(operator: &str, operand: &str) -> Result<bool, ()> {
    let metadata = std::fs::metadata(operand).ok();
    Ok(match operator {
        "-f" => metadata.is_some_and(|metadata| metadata.is_file()),
        "-d" => metadata.is_some_and(|metadata| metadata.is_dir()),
        "-e" | "-c" | "-b" | "-u" | "-g" => metadata.is_some(),
        "-r" | "-w" | "-x" => metadata.is_some_and(|metadata| {
            let mask = match operator {
                "-r" => 0o444,
                "-w" => 0o222,
                _ => 0o111,
            };
            crate::text::permission_mode(&metadata) & mask != 0
        }),
        "-s" => metadata.is_some_and(|metadata| metadata.len() > 0),
        "-A" => {
            metadata.is_some_and(|metadata| crate::text::mode_word(&metadata) & 0x4000_0000 != 0)
        }
        "-L" => {
            metadata.is_some_and(|metadata| crate::text::mode_word(&metadata) & 0x2000_0000 != 0)
        }
        "-T" => {
            metadata.is_some_and(|metadata| crate::text::mode_word(&metadata) & 0x0400_0000 != 0)
        }
        "-t" => false,
        "-n" => !operand.is_empty(),
        "-z" => operand.is_empty(),
        _ => return Err(()),
    })
}

fn binary(left: &str, operator: &str, right: &str) -> Result<bool, ()> {
    Ok(match operator {
        "=" => left == right,
        "!=" => left != right,
        "-eq" | "-ne" | "-gt" | "-lt" | "-ge" | "-le" => {
            let (Some(left), Some(right)) = (left.parse::<i64>().ok(), right.parse::<i64>().ok())
            else {
                return Err(());
            };
            match operator {
                "-eq" => left == right,
                "-ne" => left != right,
                "-gt" => left > right,
                "-lt" => left < right,
                "-ge" => left >= right,
                _ => left <= right,
            }
        }
        "-older" | "-ot" | "-nt" => {
            let left = std::fs::metadata(left).map_err(|_| ())?;
            let right = std::fs::metadata(right).map_err(|_| ())?;
            let (left, right) =
                (crate::text::mtime_seconds(&left), crate::text::mtime_seconds(&right));
            match operator {
                "-older" | "-ot" => left < right,
                _ => left > right,
            }
        }
        _ => return Err(()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn strings_numbers_and_files() {
        assert_eq!(run(&args(&["hello"])), 0);
        assert_eq!(run(&args(&[""])), 1);
        assert_eq!(run(&args(&["a", "=", "a"])), 0);
        assert_eq!(run(&args(&["a", "!=", "b"])), 0);
        assert_eq!(run(&args(&["3", "-gt", "2"])), 0);
        assert_eq!(run(&args(&["3", "-lt", "2"])), 1);
        let dir = crate::text::scratch("test");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(run(&args(&["-f", path])), 0);
        assert_eq!(run(&args(&["-d", path])), 1);
        assert_eq!(run(&args(&["-s", path])), 0);
        assert_eq!(run(&args(&["-e", path, "-a", "-f", path])), 0);
        assert_eq!(run(&args(&["!", "-e", path])), 1);
        assert_eq!(run(&args(&["(", "-e", path, "-o", "-d", path, ")"])), 0);
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn syntax_and_the_bracket_close() {
        assert_eq!(run(&args(&["-f"])), 2);
        assert_eq!(run(&args(&["(", "a"])), 2);
        assert_eq!(run(&args(&["a", "]", ""])), 2);
        assert_eq!(run(&args(&["a", "=", "a", "]"])), 0);
    }
}
