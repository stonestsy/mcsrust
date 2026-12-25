//! Legacy `§`-formatted text to JSON and NBT text components.

use mcs_nbt::Tag;
use serde_json::{Value, json};

const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Segment {
    pub text: String,
    pub color: Option<&'static str>,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    pub obfuscated: bool,
}

impl Segment {
    fn is_plain(&self) -> bool {
        self.color.is_none() && !self.bold && !self.italic && !self.underlined && !self.strikethrough && !self.obfuscated
    }
}

/// Splits legacy formatted text into styled segments.
pub fn parse_legacy(input: &str) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut current = Segment::default();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            if let Some(&code) = chars.peek() {
                chars.next();
                let code = code.to_ascii_lowercase();
                if let Some(idx) = code.to_digit(16) {
                    if !current.text.is_empty() {
                        segments.push(std::mem::take(&mut current));
                    }
                    current.color = Some(COLORS[idx as usize]);
                    current.bold = false;
                    current.italic = false;
                    current.underlined = false;
                    current.strikethrough = false;
                    current.obfuscated = false;
                    continue;
                }
                match code {
                    'l' => current.bold = true,
                    'o' => current.italic = true,
                    'n' => current.underlined = true,
                    'm' => current.strikethrough = true,
                    'k' => current.obfuscated = true,
                    'r' => {
                        if !current.text.is_empty() {
                            segments.push(std::mem::take(&mut current));
                        }
                        current = Segment::default();
                        continue;
                    }
                    _ => {
                        current.text.push('§');
                        current.text.push(code);
                        continue;
                    }
                }
                // A style code changes the style of following text; start a new segment if
                // the current one already has text.
                if !current.text.is_empty() {
                    let mut next = current.clone();
                    next.text.clear();
                    segments.push(std::mem::replace(&mut current, next));
                }
                continue;
            }
        }
        current.text.push(ch);
    }
    if !current.text.is_empty() || segments.is_empty() {
        segments.push(current);
    }
    segments
}

fn segment_json(seg: &Segment) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("text".into(), Value::String(seg.text.clone()));
    if let Some(color) = seg.color {
        map.insert("color".into(), Value::String(color.to_string()));
    }
    if seg.bold {
        map.insert("bold".into(), Value::Bool(true));
    }
    if seg.italic {
        map.insert("italic".into(), Value::Bool(true));
    }
    if seg.underlined {
        map.insert("underlined".into(), Value::Bool(true));
    }
    if seg.strikethrough {
        map.insert("strikethrough".into(), Value::Bool(true));
    }
    if seg.obfuscated {
        map.insert("obfuscated".into(), Value::Bool(true));
    }
    Value::Object(map)
}

/// Converts legacy formatted text into a JSON chat component.
pub fn legacy_to_json(input: &str) -> Value {
    let segments = parse_legacy(input);
    if segments.len() == 1 && segments[0].is_plain() {
        return json!({ "text": segments[0].text });
    }
    let extra: Vec<Value> = segments.iter().map(segment_json).collect();
    json!({ "text": "", "extra": extra })
}

fn segment_tag(seg: &Segment) -> Tag {
    let mut fields: Vec<(String, Tag)> = vec![("text".to_string(), Tag::String(seg.text.clone()))];
    if let Some(color) = seg.color {
        fields.push(("color".to_string(), Tag::String(color.to_string())));
    }
    if seg.bold {
        fields.push(("bold".to_string(), Tag::Byte(1)));
    }
    if seg.italic {
        fields.push(("italic".to_string(), Tag::Byte(1)));
    }
    if seg.underlined {
        fields.push(("underlined".to_string(), Tag::Byte(1)));
    }
    if seg.strikethrough {
        fields.push(("strikethrough".to_string(), Tag::Byte(1)));
    }
    if seg.obfuscated {
        fields.push(("obfuscated".to_string(), Tag::Byte(1)));
    }
    Tag::Compound(fields)
}

/// Converts legacy formatted text into a text component tag.
pub fn legacy_to_tag(input: &str) -> Tag {
    let segments = parse_legacy(input);
    if segments.len() == 1 && segments[0].is_plain() {
        return Tag::String(segments[0].text.clone());
    }
    let extra: Vec<Tag> = segments.iter().map(segment_tag).collect();
    Tag::Compound(vec![
        ("text".to_string(), Tag::String(String::new())),
        ("extra".to_string(), Tag::List(extra)),
    ])
}

/// Anonymous-NBT encoded text component for legacy formatted text.
pub fn legacy_to_nbt(input: &str) -> Vec<u8> {
    legacy_to_tag(input).to_anon_bytes().unwrap_or_default()
}

/// Anonymous-NBT encoded plain text component.
pub fn plain_text_nbt(text: &str) -> Vec<u8> {
    Tag::String(text.to_string()).to_anon_bytes().unwrap_or_default()
}

/// Anonymous-NBT encoded single-colour text component.
pub fn colored_text_nbt(text: &str, color: &str) -> Vec<u8> {
    Tag::Compound(vec![
        ("text".to_string(), Tag::String(text.to_string())),
        ("color".to_string(), Tag::String(color.to_string())),
    ])
    .to_anon_bytes()
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_stays_simple() {
        assert_eq!(legacy_to_json("hello"), json!({"text": "hello"}));
        assert_eq!(legacy_to_tag("hello"), Tag::String("hello".into()));
    }

    #[test]
    fn colors_and_styles() {
        let segments = parse_legacy("§6Hello §lworld§r!");
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].text, "Hello ");
        assert_eq!(segments[0].color, Some("gold"));
        assert_eq!(segments[1].text, "world");
        assert!(segments[1].bold);
        assert_eq!(segments[2].text, "!");
        assert!(segments[2].is_plain());

        let value = legacy_to_json("§aGreen");
        assert_eq!(value["extra"][0]["color"], "green");
        let tag = legacy_to_tag("§aGreen");
        assert!(matches!(tag, Tag::Compound(_)));
        assert!(!legacy_to_nbt("§aGreen").is_empty());
    }

    #[test]
    fn trailing_section_sign_is_kept() {
        let segments = parse_legacy("100§");
        assert_eq!(segments[0].text, "100§");
    }
}
