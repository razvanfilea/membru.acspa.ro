use crate::model::global_vars::GlobalVars;
use crate::model::user::{User, UserDetails};
use crate::utils::dates::{YearMonth, YearMonthIter};
use crate::utils::{date_formats, local_date};
use itertools::Itertools;
use sqlx::{SqliteExecutor, SqlitePool, query, query_as};
use std::collections::HashSet;
use time::{Date, Month};

pub struct DebtorItem {
    pub member: UserDetails,
    pub unpaid_months: Vec<&'static str>,
}

struct UserBreak {
    start_date: Date,
    end_date: Date,
}

impl UserBreak {
    fn contains(&self, date: Date) -> bool {
        (self.start_date..=self.end_date).contains(&date)
    }
}

/// Calculates unpaid months for a single member within a year.
fn calculate_unpaid_months(
    member: &UserDetails,
    year_months: impl Iterator<Item = YearMonth>,
    current_month_start: Date,
    is_month_paid: impl Fn(Month) -> bool,
    member_breaks: &[UserBreak],
) -> Vec<&'static str> {
    let join_month_start = match member.member_since.replace_day(1) {
        Ok(date) => date,
        Err(_) => return vec![],
    };

    year_months
        .filter(|year_month| {
            let date = year_month.to_date();

            // Skip months outside valid range
            if !(join_month_start..=current_month_start).contains(&date) {
                return false;
            }

            // Skip paid months
            if is_month_paid(date.month()) {
                return false;
            }

            // Skip months covered by breaks
            if member_breaks.iter().any(|b| b.contains(date)) {
                return false;
            }

            true
        })
        .map(|ym| date_formats::month_as_str(&ym.month))
        .collect()
}

pub async fn compute_debtors(
    pool: &SqlitePool,
    selected_year: i32,
) -> sqlx::Result<Vec<DebtorItem>> {
    let mut conn = pool.acquire().await?;
    let current_date = local_date();
    let users = query_as!(
        UserDetails,
        "select * from user_details_with_role where is_active = true order by name"
    )
    .fetch_all(conn.as_mut())
    .await?
    .into_iter()
    .filter(UserDetails::pays_monthly_fee);

    #[derive(PartialEq, Eq, Hash)]
    struct PaidMonth {
        user_id: i64,
        month: u8,
    }
    let paid_months: HashSet<_> = query_as!(
        PaidMonth,
        r#"select p.user_id, pa.month as "month!: u8"
           from payment_allocations pa
           join payments p on p.id = pa.payment_id
           where pa.year = $1"#,
        selected_year
    )
    .fetch_all(conn.as_mut())
    .await?
    .into_iter()
    .collect();

    let year_start = Date::from_calendar_date(selected_year, Month::January, 1).unwrap();
    let year_end = Date::from_calendar_date(selected_year, Month::December, 31).unwrap();

    let breaks_lookup = query!(
        "select user_id, start_date, end_date from payment_breaks where start_date <= $2 and end_date >= $1",
        year_start, year_end
    )
    .fetch_all(conn.as_mut())
    .await?
    .into_iter()
    .map(|br| (br.user_id, UserBreak { start_date: br.start_date, end_date: br.end_date }))
    .into_group_map();

    let current_month_start = YearMonth::from(current_date).to_date();
    let year_months = YearMonthIter::for_year(selected_year);

    let debtors = users
        .filter_map(|member| {
            let member_breaks = breaks_lookup
                .get(&member.id)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);

            let unpaid_months = calculate_unpaid_months(
                &member,
                year_months.clone(),
                current_month_start,
                |month| {
                    paid_months.contains(&PaidMonth {
                        user_id: member.id,
                        month: month as u8,
                    })
                },
                member_breaks,
            );

            if unpaid_months.is_empty() {
                None
            } else {
                Some(DebtorItem {
                    member,
                    unpaid_months,
                })
            }
        })
        .sorted_by(|a, b| b.unpaid_months.len().cmp(&a.unpaid_months.len()))
        .collect();

    Ok(debtors)
}

/// Checks if a user has a valid payment allocation or break for a specific year/month.
async fn is_month_covered(
    executor: impl SqliteExecutor<'_>,
    user_id: i64,
    year_month: YearMonth,
) -> sqlx::Result<bool> {
    // We construct the 1st of the month to check against break ranges
    let first_of_month = year_month.to_date();

    let month = year_month.month as u8;
    let count = sqlx::query_scalar!(
        r#"
        select count(*) from (
            -- check for payment allocation
            select 1 from payment_allocations pa
            join payments p on pa.payment_id = p.id
            where p.user_id = $1 and pa.year = $2 and pa.month = $3

            union

            -- check for payment break
            -- breaks store start/end as dates (1st of month).
            -- a break covers this month if the 1st of the month is within the range.
            select 1 from payment_breaks pb
            where pb.user_id = $1 and pb.start_date <= $4 and pb.end_date >= $4
        )
        "#,
        user_id,
        year_month.year,
        month,
        first_of_month
    )
    .fetch_one(executor)
    .await?;

    Ok(count > 0)
}

