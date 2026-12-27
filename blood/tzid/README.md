# tzid 0.1.0

A dependency-free Blood 0.0.24 library for normalizing calendar timezone identifiers. Licensed under MIT. Add the directory to your workspace and use `Dep { name: "tzid", caps: [] }`.

```blood
let zone = tzid.normalize("Eastern Standard Time")
let registry = tzid.normalize("/mozilla.org/20070129_1/Europe/Berlin")
let seconds = tzid.fixed_seconds("GMT+0530")
let windows = tzid.to_windows("America/New_York")
```

`normalize` restores IANA spelling case-insensitively, maps Windows names and display labels, tries registry path suffixes and converts whole-hour UTC/GMT offsets to the inverted Etc/GMT convention. Other labels pass through. Check `iana_name` before using a result as a timezone database key. For an unmatched fixed offset, subtract the east-positive seconds from the civil time to get UTC. Never use an unvalidated label as a filesystem path.

`from_windows` and `to_windows` perform exact table lookups. Name data comes from IANA tzdb 2026e and the CLDR mappings in Caldir's windows_zones.rs. The package contains names only. Applications resolve offsets and transitions using their own timezone database.

Run `blood check`, `blood test --engine vm` and `blood test --engine native` from the package directory.
