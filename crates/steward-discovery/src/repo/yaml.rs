//! YAML as JSON, its scalars as strings. Built from events, without recursion on the input.

use std::collections::HashMap;

use saphyr_parser::{Event, Parser};
use serde_json::{Map, Value};

const MAX_DEPTH: usize = 32;
/// What the copies of one file may take, about in bytes: an alias of aliases doubles with every line.
const MAX_COPIED: usize = 8 * 1024 * 1024;

enum Open {
    List(Vec<Value>),
    /// With the key whose value comes next.
    Map(Map<String, Value>, Option<String>),
}

/// The last document of a file a package manager wrote. An anchor, an alias or a tag is refused before anything is made of
/// it. The error never quotes the text.
pub fn last_document(text: &str) -> Result<Value, String> {
    Ok(read(text, false)?.pop().unwrap_or(Value::Null))
}

/// Every document of a file people write. An alias is a copy of what it names. A tag is refused.
pub fn documents(text: &str) -> Result<Vec<Value>, String> {
    read(text, true)
}

fn read(text: &str, aliases: bool) -> Result<Vec<Value>, String> {
    let mut documents = Vec::new();
    // With the number of its anchor, 0 for none.
    let mut open: Vec<(Open, usize)> = Vec::new();
    let mut anchors: HashMap<usize, Value> = HashMap::new();
    let mut copied = 0;
    for event in Parser::new_from_str(text) {
        let (event, span) =
            event.map_err(|e| format!("not valid YAML (line {})", e.marker().line()))?;
        let invalid = |what: &str| format!("not valid YAML (line {}): {what}", span.start.line());
        let (anchor, tagged) = match &event {
            Event::Scalar(_, _, anchor, tag) => (*anchor, tag.is_some()),
            Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) => {
                (*anchor, tag.is_some())
            }
            _ => (0, false),
        };
        let marked = anchor != 0 || matches!(event, Event::Alias(_));
        if tagged || marked && !aliases {
            return Err(invalid(match aliases {
                true => "steward reads no tag",
                false => "steward reads no anchor, alias or tag",
            }));
        }
        let mut copy = |v: &Value| {
            copied += size(v);
            match copied <= MAX_COPIED {
                true => Ok(v.clone()),
                false => Err(invalid("its aliases make too much of it")),
            }
        };
        let (value, anchor) = match event {
            Event::Scalar(text, ..) => (Value::String(text.into_owned()), anchor),
            Event::Alias(of) => {
                let named = anchors.get(&of);
                let named = named.ok_or_else(|| invalid("an alias of what it is in"))?;
                (copy(named)?, 0)
            }
            start @ (Event::SequenceStart(..) | Event::MappingStart(..)) => {
                if open.len() == MAX_DEPTH {
                    return Err(invalid("nested too deep"));
                }
                if matches!(open.last(), Some((Open::Map(_, None), _))) {
                    return Err(invalid("a key that is not text"));
                }
                let new = match start {
                    Event::SequenceStart(..) => Open::List(Vec::new()),
                    _ => Open::Map(Map::new(), None),
                };
                open.push((new, anchor));
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match open.pop() {
                Some((Open::List(list), anchor)) => (Value::Array(list), anchor),
                Some((Open::Map(map, _), anchor)) => (Value::Object(map), anchor),
                None => return Err(invalid("an end without a start")),
            },
            _ => continue,
        };
        if anchor != 0 {
            anchors.insert(anchor, copy(&value)?);
        }
        match open.last_mut().map(|(o, _)| o) {
            None => documents.push(value),
            Some(Open::List(list)) => list.push(value),
            Some(Open::Map(map, key)) => match (key.take(), value) {
                (Some(k), v) => {
                    map.insert(k, v);
                }
                (None, Value::String(k)) if !map.contains_key(&k) => *key = Some(k),
                (None, _) => return Err(invalid("a repeated key")),
            },
        }
    }
    Ok(documents)
}

/// About what a value takes in memory. As deep as [`MAX_DEPTH`] and what aliases put in each other.
fn size(v: &Value) -> usize {
    // Fixed, so that a file is read or refused alike in every build. A map takes room for eleven entries from the first
    // one on.
    let own = if v.is_object() { 640 } else { 64 };
    own + match v {
        Value::String(s) => s.len(),
        Value::Array(all) => all.iter().map(size).sum(),
        Value::Object(all) => all.iter().map(|(k, v)| k.len() + size(v)).sum(),
        _ => 0,
    }
}