pub async fn check_user_has_paid(pool: &SqlitePool, user: &User) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let details = UserDetails::fetch(tx.as_mut(), user.id).await?;
    if !details.pays_monthly_fee() {
        return Ok(true);
    }
    let global_vars = GlobalVars::fetch(tx.as_mut()).await?;
    if !global_vars.check_payments {
        return Ok(true);
    }

    let join_ym = YearMonth::from(details.member_since);
    let current_ym = YearMonth::from(local_date());
    let start_ym = current_ym.prev().prev();

    // Check current month + previous 2 months
    for ym in YearMonthIter::new(start_ym, current_ym) {
        if ym < join_ym || is_month_covered(tx.as_mut(), user.id, ym).await? {
            return Ok(true);
        }
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{SqlitePool, query};
    use time::macros::date;

    // Unit tests for helper functions

    #[test]
    fn user_break_contains_checks_date_range() {
        let brk = UserBreak {
            start_date: date!(2020 - 03 - 01),
            end_date: date!(2020 - 05 - 01),
        };

        assert!(brk.contains(date!(2020 - 03 - 01))); // start
        assert!(brk.contains(date!(2020 - 04 - 01))); // middle
        assert!(brk.contains(date!(2020 - 05 - 01))); // end
        assert!(!brk.contains(date!(2020 - 02 - 01))); // before
        assert!(!brk.contains(date!(2020 - 06 - 01))); // after
    }

    #[test]
    fn calculate_unpaid_months_filters_correctly() {
        let member = UserDetails {
            id: 1,
            member_since: date!(2020 - 03 - 15), // Joined in March
            ..Default::default()
        };

        let year_months = YearMonthIter::for_year(2020);
        let current_month = date!(2020 - 08 - 01); // August is "current"

        // Paid for April and June
        let is_paid = |month: Month| month == Month::April || month == Month::June;

        // Break in July
        let breaks = vec![UserBreak {
            start_date: date!(2020 - 07 - 01),
            end_date: date!(2020 - 07 - 01),
        }];

        let unpaid = calculate_unpaid_months(&member, year_months, current_month, is_paid, &breaks);

        // Should have: March, May, August (3 unpaid months)
        // - Jan-Feb: before join
        // - March: unpaid (first eligible month)
        // - April: paid
        // - May: unpai
        // - June: paid
        // - July: break
        // - August: current month - unpaid
        // - Sep-Dec: future
        assert_eq!(unpaid.len(), 3);
        assert!(unpaid.contains(&"Martie"));
        assert!(unpaid.contains(&"Mai"));
        assert!(unpaid.contains(&"August"));
    }

    async fn setup_test_data(pool: &SqlitePool) -> sqlx::Result<()> {
        // Create test role for regular members (role 1 'Admin' already exists from migrations)
        // Role 100: Regular member (should be checked for debtors)
        // monthly_fee must be set for users to be included in debtors calculation
        query!(
            r#"
            INSERT INTO user_roles (id, name, reservations, guest_reservations, admin_panel_access, monthly_fee)
            VALUES (100, 'Member', 1, 0, FALSE, 5000)
            "#
        )
        .execute(pool)
        .await?;

        Ok(())
    }

    async fn insert_user(
        pool: &SqlitePool,
        id: i64,
        name: &str,
        role_id: i64,
        member_since: &str,
    ) -> sqlx::Result<()> {
        let email = format!("{}@test.com", name);
        query!(
            r#"
            INSERT INTO users (id, email, name, password_hash, role_id, has_key, birthday, member_since, is_active)
            VALUES ($1, $2, $3, '', $4, FALSE, '2000-01-01', $5, TRUE)
            "#,
            id,
            email,
            name,
            role_id,
            member_since
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_payment(
        pool: &SqlitePool,
        user_id: i64,
        year: i32,
        months: &[u8],
    ) -> sqlx::Result<()> {
        // Insert payment
        let payment_id = query!(
            r#"
            INSERT INTO payments (user_id, amount, payment_date, created_by)
            VALUES ($1, 5000, '2020-01-15', $1)
            RETURNING id
            "#,
            user_id
        )
        .fetch_one(pool)
        .await?
        .id;

        // Insert allocations
        for &month in months {
            query!(
                "INSERT INTO payment_allocations (payment_id, year, month) VALUES ($1, $2, $3)",
                payment_id,
                year,
                month
            )
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    async fn insert_break(
        pool: &SqlitePool,
        user_id: i64,
        start: &str,
        end: &str,
    ) -> sqlx::Result<()> {
        query!(
            r#"
            INSERT INTO payment_breaks (user_id, start_date, end_date, created_by)
            VALUES ($1, $2, $3, $1)
            "#,
            user_id,
            start,
            end
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    #[sqlx::test]
    async fn returns_empty_when_all_users_paid(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;
        // User joined Jan 2020, paid all months
        insert_user(&pool, 1, "Paid User", 100, "2020-01-01").await?;
        insert_payment(&pool, 1, 2020, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]).await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert!(debtors.is_empty());
        Ok(())
    }

    #[sqlx::test]
    async fn returns_users_with_unpaid_months_sorted_by_count(
        pool: SqlitePool,
    ) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;

        // User A: joined Jan 2020, paid 6 months (6 unpaid)
        insert_user(&pool, 1, "A User", 100, "2020-01-01").await?;
        insert_payment(&pool, 1, 2020, &[1, 2, 3, 4, 5, 6]).await?;

        // User B: joined Jan 2020, paid 9 months (3 unpaid)
        insert_user(&pool, 2, "B User", 100, "2020-01-01").await?;
        insert_payment(&pool, 2, 2020, &[1, 2, 3, 4, 5, 6, 7, 8, 9]).await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert_eq!(debtors.len(), 2);

        // Should be sorted by unpaid count (descending)
        assert_eq!(debtors[0].member.name, "A User");
        assert_eq!(debtors[0].unpaid_months.len(), 6);
        assert_eq!(debtors[1].member.name, "B User");
        assert_eq!(debtors[1].unpaid_months.len(), 3);
        Ok(())
    }

    #[sqlx::test]
    async fn skips_admin_roles(pool: SqlitePool) -> sqlx::Result<()> {
        // Create roles: one regular, one admin
        // monthly_fee must be set for users to be included in debtors calculation
        query!(
            r#"
            INSERT INTO user_roles (id, name, reservations, guest_reservations, admin_panel_access, monthly_fee)
            VALUES (100, 'Member', 1, 0, FALSE, 5000),
                   (101, 'TestAdmin', 1, 0, TRUE, 5000)
            "#
        )
        .execute(&pool)
        .await?;

        // Regular member with unpaid months
        insert_user(&pool, 1, "Regular", 100, "2020-01-01").await?;

        // Admin user - should be skipped by compute_debtors
        insert_user(&pool, 2, "TestAdminUser", 101, "2020-01-01").await?;

        let debtors = compute_debtors(&pool, 2020).await?;

        // Only the regular member should appear (admins are filtered out)
        assert_eq!(debtors.len(), 1);
        assert_eq!(debtors[0].member.name, "Regular");
        Ok(())
    }

    #[sqlx::test]
    async fn skips_roles_without_monthly_fee(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;
        query!(
            r#"
            INSERT INTO user_roles (id, name, reservations, guest_reservations, admin_panel_access, monthly_fee)
            VALUES (102, 'NoFee', 1, 0, FALSE, NULL),
                   (103, 'ZeroFee', 1, 0, FALSE, 0)
            "#
        )
        .execute(&pool)
        .await?;

        insert_user(&pool, 1, "Regular", 100, "2020-01-01").await?;
        insert_user(&pool, 2, "NoFeeUser", 102, "2020-01-01").await?;
        insert_user(&pool, 3, "ZeroFeeUser", 103, "2020-01-01").await?;

        let debtors = compute_debtors(&pool, 2020).await?;

        assert_eq!(debtors.len(), 1);
        assert_eq!(debtors[0].member.name, "Regular");
        Ok(())
    }

    #[sqlx::test]
    async fn respects_member_since_date(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;

        // User joined in July 2020
        insert_user(&pool, 1, "Late Joiner", 100, "2020-07-01").await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert_eq!(debtors.len(), 1);

        // Should only owe for Jul-Dec (6 months), not Jan-Jun
        assert_eq!(debtors[0].unpaid_months.len(), 6);

        // Verify the months are correct (Romanian names)
        assert!(debtors[0].unpaid_months.contains(&"Iulie"));
        assert!(debtors[0].unpaid_months.contains(&"Decembrie"));
        assert!(!debtors[0].unpaid_months.contains(&"Ianuarie"));
        Ok(())
    }

    #[sqlx::test]
    async fn respects_payment_breaks(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;

        // User joined Jan 2020, has break Mar-May
        insert_user(&pool, 1, "Break User", 100, "2020-01-01").await?;
        insert_break(&pool, 1, "2020-03-01", "2020-05-01").await?;

        // Pay Jan-Feb only
        insert_payment(&pool, 1, 2020, &[1, 2]).await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert_eq!(debtors.len(), 1);

        // Should owe for Jun-Dec (7 months), not Jan-Feb (paid) or Mar-May (break)
        assert_eq!(debtors[0].unpaid_months.len(), 7);
        assert!(debtors[0].unpaid_months.contains(&"Iunie"));
        assert!(!debtors[0].unpaid_months.contains(&"Martie"));
        Ok(())
    }

    #[sqlx::test]
    async fn handles_user_with_no_payments(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;

        // User joined Jan 2020, no payments
        insert_user(&pool, 1, "No Payments", 100, "2020-01-01").await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert_eq!(debtors.len(), 1);

        // Should owe for all 12 months
        assert_eq!(debtors[0].unpaid_months.len(), 12);
        Ok(())
    }

    #[sqlx::test]
    async fn user_joined_in_selected_year(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;

        // User joined Oct 2020
        insert_user(&pool, 1, "Oct Joiner", 100, "2020-10-15").await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert_eq!(debtors.len(), 1);

        // Should owe for Oct-Dec (3 months)
        assert_eq!(debtors[0].unpaid_months.len(), 3);
        assert!(debtors[0].unpaid_months.contains(&"Octombrie"));
        assert!(debtors[0].unpaid_months.contains(&"Noiembrie"));
        assert!(debtors[0].unpaid_months.contains(&"Decembrie"));
        Ok(())
    }

    #[sqlx::test]
    async fn break_spanning_multiple_months(pool: SqlitePool) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;

        // User with 6-month break
        insert_user(&pool, 1, "Long Break", 100, "2020-01-01").await?;
        insert_break(&pool, 1, "2020-01-01", "2020-06-01").await?;

        let debtors = compute_debtors(&pool, 2020).await?;
        assert_eq!(debtors.len(), 1);

        // Should owe for Jul-Dec only (6 months)
        assert_eq!(debtors[0].unpaid_months.len(), 6);
        assert!(debtors[0].unpaid_months.contains(&"Iulie"));
        assert!(!debtors[0].unpaid_months.contains(&"Ianuarie"));
        Ok(())
    }

    #[sqlx::test]
    async fn check_user_has_paid_respects_member_since_for_new_users(
        pool: SqlitePool,
    ) -> sqlx::Result<()> {
        setup_test_data(&pool).await?;
        query!("UPDATE global_vars SET check_payments = TRUE")
            .execute(&pool)
            .await?;

        let current_date = local_date();
        let current_ym = YearMonth::from(current_date);
        let start_ym = current_ym.prev().prev();

        // 1. User joined this month with NO payments: should pass (fewer than 3 months of membership)
        insert_user(
            &pool,
            1,
            "New User",
            100,
            &current_date.format(date_formats::ISO_DATE).unwrap(),
        )
        .await?;
        let user1 = User {
            id: 1,
            email: "New User@test.com".into(),
            name: "New User".into(),
            nickname: None,
            password_hash: "".into(),
            role: "Member".into(),
            is_active: true,
            admin_panel_access: false,
            can_block_hours: false,
        };
        assert!(check_user_has_paid(&pool, &user1).await?);

        // 2. User joined 1 month ago with NO payments: should pass
        let prev_month_date = current_ym.prev().to_date();
        insert_user(
            &pool,
            2,
            "One Month User",
            100,
            &prev_month_date.format(date_formats::ISO_DATE).unwrap(),
        )
        .await?;
        let user2 = User {
            id: 2,
            email: "One Month User@test.com".into(),
            name: "One Month User".into(),
            nickname: None,
            password_hash: "".into(),
            role: "Member".into(),
            is_active: true,
            admin_panel_access: false,
            can_block_hours: false,
        };
        assert!(check_user_has_paid(&pool, &user2).await?);

        // 3. User joined 3 months ago (start_ym) with NO payments: should fail
        let three_months_ago_date = start_ym.to_date();
        insert_user(
            &pool,
            3,
            "Delinquent User",
            100,
            &three_months_ago_date
                .format(date_formats::ISO_DATE)
                .unwrap(),
        )
        .await?;
        let user3 = User {
            id: 3,
            email: "Delinquent User@test.com".into(),
            name: "Delinquent User".into(),
            nickname: None,
            password_hash: "".into(),
            role: "Member".into(),
            is_active: true,
            admin_panel_access: false,
            can_block_hours: false,
        };
        assert!(!check_user_has_paid(&pool, &user3).await?);

        // 4. User joined 3 months ago but has a payment break for 1 month: should pass
        let break_date_str = three_months_ago_date
            .format(date_formats::ISO_DATE)
            .unwrap();
        insert_break(&pool, 3, &break_date_str, &break_date_str).await?;
        assert!(check_user_has_paid(&pool, &user3).await?);

        Ok(())
    }
}
