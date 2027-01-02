use crate::utils::dates::YearMonth;
use time::{Date, OffsetDateTime};

#[derive(Debug, Clone)]
pub struct PaymentBreak {
    pub id: i64,
    pub start_date: Date,
    pub end_date: Date,
    pub reason: Option<String>,
    pub created_at: OffsetDateTime,
    pub created_by: i64,
    pub created_by_name: String,
}

#[cfg(test)]
impl PaymentBreak {
    pub fn make_break(start_date: Date, end_date: Date) -> Self {
        Self {
            id: 1,
            start_date,
            end_date,
            reason: None,
            created_at: OffsetDateTime::UNIX_EPOCH,
            created_by: 1,
            created_by_name: "Admin".to_string(),
        }
    }
}

impl PaymentBreak {
    pub fn length_in_months(&self) -> i32 {
        (self.end_date.year() - self.start_date.year()) * 12
            + (self.end_date.month() as u8 as i32 - self.start_date.month() as u8 as i32)
            + 1
    }
}

#[derive(Debug, Clone)]
pub struct PaymentWithAllocations {
    pub id: i64,
    pub amount: i64,
    pub payment_date: Date,
    pub notes: Option<String>,
    pub allocations: Vec<YearMonth>,
    pub created_at: OffsetDateTime,
    pub created_by_name: String,
}

/// Formats an amount in cents as RON, without decimals when they are zero
pub fn format_amount(cents: i64) -> String {
    if cents % 100 == 0 {
        (cents / 100).to_string()
    } else {
        format!("{:.02}", cents as f64 / 100.0)
    }
}

impl PaymentWithAllocations {
    pub fn display_amount(&self) -> String {
        format_amount(self.amount)
    }

    /// The part of the payment that is for a single month
    pub fn amount_per_month(&self) -> i64 {
        self.amount / self.allocations.len().max(1) as i64
    }
}

#[cfg(test)]
impl PaymentWithAllocations {
    pub fn make_payment(allocations: Vec<YearMonth>) -> Self {
        Self {
            id: 1,
            amount: 5000,
            payment_date: Date::MIN,
            notes: None,
            allocations,
            created_at: OffsetDateTime::UNIX_EPOCH,
            created_by_name: "Admin".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn length_in_months() {
        let cases = [
            (date!(2024 - 01 - 01), date!(2024 - 01 - 31), 1),
            (date!(2024 - 01 - 15), date!(2024 - 02 - 10), 2),
            (date!(2024 - 01 - 01), date!(2024 - 12 - 31), 12),
            (date!(2023 - 11 - 01), date!(2024 - 02 - 28), 4),
            (date!(2022 - 06 - 01), date!(2024 - 06 - 30), 25),
        ];
        for (start, end, expected) in cases {
            let pb = PaymentBreak::make_break(start, end);
            assert_eq!(pb.length_in_months(), expected, "from {start} to {end}");
        }
    }

    #[test]
    fn display_amount() {
        let make_payment = |amount| PaymentWithAllocations {
            amount,
            ..PaymentWithAllocations::make_payment(vec![])
        };

        assert_eq!(make_payment(10000).display_amount(), "100");
        assert_eq!(make_payment(5000).display_amount(), "50");
        assert_eq!(make_payment(100).display_amount(), "1");
        assert_eq!(make_payment(1050).display_amount(), "10.50");
        assert_eq!(make_payment(9999).display_amount(), "99.99");
        assert_eq!(make_payment(1).display_amount(), "0.01");
    }
}
