# rrule 0.1.0

A dependency-free civil-day recurrence query for Blood 0.0.24, licensed under MIT. Add the extracted directory to your workspace members and add `Dep { name: "rrule", caps: [] }` to the consuming package.

```blood
let first = std.time.parse_date("2026-01-05")?
let next = std.time.parse_date("2026-01-12")?
let rule = rrule.parse("FREQ=WEEKLY;COUNT=2")?
let found = rrule.any_day(rule, first, next, { date => date == next })?
```

Pass the property value without the `RRULE:` prefix. `any_day` visits matching dates from the start through the last date inclusive, stopping when the predicate succeeds. COUNT counts selected dates before the predicate, so exclusions can be handled inside it. Invalid month days are skipped. `dates(rule, start, first, last)` returns the matching dates in an inclusive range. Matches before `first` still count toward COUNT. Use a start consistent with the recurrence pattern. A search covering more than 220,000 days between endpoints fails.

Supported frequencies are DAILY, WEEKLY, MONTHLY and YEARLY. Filters include INTERVAL up to 1,000, COUNT, inclusive DATE UNTIL, WKST, BYMONTH, signed BYMONTHDAY and BYDAY. Ordinals from ±1 through ±5 require MONTHLY or YEARLY with BYMONTH. Unsupported parts such as BYSETPOS and sub-day filters return `rrule.Invalid`.

The package does not infer a clock or timezone. For a DATE-TIME UNTIL, `parse` retains the value in `rule.until`. Resolve the cutoff using the event's clock and zone, clear `rule.until` on a copy, and enforce the inclusive instant in the predicate. Calling `any_day` with an unresolved DATE-TIME fails. Manage RDATE, EXDATE, overrides, and event durations outside this package.

Run `blood check`, `blood test --engine vm` and `blood test --engine native --skip-tag tape` from this directory with Blood and Clang installed.
