//! The YAML pnpm writes, as JSON. Built from events, so an anchor, an alias or a tag is refused
//! before anything is made of it, and without recursion on the input.

use saphyr_parser::{Event, Parser};
use serde_json::{Map, Value};

const MAX_DEPTH: usize = 32;

enum Open {
    List(Vec<Value>),
    /// With the key whose value comes next.
    Map(Map<String, Value>, Option<String>),
}

/// The last document of `text`, its scalars as strings. The error never quotes the text.
pub fn last_document(text: &str) -> Result<Value, String> {
    let mut last = Value::Null;
    let mut open: Vec<Open> = Vec::new();
    for event in Parser::new_from_str(text) {
        let (event, span) =
            event.map_err(|e| format!("not valid YAML (line {})", e.marker().line()))?;
        let invalid = |what: &str| format!("not valid YAML (line {}): {what}", span.start.line());
        let marked = match &event {
            Event::Alias(_) => true,
            Event::Scalar(_, _, anchor, tag) => *anchor != 0 || tag.is_some(),
            Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) => {
                *anchor != 0 || tag.is_some()
            }
            _ => false,
        };
        if marked {
            return Err(invalid("steward reads no anchor, alias or tag"));
        }
        let value = match event {
            Event::Scalar(text, ..) => Value::String(text.into_owned()),
            start @ (Event::SequenceStart(..) | Event::MappingStart(..)) => {
                if open.len() == MAX_DEPTH {
                    return Err(invalid("nested too deep"));
                }
                if matches!(open.last(), Some(Open::Map(_, None))) {
                    return Err(invalid("a key that is not text"));
                }
                open.push(match start {
                    Event::SequenceStart(..) => Open::List(Vec::new()),
                    _ => Open::Map(Map::new(), None),
                });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match open.pop() {
                Some(Open::List(list)) => Value::Array(list),
                Some(Open::Map(map, _)) => Value::Object(map),
                None => return Err(invalid("an end without a start")),
            },
            _ => continue,
        };
        match open.last_mut() {
            None => last = value,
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
    Ok(last)
}
