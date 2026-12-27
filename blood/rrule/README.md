# rrule 0.1.0

A dependency-free civil-time recurrence library for Blood 0.0.24, licensed under MIT. Add the extracted directory to your workspace members and add `Dep { name: "rrule", caps: [] }` to the consuming package.

```blood
let first = std.time.parse_date("2026-01-05")?
let next = std.time.parse_date("2026-01-12")?
let rule = rrule.parse("FREQ=WEEKLY;COUNT=2")?
let found = rrule.any_day(rule, first, next, { date => date == next })?
```

Pass the property value without the `RRULE:` prefix. `dates(rule, start, first, last)` returns civil dates in an inclusive range. `any_day` checks these dates with a predicate. Both date APIs reject rules with clock selectors. Invalid dates are skipped. Earlier occurrences count toward COUNT before range filtering and exclusions.

Use `wall_times(rule, start, first, last, limit)` for clock rules. Its time arguments and results are civil seconds from 1970-01-01 00:00:00 on a clock with 86,400 seconds per day. Apply zone offsets separately. The range includes both endpoints. The limit bounds the number of results. BYSETPOS indexes the sorted product of dates and clock fields within each complete frequency period, even when the requested window ends mid-period.

Supported frequencies are HOURLY, DAILY, WEEKLY, MONTHLY and YEARLY. Selectors include INTERVAL up to 1,000, COUNT, UNTIL, WKST, BYMONTH, BYWEEKNO, BYYEARDAY, BYMONTHDAY, ordinal and plain BYDAY, BYHOUR, BYMINUTE, BYSECOND and BYSETPOS. The library rejects unsupported parts, leap seconds and searches spanning more than 220,000 days. Use dates within years 0001–9999 and a DTSTART consistent with the pattern.

`parse` rejects simultaneous COUNT and UNTIL. `parse_compat` targets Rust rrule 0.14 and accepts both limits, spaces and a trailing semicolon. It follows that implementation's frequency-specific position bounds, leading partial weeks and intersection of plain and ordinal weekday filters. Use `parse` for normal library use.

DATE UNTIL is inclusive. For a DATE-TIME limit, resolve `rule.until` in the series zone, clear it on a copy, and bound the query by the resulting civil time. Manage RDATE, EXDATE, overrides and durations outside this package.

Run `blood check`, `blood test --engine vm` and `blood test --engine native --skip-tag tape` from this directory with Blood and Clang installed.
