mod color;
pub mod date_formats;
pub mod dates;

pub use color::*;

pub use dates::{local_date, local_time};

/// An optional field of a form, `None` when nothing was written
pub fn non_empty(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The first letters of the first two words of a name, e.g. for an avatar
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{initials, non_empty};

    #[test]
    fn empty_fields_are_none() {
        assert_eq!(non_empty(Some(" Ion ")).as_deref(), Some("Ion"));
        assert_eq!(non_empty(Some("  ")), None);
        assert_eq!(non_empty(None), None);
    }

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Popescu Ion Andrei"), "PI");
        assert_eq!(initials("ștefan  țîrlea"), "ȘȚ");
        assert_eq!(initials("(Ana)"), "A");
        assert_eq!(initials(" - "), "");
    }
}
