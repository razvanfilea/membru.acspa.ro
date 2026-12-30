mod color;
pub mod date_formats;
pub mod dates;

pub use color::*;

pub use dates::{local_date, local_time};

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
    use super::initials;

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Popescu Ion Andrei"), "PI");
        assert_eq!(initials("ștefan  țîrlea"), "ȘȚ");
        assert_eq!(initials("(Ana)"), "A");
        assert_eq!(initials(" - "), "");
    }
}
