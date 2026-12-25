//! NBT (Named Binary Tag) for Minecraft Java Edition 26.1.2.
//!
//! Two encodings are needed by a 26.1.2 server:
//! * the classic *named* form used by Anvil region files and `level.dat`: a root tag type
//!   byte followed by a root name and the payload;
//! * the *anonymous* form used by network packets since 1.20.2: a root tag type byte
//!   followed directly by the payload.
//!
//! Text components are sent as anonymous NBT. A bare `TAG_String` is a valid component, so
//! [`text_component`] produces the simplest correct representation.

pub mod mutf8;

use std::fmt;

const MAX_DEPTH: u32 = 512;
const MAX_COLLECTION_LEN: usize = 16 * 1024 * 1024;

/// Errors produced while decoding NBT.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NbtError {
    #[error("unexpected end of NBT data")]
    UnexpectedEof,
    #[error("unknown NBT tag type {0}")]
    UnknownTag(u8),
    #[error("NBT nesting is too deep")]
    TooDeep,
    #[error("NBT string is malformed modified UTF-8")]
    MalformedMutf8,
    #[error("NBT string is too long to encode")]
    StringTooLong,
    #[error("NBT collection is too large")]
    TooLarge,
    #[error("trailing NBT bytes")]
    TrailingBytes,
    #[error("NBT value has the wrong type (wanted {wanted}, found {found})")]
    TypeMismatch { wanted: &'static str, found: &'static str },
}

