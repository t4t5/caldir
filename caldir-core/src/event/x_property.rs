use icalendar::{Property, ValueType};

#[derive(Debug, Clone, Eq)]
pub struct XProperty {
    pub name: String,
    pub value: String,
    pub params: Vec<(String, String)>,
}

// Exclude attributes from the x-properties when comparing them
// (for backwards-compatibility reasons)
impl PartialEq for XProperty {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.value == other.value
    }
}

impl XProperty {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        XProperty {
            name: name.into(),
            value: value.into(),
            params: Vec::new(),
        }
    }
}

// icalendar escapes line breaks only in TEXT values; elsewhere a raw one would split the content line.
fn escape_line_breaks(s: &str) -> String {
    s.replace("\r\n", "\\n").replace(['\r', '\n'], "\\n")
}

fn escaped_value(prop: &Property) -> String {
    if prop.value_type() == Some(ValueType::Text) {
        prop.value().to_string()
    } else {
        escape_line_breaks(prop.value())
    }
}

impl From<&XProperty> for Property {
    fn from(value: &XProperty) -> Self {
        let build = |val: &str| {
            let mut prop = Property::new(&value.name, val);
            for (k, v) in &value.params {
                prop.add_parameter(k, &escape_line_breaks(v));
            }
            prop.done()
        };
        let prop = build(&value.value);
        if prop.value_type() == Some(ValueType::Text) {
            prop
        } else {
            build(&escape_line_breaks(&value.value))
        }
    }
}

impl From<&Property> for XProperty {
    fn from(value: &Property) -> Self {
        XProperty {
            name: value.key().to_string(),
            value: escaped_value(value),
            params: value
                .params()
                .values()
                .map(|p| (p.key().to_string(), escape_line_breaks(p.value())))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_and_value() {
        let prop = Property::new("X-HOOLI-EVENT-ID", "abc123").done();

        let x = XProperty::from(&prop);

        assert_eq!(x.name, "X-HOOLI-EVENT-ID");
        assert_eq!(x.value, "abc123");
        assert!(x.params.is_empty());
    }

    #[test]
    fn parses_params() {
        let mut prop = Property::new("X-ALT-DESC", "<html>...</html>");
        prop.add_parameter("FMTTYPE", "text/html");

        let x = XProperty::from(&prop.done());

        assert_eq!(
            x.params,
            vec![("FMTTYPE".to_string(), "text/html".to_string())]
        );
    }

    #[test]
    fn writes_name_and_value() {
        let x = XProperty::new("X-HOOLI-EVENT-ID", "abc123");

        let prop = Property::from(&x);

        assert_eq!(prop.key(), "X-HOOLI-EVENT-ID");
        assert_eq!(prop.value(), "abc123");
        assert!(prop.params().is_empty());
    }

    #[test]
    fn writes_params() {
        let x = XProperty {
            name: "X-ALT-DESC".to_string(),
            value: "<html>...</html>".to_string(),
            params: vec![("FMTTYPE".to_string(), "text/html".to_string())],
        };

        let prop = Property::from(&x);

        assert_eq!(
            prop.params().get("FMTTYPE").map(|p| p.value()),
            Some("text/html")
        );
    }

    #[test]
    fn escapes_raw_line_breaks() {
        let x = XProperty {
            name: "X-NOTE".to_string(),
            value: "a\nb\r\nc\rd".to_string(),
            params: vec![("X-ADDRESS".to_string(), "1 Main St\nTown".to_string())],
        };

        let prop = Property::from(&x);

        assert_eq!(prop.value(), "a\\nb\\nc\\nd");
        assert_eq!(
            prop.params().get("X-ADDRESS").map(|p| p.value()),
            Some("1 Main St\\nTown")
        );
        assert_eq!(
            XProperty::from(&Property::new("X-NOTE", "a\nb")).value,
            "a\\nb"
        );
    }

    #[test]
    fn leaves_text_values_to_icalendar() {
        let x = XProperty {
            name: "X-NOTE".to_string(),
            value: "a\nb".to_string(),
            params: vec![("VALUE".to_string(), "TEXT".to_string())],
        };

        let line: String = Property::from(&x).try_into().unwrap();

        assert_eq!(line, "X-NOTE;VALUE=TEXT:a\\nb\r\n");
    }

    #[test]
    fn eq_ignores_param_drift() {
        let bare = XProperty::new("X-APPLE-STRUCTURED-LOCATION", "geo:51.47,-0.45");
        let with_params = XProperty {
            name: "X-APPLE-STRUCTURED-LOCATION".to_string(),
            value: "geo:51.47,-0.45".to_string(),
            params: vec![
                ("VALUE".to_string(), "URI".to_string()),
                ("X-TITLE".to_string(), "London Heathrow".to_string()),
            ],
        };

        assert_eq!(bare, with_params);
    }

    #[test]
    fn eq_distinguishes_value_changes() {
        let a = XProperty::new("X-APPLE-STRUCTURED-LOCATION", "geo:51.47,-0.45");
        let b = XProperty::new("X-APPLE-STRUCTURED-LOCATION", "geo:1.0,2.0");

        assert_ne!(a, b);
    }
}
