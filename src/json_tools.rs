//! Validation and formatting preserve number literals, key order, and duplicate keys.
#[derive(Clone, Debug)]
pub struct Issue {
    pub line: usize,
    pub column: usize,
    pub message: String,
}
pub fn validate(text: &str) -> Result<(), Issue> {
    serde_json::from_str::<serde_json::Value>(text)
        .map(|_| ())
        .map_err(|error| Issue {
            line: error.line(),
            column: error.column(),
            message: error.to_string(),
        })
}
pub fn format(text: &str) -> Result<String, Issue> {
    validate(text)?;
    let mut output = String::new();
    let mut depth = 0usize;
    let mut string = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if string {
            output.push(c);
            if c == '"' && !escaped {
                string = false;
            }
            escaped = c == '\\' && !escaped;
            continue;
        }
        match c {
            '"' => {
                string = true;
                escaped = false;
                output.push(c);
            }
            '{' | '[' => {
                output.push(c);
                depth += 1;
                let next = chars.clone().find(|c| !c.is_whitespace());
                if next != Some(if c == '{' { '}' } else { ']' }) {
                    output.push('\n');
                    output.push_str(&"  ".repeat(depth));
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if !output.ends_with(if c == '}' { '{' } else { '[' }) {
                    output.push('\n');
                    output.push_str(&"  ".repeat(depth));
                }
                output.push(c);
            }
            ',' => {
                output.push_str(",\n");
                output.push_str(&"  ".repeat(depth));
            }
            ':' => output.push_str(": "),
            c if c.is_whitespace() => {}
            _ => output.push(c),
        }
    }
    output.push('\n');
    Ok(output)
}
