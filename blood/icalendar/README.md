# icalendar 0.1.0

A dependency-free iCalendar content parser and serializer for Blood 0.0.24, licensed under MIT. No host capabilities are required. Add the extracted directory to your workspace members and add `Dep { name: "icalendar", caps: [] }` to the consuming package.

```blood
let document = icalendar.parse("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n")?
let canonical = icalendar.serialize(document)
let params = icalendar.parse_parameters(";MEMBER=\"mailto:a\",\"mailto:b\"")?
let title = icalendar.decode_text("Planning\\, part 2")?
let wire = icalendar.encode_text(title)
let duration = icalendar.parse_duration("P1DT30M")?
```

`parse` returns a vector of top-level components. Their ordered entries preserve nested components, duplicate properties, vendor extensions, raw parameter suffixes and escaped values. Property and component names are uppercased. Input may use CRLF or LF. Use `parse_bytes` on wire input to unfold before UTF-8 validation, including a split inside a character. The parser buffers its input and limits nesting to 64. Bound input size in the caller.

`serialize` expects a valid tree such as the output of `parse`. It writes CRLF and folds on UTF-8 boundaries at 75 octets including continuation spaces. Use `encode_text` on plain text before inserting it into a TEXT property. Supply valid names and parameter suffixes and keep raw line breaks out of constructed fields.

`parse_parameters` takes the suffix beginning with a semicolon and returns ordered parameter names and lists of decoded values, including quoted separators and RFC 6868 caret escapes. TEXT encoding is separate. `parse_duration` preserves calendar days separately from elapsed seconds, including signed values. Apply any property-specific restrictions in the caller.

Handle `icalendar.Invalid` and `std.Malformed`. Syntax errors report the physical line where the offending content line began. Line zero indicates an error outside a particular line, including an unclosed component at EOF. Component schemas, date and timezone interpretation and recurrence expansion are outside this package.

Run `blood check`, `blood test --engine vm` and `blood test --engine native --skip-tag tape` from this directory with Blood and Clang installed.
