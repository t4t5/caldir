"""Embed a public-domain TZif snapshot for the CLI in its temporary build tree."""
from collections import defaultdict
from pathlib import Path
import re
import sys

root = next((p for p in map(Path, ["/etc/zoneinfo", "/usr/share/zoneinfo"]) if p.is_dir()), None)
if not root:
    sys.exit("Install IANA zoneinfo on the build host")
names = Path(__file__).with_name("tzid").joinpath("names.blood").read_text()
groups = defaultdict(dict)
data = bytearray()
offsets = {}
for name in re.findall(r'=> \.Some\("([^"]+)"\)', names.split("pub fn from_windows")[0]):
    path = root / name
    if not path.is_file():
        continue
    blob = path.read_bytes()
    if not blob.startswith(b"TZif") or len(blob) > 1048576:
        sys.exit(f"Bad TZif data for {name}")
    if blob not in offsets:
        offsets[blob] = (len(data) * 2, (len(data) + len(blob)) * 2)
        data.extend(blob)
    groups[ord(name[0])][name] = offsets[blob]
print("namespace caldir\n")
print(f'const TZDATA: str = "{data.hex()}"\n')
print("""fn bundled_zone(name: str) -> time.TimeZone fails { InvalidIcs } {
    if name == "" { fail InvalidIcs { message: "Empty zone" } }
    let text = match name.byte(0) {""")
for code in sorted(groups):
    print(f"        {code} => zone_{code}(name),")
print("""        _ => ""
    }
    if text == "" { fail InvalidIcs { message: "Cannot load TZID $name" } }
    let raw = std.enc.hex_decode_vec(text) catch {
        std.Malformed => fail InvalidIcs { message: "Invalid zone data" }
    }
    time.TimeZone.parse(raw.view_of()) catch {
        time.TzError { .. } => fail InvalidIcs { message: "Invalid bundled TZID $name" }
    }
}""")
for code, entries in sorted(groups.items()):
    print(f"\nfn zone_{code}(name: str) -> str {{\n    match name {{")
    for name, (start, end) in entries.items():
        print(f'        "{name}" => TZDATA[{start}..{end}].clone(),')
    print('        _ => ""\n    }\n}')
print("""
test "embedded TZif fallback resolves daylight saving transitions" {
    let zone = bundled_zone("America/New_York")?
    assert zone.offset_at(1767225600).offset_secs == -18000
    assert zone.offset_at(1782864000).offset_secs == -14400
}""")
all_names = " ".join(name for entries in groups.values() for name in entries)
print('test "embedded TZif fallback parses every included zone" {')
print(f'    for name in std.text.split("{all_names}", " ") {{')
print('        let _ = bundled_zone(name)?')
print('    }')
print('}')
print(f"Zone fallback: {sum(map(len, groups.values()))} names, {len(data)} bytes", file=sys.stderr)
