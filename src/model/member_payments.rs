use crate::model::payment::{PaymentBreak, PaymentWithAllocations};
use crate::model::user::UserDetails;
use crate::utils::dates::{YearMonth, YearMonthIter};
use itertools::Itertools;
use sqlx::{SqliteConnection, query};
use std::collections::HashMap;
use time::{Date, Month};

/// The payments and the breaks of a member, the newest first
#[derive(Debug, Default)]
pub struct MemberPayments {
    pub payments: Vec<PaymentWithAllocations>,
    pub breaks: Vec<PaymentBreak>,
}

#[derive(Debug, Clone, Copy)]
pub enum MonthStatus<'a> {
    Paid(&'a PaymentWithAllocations),
    Break(&'a PaymentBreak),
    Unpaid,
    NotJoined,
    Future,
}

impl MemberPayments {
    pub async fn fetch(conn: &mut SqliteConnection, user_id: i64) -> sqlx::Result<Self> {
        let mut found = Self::fetch_by_user(conn, Some(user_id)).await?;
        Ok(found.remove(&user_id).unwrap_or_default())
    }

    /// By the id of the member, without the ones that have no payments and no breaks
    pub async fn fetch_all(conn: &mut SqliteConnection) -> sqlx::Result<HashMap<i64, Self>> {
        Self::fetch_by_user(conn, None).await
    }

    async fn fetch_by_user(
        conn: &mut SqliteConnection,
        user_id: Option<i64>,
    ) -> sqlx::Result<HashMap<i64, Self>> {
        let mut allocations = query!(
            "select a.payment_id, a.year as 'year: i32', a.month as 'month: u8'
             from payment_allocations a join payments p on p.id = a.payment_id
             where $1 is null or p.user_id = $1
             order by a.year desc, a.month desc",
            user_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .filter_map(|a| {
            let month = Month::try_from(a.month).ok()?;
            Some((a.payment_id, YearMonth::new(a.year, month)))
        })
        .into_group_map();

        let payments = query!(
            "select p.id, p.user_id, p.amount, p.payment_date, p.notes, p.created_at, u.name as created_by_name
             from payments p join users u on u.id = p.created_by
             where $1 is null or p.user_id = $1 order by p.payment_date desc",
            user_id
        )
        .fetch_all(&mut *conn)
        .await?;

        let breaks = query!(
            "select b.id, b.user_id, b.start_date, b.end_date, b.reason, b.created_at, b.created_by, u.name as created_by_name
             from payment_breaks b join users u on u.id = b.created_by
             where $1 is null or b.user_id = $1 order by b.start_date desc",
            user_id
        )
        .fetch_all(conn)
        .await?;

        let mut found: HashMap<i64, Self> = HashMap::new();
        for p in payments {
            let payment = PaymentWithAllocations {
                allocations: allocations.remove(&p.id).unwrap_or_default(),
                id: p.id,
                amount: p.amount,
                payment_date: p.payment_date,
                notes: p.notes.filter(|notes| !notes.is_empty()),
                created_at: p.created_at,
                created_by_name: p.created_by_name,
            };
            found.entry(p.user_id).or_default().payments.push(payment);
        }
        for b in breaks {
            let pause = PaymentBreak {
                id: b.id,
                start_date: b.start_date,
                end_date: b.end_date,
                reason: b.reason,
                created_at: b.created_at,
                created_by: b.created_by,
                created_by_name: b.created_by_name,
            };
            found.entry(b.user_id).or_default().breaks.push(pause);
        }
        Ok(found)
    }

    /// Whether the member owes a month. Everything that shows or checks the fees uses this.
    pub fn status(&self, member: &UserDetails, month: YearMonth, today: Date) -> MonthStatus<'_> {
        if month < YearMonth::from(member.member_since) {
            MonthStatus::NotJoined
        } else if let Some(payment) = self.payment_for(month) {
            MonthStatus::Paid(payment)
        } else if let Some(pause) = self.break_in(month) {
            MonthStatus::Break(pause)
        } else if month > YearMonth::from(today) {
            MonthStatus::Future
        } else {
            MonthStatus::Unpaid
        }
    }

    pub fn year_status(
        &self,
        member: &UserDetails,
        year: i32,
        today: Date,
    ) -> impl Iterator<Item = (Month, MonthStatus<'_>)> {
        YearMonthIter::for_year(year).map(move |ym| (ym.month, self.status(member, ym, today)))
    }

    /// The part of the payments that is for the months of `year`, in cents
    pub fn total_for_year(&self, year: i32) -> i64 {
        self.payments
            .iter()
            .filter(|payment| !payment.allocations.is_empty())
            .map(|payment| {
                let months = payment.allocations.iter().filter(|m| m.year == year);
                payment.amount * months.count() as i64 / payment.allocations.len() as i64
            })
            .sum()
    }

    pub fn payment_for(&self, month: YearMonth) -> Option<&PaymentWithAllocations> {
        self.payments
            .iter()
            .find(|payment| payment.allocations.contains(&month))
    }

    pub fn break_in(&self, month: YearMonth) -> Option<&PaymentBreak> {
        let first = month.to_date();
        self.breaks
            .iter()
            .find(|b| (b.start_date..=b.end_date).contains(&first))
    }

    pub fn overlaps_existing_break(&self, start: Date, end: Date) -> bool {
        self.breaks
            .iter()
            .any(|b| start <= b.end_date && b.start_date <= end)
    }

    pub fn overlaps_existing_payment(&self, start: Date, end: Date) -> bool {
        self.payments
            .iter()
            .flat_map(|payment| &payment.allocations)
            .any(|month| (start..=end).contains(&month.to_date()))
    }
}

#[cfg(test)]
impl MemberPayments {
    /// With a single payment for all the months
    pub fn new(months: Vec<YearMonth>, breaks: Vec<PaymentBreak>) -> Self {
        Self {
            payments: vec![PaymentWithAllocations::make_payment(months)],
            breaks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn each_month_has_a_status() {
        let member = UserDetails {
            member_since: date!(2020 - 03 - 15),
            ..Default::default()
        };
        let months = [Month::April, Month::June, Month::November];
        let payments = MemberPayments::new(
            months.map(|month| YearMonth::new(2020, month)).to_vec(),
            // The payment wins in June
            vec![PaymentBreak::make_break(
                date!(2020 - 06 - 01),
                date!(2020 - 07 - 01),
            )],
        );
        let status = |year| -> String {
            let today = date!(2020 - 09 - 10);
            let months = payments.year_status(&member, year, today);
            months
                .map(|(_, status)| match status {
                    MonthStatus::NotJoined => '-',
                    MonthStatus::Paid(_) => 'P',
                    MonthStatus::Break(_) => 'B',
                    MonthStatus::Unpaid => 'U',
                    MonthStatus::Future => '.',
                })
                .collect()
        };

        assert_eq!(status(2019), "------------");
        assert_eq!(status(2020), "--UPUPBUU.P.");
        assert_eq!(status(2021), "............");
    }

    #[test]
    fn a_payment_is_split_between_the_years_of_its_months() {
        let months = vec![
            YearMonth::new(2023, Month::December),
            YearMonth::new(2024, Month::January),
            YearMonth::new(2024, Month::February),
            YearMonth::new(2024, Month::March),
        ];
        let payments = MemberPayments::new(months, vec![]);

        assert_eq!(payments.total_for_year(2022), 0);
        assert_eq!(payments.total_for_year(2023), 1250);
        assert_eq!(payments.total_for_year(2024), 3750);
    }

    #[test]
    fn payment_for_returns_it_when_allocation_exists() {
        let ctx = MemberPayments::new(vec![YearMonth::new(2020, Month::March)], vec![]);

        assert!(
            ctx.payment_for(YearMonth::new(2020, Month::March))
                .is_some()
        );
        assert!(
            ctx.payment_for(YearMonth::new(2020, Month::April))
                .is_none()
        );
    }

    #[test]
    fn break_in_returns_true_when_within_break_range() {
        let ctx = MemberPayments::new(
            vec![],
            vec![PaymentBreak::make_break(
                date!(2020 - 03 - 01),
                date!(2020 - 05 - 01),
            )],
        );

        assert!(ctx.break_in(YearMonth::new(2020, Month::March)).is_some());
        assert!(ctx.break_in(YearMonth::new(2020, Month::April)).is_some());
        assert!(ctx.break_in(YearMonth::new(2020, Month::May)).is_some());
        assert!(
            ctx.break_in(YearMonth::new(2020, Month::February))
                .is_none()
        );
        assert!(ctx.break_in(YearMonth::new(2020, Month::June)).is_none());
    }

    #[test]
    fn overlaps_existing_break_detects_overlap() {
        let ctx = MemberPayments::new(
            vec![],
            vec![PaymentBreak::make_break(
                date!(2020 - 03 - 01),
                date!(2020 - 05 - 01),
            )],
        );

        // Fully overlapping
        assert!(ctx.overlaps_existing_break(date!(2020 - 03 - 01), date!(2020 - 05 - 01)));
        // Partial overlap at start
        assert!(ctx.overlaps_existing_break(date!(2020 - 02 - 01), date!(2020 - 03 - 01)));
        // Partial overlap at end
        assert!(ctx.overlaps_existing_break(date!(2020 - 05 - 01), date!(2020 - 06 - 01)));
        // Contained within
        assert!(ctx.overlaps_existing_break(date!(2020 - 04 - 01), date!(2020 - 04 - 01)));
        // No overlap before
        assert!(!ctx.overlaps_existing_break(date!(2020 - 01 - 01), date!(2020 - 02 - 01)));
        // No overlap after
        assert!(!ctx.overlaps_existing_break(date!(2020 - 06 - 01), date!(2020 - 07 - 01)));
    }

    #[test]
    fn overlaps_existing_payment_detects_overlap() {
        let ctx = MemberPayments::new(
            vec![
                YearMonth::new(2020, Month::March),
                YearMonth::new(2020, Month::April),
            ],
            vec![],
        );

        // Range includes March
        assert!(ctx.overlaps_existing_payment(date!(2020 - 02 - 01), date!(2020 - 03 - 01)));
        // Range includes April
        assert!(ctx.overlaps_existing_payment(date!(2020 - 04 - 01), date!(2020 - 05 - 01)));
        // Range includes both
        assert!(ctx.overlaps_existing_payment(date!(2020 - 03 - 01), date!(2020 - 04 - 01)));
        // No overlap
        assert!(!ctx.overlaps_existing_payment(date!(2020 - 01 - 01), date!(2020 - 02 - 01)));
        assert!(!ctx.overlaps_existing_payment(date!(2020 - 05 - 01), date!(2020 - 06 - 01)));
    }

    #[test]
    fn break_in_year_boundary_and_leap_year() {
        let ctx = MemberPayments::new(
            vec![],
            vec![PaymentBreak::make_break(
                date!(2023 - 12 - 01),
                date!(2024 - 02 - 01),
            )],
        );

        // In break: Dec 2023, Jan 2024, Feb 2024 (leap year)
        assert!(
            ctx.break_in(YearMonth::new(2023, Month::December))
                .is_some()
        );
        assert!(ctx.break_in(YearMonth::new(2024, Month::January)).is_some());
        assert!(
            ctx.break_in(YearMonth::new(2024, Month::February))
                .is_some()
        );
        // Not in break
        assert!(
            ctx.break_in(YearMonth::new(2023, Month::November))
                .is_none()
        );
        assert!(ctx.break_in(YearMonth::new(2024, Month::March)).is_none());
    }

    #[test]
    fn overlaps_existing_break_year_boundary_and_leap_year() {
        let ctx = MemberPayments::new(
            vec![],
            vec![PaymentBreak::make_break(
                date!(2023 - 12 - 01),
                date!(2024 - 02 - 01),
            )],
        );

        // Overlaps: crossing year boundary
        assert!(ctx.overlaps_existing_break(date!(2023 - 11 - 15), date!(2024 - 01 - 15)));
        // Overlaps: includes Feb 29 2024 (leap day)
        assert!(ctx.overlaps_existing_break(date!(2024 - 02 - 01), date!(2024 - 02 - 29)));
        // No overlap: before
        assert!(!ctx.overlaps_existing_break(date!(2023 - 10 - 01), date!(2023 - 11 - 30)));
        // No overlap: after
        assert!(!ctx.overlaps_existing_break(date!(2024 - 03 - 01), date!(2024 - 04 - 30)));
    }

    #[test]
    fn overlaps_existing_payment_year_boundary_and_leap_year() {
        let ctx = MemberPayments::new(
            vec![
                YearMonth::new(2023, Month::December),
                YearMonth::new(2024, Month::January),
                YearMonth::new(2024, Month::February),
            ],
            vec![],
        );

        // Overlaps: crossing year boundary
        assert!(ctx.overlaps_existing_payment(date!(2023 - 12 - 15), date!(2024 - 01 - 15)));
        // Overlaps: includes Feb 29 2024 (leap day)
        assert!(ctx.overlaps_existing_payment(date!(2024 - 02 - 01), date!(2024 - 02 - 29)));
        // No overlap: before
        assert!(!ctx.overlaps_existing_payment(date!(2023 - 10 - 01), date!(2023 - 11 - 30)));
        // No overlap: after
        assert!(!ctx.overlaps_existing_payment(date!(2024 - 03 - 01), date!(2024 - 04 - 30)));
    }
}
