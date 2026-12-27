use caldir_core::Event;
use std::io::{self, Read};

fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).unwrap();
    match std::env::args().nth(1).as_deref() {
        Some(mode @ ("read" | "window")) => {
            let events = Event::from_ics_str(&text).unwrap();
            let events: Vec<_> = events.into_iter().collect::<Result<_, _>>().unwrap();
            let from = chrono::DateTime::from_timestamp(1768003200, 0).unwrap();
            let to = chrono::DateTime::from_timestamp(1768089600, 0).unwrap();
            let count = events
                .iter()
                .filter(|e| mode == "read" || e.has_occurrence_in_range(from, to))
                .count();
            println!("{count}");
        }
        Some("files") => {
            let mut count = 0;
            for file in text.split('\0') {
                for event in Event::from_ics_str(file).unwrap() {
                    event.unwrap();
                    count += 1;
                }
            }
            println!("{count}");
        }
        Some("structure") => {
            let source = icalendar::parser::unfold(&text);
            match icalendar::parser::read_calendar(&source) {
                Ok(calendar) => println!("{calendar:?}"),
                Err(_) => println!("REJECTED"),
            }
        }
        _ => panic!("expected read or structure"),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngSeed, TestError, TestRunner};
    use serde_json::Value;

    #[test]
    #[ignore = "requires the generated recurrence oracle"]
    fn shrink_missing_tombstone() {
        let path = std::env::var_os("CALDIR_BLOOD_ROWS").unwrap();
        let rows: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let mut runner = TestRunner::new(Config {
            cases: 128,
            rng_seed: RngSeed::Fixed(1),
            failure_persistence: None,
            ..Default::default()
        });
        let probes = std::cell::Cell::new(0);
        let result = runner.run(&(0..2usize, 0..8usize, 0..10usize), |(past, master, exception)| {
            probes.set(probes.get() + 1);
            let row = &rows[(past * 8 + master) * 10 + exception];
            let expected = &row["expected"]["incoming"];
            let mut actual = expected.clone();
            actual.as_array_mut().unwrap().retain(|change| {
                change["action"] != "create" ||
                    row["input"]["remote"][change["remote"].as_u64().unwrap() as usize]["cancelled"] != true
            });
            prop_assert_eq!(&actual, expected);
            Ok(())
        });
        let Err(TestError::Fail(reason, reduced)) = result else {
            panic!("expected a reduced cancellation counterexample");
        };
        println!("{} probes, reduced to {reduced:?}: {reason}", probes.get());
        assert_eq!(reduced, (0, 0, 0));
    }
}
