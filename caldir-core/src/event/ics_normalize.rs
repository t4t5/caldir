//! Pre-parse ICS line repair and case normalization.
//!
//! Handles real-world ICS quirks before handing text to the `icalendar` parser:
//! - RFC 5545 line unfolding (`CRLF`/`LF` + leading space/tab)
//! - Repairing unescaped line breaks inside property values or quoted parameters
//! - Uppercasing component, property, and parameter names (RFC 5545 §3.1 is
//!   case-insensitive, while `icalendar` is case-sensitive)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineState {
    Header,
    QuotedParam,
    Value,
}

/// Unfold RFC 5545 continuation lines after normalizing CRLF to LF.
pub fn unfold(data: &str) -> String {
    icalendar::parser::unfold(&data.replace("\r\n", "\n"))
}

/// Unfold, join broken unescaped continuation lines, and uppercase ICS names.
pub fn normalize(data: &str) -> String {
    join_broken_lines(&unfold(data))
        .split_inclusive('\n')
        .map(normalize_line)
        .collect()
}

/// True if an unfolded line starts a new ICS content line (or is blank).
/// Any other line continues the previous value after an unescaped line break.
pub fn starts_content_line(unfolded: &str) -> bool {
    let line = unfolded.trim_end_matches(['\r', '\n']);
    let rest = line.trim_start_matches(|c: char| c.is_alphanumeric() || ".,/_-".contains(c));
    line.is_empty() || (rest.len() < line.len() && rest.starts_with([';', ':']))
}

/// Track whether a content line has reached its value or is still inside a quoted parameter.
pub fn next_line_state(state: LineState, line: &str, continues: bool) -> LineState {
    if continues {
        advance_line_state(state, line)
    } else if line.trim_end_matches(['\r', '\n']).is_empty() {
        LineState::Value
    } else {
        advance_line_state(LineState::Header, line)
    }
}

fn advance_line_state(mut state: LineState, line: &str) -> LineState {
    let mut prev = None;
    for ch in line.chars() {
        match state {
            // A quote only opens a parameter value; elsewhere it's literal, as icalendar reads it.
            LineState::Header => match ch {
                '"' if matches!(prev, Some('=' | ',')) => state = LineState::QuotedParam,
                ':' => return LineState::Value,
                _ => {}
            },
            LineState::QuotedParam => {
                if ch == '"' {
                    state = LineState::Header;
                }
            }
            LineState::Value => return LineState::Value,
        }
        prev = Some(ch);
    }
    state
}

fn join_broken_lines(unfolded: &str) -> String {
    let mut joined = String::with_capacity(unfolded.len());
    let mut state = LineState::Value;
    for line in unfolded.split_inclusive('\n') {
        let continues =
            !joined.is_empty() && (state == LineState::QuotedParam || !starts_content_line(line));
        if continues {
            let mut breaks = 0;
            while joined.ends_with('\n') {
                joined.pop();
                breaks += 1;
            }
            for _ in 0..breaks {
                joined.push_str("\\n");
            }
        }
        state = next_line_state(state, line, continues);
        joined.push_str(line);
    }
    joined
}

// Names are case-insensitive (RFC 5545 §3.1) but the parser is not; uppercase before decoding.
fn normalize_line(line: &str) -> String {
    if let Some((name, _)) = line.split_once(':')
        && (name.eq_ignore_ascii_case("BEGIN") || name.eq_ignore_ascii_case("END"))
    {
        return line.to_ascii_uppercase();
    }

    let mut normalized = String::with_capacity(line.len());
    let mut start = 0;
    let mut quoted = false;
    for (index, ch) in line.char_indices() {
        if ch == '"' {
            quoted = !quoted;
        }
        if quoted || !matches!(ch, ';' | ':') {
            continue;
        }
        let part = &line[start..index];
        match part.split_once('=') {
            Some((key, value)) if !key.trim().eq_ignore_ascii_case("VALUE") => {
                normalized.push_str(&key.to_ascii_uppercase());
                normalized.push('=');
                normalized.push_str(value);
            }
            _ => normalized.push_str(&part.to_ascii_uppercase()),
        }
        normalized.push(ch);
        start = index + ch.len_utf8();
        if ch == ':' {
            break;
        }
    }
    normalized.push_str(&line[start..]);
    normalized
}

#[cfg(test)]
mod tests {
    use crate::Event;

    #[test]
    fn repairs_unescaped_newlines_in_description() {
        let ics = "BEGIN:VCALENDAR\r\n\
                   VERSION:2.0\r\n\
                   BEGIN:VEVENT\r\n\
                   UID:broken@caldir\r\n\
                   DTSTART:20260515T100000Z\r\n\
                   DESCRIPTION:Line one\r\n\
                   Line two without leading space\r\n\
                   SUMMARY:Broken feed event\r\n\
                   END:VEVENT\r\n\
                   END:VCALENDAR\r\n";

        let event = Event::parse_single_ics(ics);

        assert_eq!(
            event.description.as_deref(),
            Some("Line one\nLine two without leading space")
        );
        assert_eq!(event.summary.as_deref(), Some("Broken feed event"));
    }

    #[test]
    fn normalizes_lowercase_component_property_and_param_names() {
        let ics = "begin:vcalendar\r\n\
                   version:2.0\r\n\
                   begin:vevent\r\n\
                   uid:lower@caldir\r\n\
                   dtstart;tzid=Europe/Stockholm:20260515T100000\r\n\
                   summary:Lowercase Event\r\n\
                   end:vevent\r\n\
                   end:vcalendar\r\n";

        let event = Event::parse_single_ics(ics);

        assert_eq!(event.uid.as_str(), "lower@caldir");
        assert_eq!(event.summary.as_deref(), Some("Lowercase Event"));
    }
}