/// An NBT tag.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Tag>),
    Compound(Vec<(String, Tag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    /// The numeric tag id of this value.
    pub fn id(&self) -> u8 {
        match self {
            Tag::End => 0,
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }

    /// A short type name, used in error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Tag::End => "end",
            Tag::Byte(_) => "byte",
            Tag::Short(_) => "short",
            Tag::Int(_) => "int",
            Tag::Long(_) => "long",
            Tag::Float(_) => "float",
            Tag::Double(_) => "double",
            Tag::ByteArray(_) => "byte array",
            Tag::String(_) => "string",
            Tag::List(_) => "list",
            Tag::Compound(_) => "compound",
            Tag::IntArray(_) => "int array",
            Tag::LongArray(_) => "long array",
        }
    }

    /// Builds a compound from `(key, value)` pairs.
    pub fn compound<K, I>(fields: I) -> Tag
    where
        K: Into<String>,
        I: IntoIterator<Item = (K, Tag)>,
    {
        Tag::Compound(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// Builds a `TAG_String`.
    pub fn string(s: impl Into<String>) -> Tag {
        Tag::String(s.into())
    }

    /// Looks up a key in a compound; `None` for non-compounds or missing keys.
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Mutable variant of [`Tag::get`].
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Tag> {
        match self {
            Tag::Compound(fields) => fields.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Inserts or replaces a key in a compound. Returns `false` if this is not a compound.
    pub fn insert(&mut self, key: impl Into<String>, value: Tag) -> bool {
        let key = key.into();
        match self {
            Tag::Compound(fields) => {
                if let Some((_, v)) = fields.iter_mut().find(|(k, _)| *k == key) {
                    *v = value;
                } else {
                    fields.push((key, value));
                }
                true
            }
            _ => false,
        }
    }

    /// Removes a key from a compound.
    pub fn remove(&mut self, key: &str) -> Option<Tag> {
        match self {
            Tag::Compound(fields) => {
                let idx = fields.iter().position(|(k, _)| k == key)?;
                Some(fields.remove(idx).1)
            }
            _ => None,
        }
    }

    /// Whether this is a compound containing `key`.
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_byte(&self) -> Option<i8> {
        match self {
            Tag::Byte(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        self.as_byte().map(|v| v != 0)
    }

    pub fn as_short(&self) -> Option<i16> {
        match self {
            Tag::Short(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Tag::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Tag::Long(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Tag::Float(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Tag::Double(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_compound(&self) -> Option<&[(String, Tag)]> {
        match self {
            Tag::Compound(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_long_array(&self) -> Option<&[i64]> {
        match self {
            Tag::LongArray(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_byte_array(&self) -> Option<&[u8]> {
        match self {
            Tag::ByteArray(v) => Some(v),
            _ => None,
        }
    }

    /// Encodes as anonymous network NBT: root type byte followed by the payload.
    pub fn to_anon_bytes(&self) -> Result<Vec<u8>, NbtError> {
        let mut out = Vec::new();
        self.write_anon(&mut out)?;
        Ok(out)
    }

    /// Appends anonymous network NBT to `out`.
    pub fn write_anon(&self, out: &mut Vec<u8>) -> Result<(), NbtError> {
        out.push(self.id());
        self.write_payload(out)
    }

    /// Appends the classic named root representation (type byte, root name, payload).
    pub fn write_named(&self, root_name: &str, out: &mut Vec<u8>) -> Result<(), NbtError> {
        out.push(self.id());
        write_string(root_name, out)?;
        self.write_payload(out)
    }

    /// Appends only the payload of this tag (no type byte, no name).
    pub fn write_payload(&self, out: &mut Vec<u8>) -> Result<(), NbtError> {
        match self {
            Tag::End => {}
            Tag::Byte(v) => out.push(*v as u8),
            Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
            Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
            Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
            Tag::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
            Tag::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
            Tag::ByteArray(v) => {
                write_len(v.len(), out)?;
                out.extend_from_slice(v);
            }
            Tag::String(s) => write_string(s, out)?,
            Tag::List(items) => {
                let element_id = items.first().map_or(0, Tag::id);
                if items.iter().any(|t| t.id() != element_id) {
                    return Err(NbtError::TypeMismatch {
                        wanted: "uniform list elements",
                        found: "mixed",
                    });
                }
                out.push(element_id);
                write_len(items.len(), out)?;
                for item in items {
                    item.write_payload(out)?;
                }
            }
            Tag::Compound(fields) => {
                for (key, value) in fields {
                    if matches!(value, Tag::End) {
                        continue;
                    }
                    out.push(value.id());
                    write_string(key, out)?;
                    value.write_payload(out)?;
                }
                out.push(0);
            }
            Tag::IntArray(v) => {
                write_len(v.len(), out)?;
                for x in v {
                    out.extend_from_slice(&x.to_be_bytes());
                }
            }
            Tag::LongArray(v) => {
                write_len(v.len(), out)?;
                for x in v {
                    out.extend_from_slice(&x.to_be_bytes());
                }
            }
        }
        Ok(())
    }

    /// Parses anonymous network NBT. The whole input must be consumed.
    pub fn parse_anon(input: &[u8]) -> Result<Tag, NbtError> {
        let mut p = Parser::new(input);
        let tag = p.read_root()?;
        if p.pos != input.len() {
            return Err(NbtError::TrailingBytes);
        }
        Ok(tag)
    }

    /// Parses anonymous network NBT and returns the tag plus the number of bytes consumed.
    pub fn parse_anon_prefix(input: &[u8]) -> Result<(Tag, usize), NbtError> {
        let mut p = Parser::new(input);
        let tag = p.read_root()?;
        Ok((tag, p.pos))
    }

    /// Parses the classic named root form and returns `(root_name, tag)`.
    pub fn parse_named(input: &[u8]) -> Result<(String, Tag), NbtError> {
        let mut p = Parser::new(input);
        let id = p.u8()?;
        let name = p.string()?;
        let tag = p.read_payload(id, 0)?;
        if p.pos != input.len() {
            return Err(NbtError::TrailingBytes);
        }
        Ok((name, tag))
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tag::End => f.write_str("END"),
            Tag::Byte(v) => write!(f, "{v}b"),
            Tag::Short(v) => write!(f, "{v}s"),
            Tag::Int(v) => write!(f, "{v}"),
            Tag::Long(v) => write!(f, "{v}L"),
            Tag::Float(v) => write!(f, "{v}f"),
            Tag::Double(v) => write!(f, "{v}d"),
            Tag::ByteArray(v) => write!(f, "[B;{}]", v.len()),
            Tag::String(s) => write!(f, "{s:?}"),
            Tag::List(v) => write!(f, "{v:?}"),
            Tag::Compound(v) => f.debug_map().entries(v.iter().map(|(k, t)| (k, t))).finish(),
            Tag::IntArray(v) => write!(f, "[I;{}]", v.len()),
            Tag::LongArray(v) => write!(f, "[L;{}]", v.len()),
        }
    }
}

fn write_string(s: &str, out: &mut Vec<u8>) -> Result<(), NbtError> {
    let start = out.len();
    out.extend_from_slice(&[0, 0]);
    mutf8::encode(s, out);
    let len = out.len() - start - 2;
    if len > u16::MAX as usize {
        out.truncate(start);
        return Err(NbtError::StringTooLong);
    }
    out[start..start + 2].copy_from_slice(&(len as u16).to_be_bytes());
    Ok(())
}

fn write_len(len: usize, out: &mut Vec<u8>) -> Result<(), NbtError> {
    if len > i32::MAX as usize || len > MAX_COLLECTION_LEN {
        return Err(NbtError::TooLarge);
    }
    out.extend_from_slice(&(len as i32).to_be_bytes());
    Ok(())
}

struct Parser<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Parser { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], NbtError> {
        let end = self.pos.checked_add(n).ok_or(NbtError::UnexpectedEof)?;
        let slice = self.buf.get(self.pos..end).ok_or(NbtError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, NbtError> {
        Ok(self.take(1)?[0])
    }

    fn i16(&mut self) -> Result<i16, NbtError> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn len(&mut self) -> Result<usize, NbtError> {
        let n = i32::from_be_bytes(self.take(4)?.try_into().unwrap());
        if n < 0 {
            return Err(NbtError::TooLarge);
        }
        let n = n as usize;
        if n > MAX_COLLECTION_LEN {
            return Err(NbtError::TooLarge);
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, NbtError> {
        let len = usize::from(u16::from_be_bytes(self.take(2)?.try_into().unwrap()));
        let bytes = self.take(len)?;
        mutf8::decode(bytes)
    }

    fn read_root(&mut self) -> Result<Tag, NbtError> {
        let id = self.u8()?;
        if id == 0 {
            return Ok(Tag::End);
        }
        self.read_payload(id, 0)
    }

    fn read_payload(&mut self, id: u8, depth: u32) -> Result<Tag, NbtError> {
        if depth > MAX_DEPTH {
            return Err(NbtError::TooDeep);
        }
        Ok(match id {
            0 => Tag::End,
            1 => Tag::Byte(self.u8()? as i8),
            2 => Tag::Short(self.i16()?),
            3 => Tag::Int(i32::from_be_bytes(self.take(4)?.try_into().unwrap())),
            4 => Tag::Long(i64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            5 => Tag::Float(f32::from_be_bytes(self.take(4)?.try_into().unwrap())),
            6 => Tag::Double(f64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            7 => {
                let n = self.len()?;
                Tag::ByteArray(self.take(n)?.to_vec())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let element_id = self.u8()?;
                let n = self.len()?;
                if element_id == 0 && n > 0 {
                    return Err(NbtError::UnknownTag(0));
                }
                // Every element occupies at least one byte, which bounds the allocation.
                if n > self.buf.len().saturating_sub(self.pos) {
                    return Err(NbtError::UnexpectedEof);
                }
                let mut items = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    items.push(self.read_payload(element_id, depth + 1)?);
                }
                Tag::List(items)
            }
            10 => {
                let mut fields = Vec::new();
                loop {
                    let tag_id = self.u8()?;
                    if tag_id == 0 {
                        break;
                    }
                    let name = self.string()?;
                    let value = self.read_payload(tag_id, depth + 1)?;
                    fields.push((name, value));
                }
                Tag::Compound(fields)
            }
            11 => {
                let n = self.len()?;
                if n > self.buf.len().saturating_sub(self.pos) / 4 {
                    return Err(NbtError::UnexpectedEof);
                }
                let mut v = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    v.push(i32::from_be_bytes(self.take(4)?.try_into().unwrap()));
                }
                Tag::IntArray(v)
            }
            12 => {
                let n = self.len()?;
                if n > self.buf.len().saturating_sub(self.pos) / 8 {
                    return Err(NbtError::UnexpectedEof);
                }
                let mut v = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    v.push(i64::from_be_bytes(self.take(8)?.try_into().unwrap()));
                }
                Tag::LongArray(v)
            }
            other => return Err(NbtError::UnknownTag(other)),
        })
    }
}

/// Builds a plain text component (`{text: "..."}`).
pub fn text_component(text: impl Into<String>) -> Tag {
    Tag::Compound(vec![("text".to_string(), Tag::String(text.into()))])
}

/// Builds a coloured text component (`{text: "...", color: "..."}`).
pub fn colored_text(text: impl Into<String>, color: &str) -> Tag {
    Tag::Compound(vec![
        ("text".to_string(), Tag::String(text.into())),
        ("color".to_string(), Tag::String(color.to_string())),
    ])
}

/// Builds a text component that joins several child components.
pub fn text_children(children: Vec<Tag>) -> Tag {
    Tag::Compound(vec![("text".to_string(), Tag::String(String::new())), ("extra".to_string(), Tag::List(children))])
}

/// Plain-text rendering of a text component (best effort, used in logs and console output).
pub struct ComponentText;

/// Extracts readable text from a decoded text component.
pub fn component_to_plain(tag: &Tag) -> String {
    let mut out = String::new();
    push_plain(tag, &mut out);
    out
}

fn push_plain(tag: &Tag, out: &mut String) {
    match tag {
        Tag::String(s) => out.push_str(s),
        Tag::Compound(fields) => {
            if let Some(Tag::String(s)) = tag.get("text") {
                out.push_str(s);
            } else if let Some(Tag::String(s)) = tag.get("translate") {
                out.push_str(s);
            }
            if let Some(Tag::List(extra)) = tag.get("extra") {
                for child in extra {
                    push_plain(child, out);
                }
            }
            let _ = fields;
        }
        Tag::List(items) => {
            for it in items {
                push_plain(it, out);
            }
        }
        Tag::Int(v) => out.push_str(&v.to_string()),
        Tag::Long(v) => out.push_str(&v.to_string()),
        Tag::Byte(v) => out.push_str(&v.to_string()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        // The classic "hello_world.nbt" test vector: root "hello world" {name: "Bananrama"}.
        let bytes = [
            0x0a, 0x00, 0x0b, b'h', b'e', b'l', b'l', b'o', b' ', b'w', b'o', b'r', b'l', b'd', 0x08,
            0x00, 0x04, b'n', b'a', b'm', b'e', 0x00, 0x09, b'B', b'a', b'n', b'a', b'n', b'r', b'a',
            b'm', b'a', 0x00,
        ];
        bytes.to_vec()
    }

    #[test]
    fn named_hello_world() {
        let (name, tag) = Tag::parse_named(&fixture()).unwrap();
        assert_eq!(name, "hello world");
        assert_eq!(tag.get("name").and_then(Tag::as_str), Some("Bananrama"));
        let mut out = Vec::new();
        tag.write_named("hello world", &mut out).unwrap();
        assert_eq!(out, fixture());
    }

    #[test]
    fn anon_round_trip() {
        let tag = Tag::compound([
            ("a", Tag::Int(42)),
            ("b", Tag::String("hi".into())),
            ("c", Tag::List(vec![Tag::Long(1), Tag::Long(2)])),
            ("d", Tag::Double(1.5)),
        ]);
        let bytes = tag.to_anon_bytes().unwrap();
        assert_eq!(Tag::parse_anon(&bytes).unwrap(), tag);
    }

    #[test]
    fn anon_string_is_bare() {
        let bytes = Tag::string("ghast capture").to_anon_bytes().unwrap();
        assert_eq!(
            bytes,
            [&[0x08u8, 0x00, 0x0d][..], b"ghast capture"].concat()
        );
        assert_eq!(Tag::parse_anon(&bytes).unwrap(), Tag::string("ghast capture"));
    }

    #[test]
    fn component_text() {
        let tag = colored_text("Hello", "gold");
        assert_eq!(component_to_plain(&tag), "Hello");
        assert_eq!(component_to_plain(&Tag::string("x")), "x");
    }

    #[test]
    fn rejects_garbage() {
        assert!(Tag::parse_anon(&[0xff]).is_err());
        assert!(Tag::parse_anon(&[0x0a, 0x01]).is_err());
        let deep = vec![0x0a; 600];
        assert!(Tag::parse_anon(&deep).is_err());
    }
}
