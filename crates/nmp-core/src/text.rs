//! Sentences with named places, as the language files of the client and of the control room
//! write them: `"connected as {name}"`. A name rather than a position: each language puts it
//! where its grammar wants it.

use std::fmt::{Display, Write};

/// `template` with each `{name}` replaced by its value. An unknown name stays as it is
/// written: a mistake in a language file is seen, and stops nothing.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('}') else { break };
        match values.iter().find(|(name, _)| *name == &rest[1..end]) {
            Some((_, value)) => {
                // Writing to a String cannot fail.
                let _ = write!(out, "{value}");
            }
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Names of the places of `template`, sorted, each once.
pub fn places(template: &str) -> Vec<&str> {
    let mut names: Vec<&str> = template
        .split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_filled_by_name_in_any_order() {
        let values: &[(&str, &dyn Display)] = &[("name", &"Ann {x}"), ("n", &2)];
        assert_eq!(fill("{n} for {name}, {n}", values), "2 for Ann {x}, 2");
        assert_eq!(fill("é {other} {", values), "é {other} {");
        assert_eq!(fill("", values), "");
        assert_eq!(places("{n} for {name}, {n}"), ["n", "name"]);
    }
}
